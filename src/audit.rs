//! Check the effects of past cleans without scanning for new items.

use crate::fsutil::SizeCtx;
use crate::providers::git;
use crate::runs::{self, Outcome, Snapshot};
use crate::util::{bytes, iso8601, now, run_probe, system_time_secs, tilde, Probe};
use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;

#[derive(Serialize)]
pub struct Report {
    since: i64,
    items: Vec<Value>,
    runs: Vec<AuditedRun>,
    summary: Summary,
    pub exit_code: u8,
}

#[derive(Default, Serialize)]
struct Summary {
    counts: BTreeMap<&'static str, usize>,
    freed_bytes: u64,
    rebuilt_bytes: u64,
    refusals_by_reason: BTreeMap<String, usize>,
    repeated_failures: BTreeMap<String, usize>,
}

#[derive(Serialize)]
struct AuditedRun {
    run: String,
    interrupted: bool,
    #[serde(flatten)]
    snapshot: Snapshot,
}

pub const DEFAULT_SINCE: &str = "7d";
pub const SINCE_HELP: &str = "Use a duration like 7d or a UTC date like 2026-12-09.";

pub fn since(value: &str) -> Option<i64> {
    let value = value.trim();
    if let Some(seconds) = crate::growth::parse_since(value) {
        return Some(now().saturating_sub(seconds));
    }
    if value.len() != 10
        || value.as_bytes().get(7) != Some(&b'-')
        || value.as_bytes().get(4) != Some(&b'-')
    {
        return None;
    }
    let year = value.get(..4)?.parse().ok()?;
    let month = value.get(5..7)?.parse::<u8>().ok()?.try_into().ok()?;
    let day = value.get(8..)?.parse().ok()?;
    let date = time::Date::from_calendar_date(year, month, day).ok()?;
    Some(date.midnight().assume_utc().unix_timestamp())
}

pub fn report(since: i64) -> Result<Report> {
    let mut summary = Summary::default();
    let runs = read_runs(since)?;
    let mut items = Vec::new();
    let mut failed_runs: HashMap<String, HashSet<String>> = HashMap::new();
    let mut rebuilt_paths = HashSet::new();
    let mut measured = HashMap::new();
    let interrupted = runs.iter().filter(|r| r.interrupted).count();
    if interrupted > 0 {
        summary.counts.insert("interrupted", interrupted);
    }
    for mut row in crate::clean::read_history()? {
        let Some(at) = row["at"].as_i64().filter(|at| *at >= since) else {
            continue;
        };
        let path = row["path"].as_str().unwrap_or_default().to_string();
        match row["status"].as_str() {
            Some("refused") => {
                let reason = row["reason"].as_str().unwrap_or("unknown reason");
                *summary
                    .refusals_by_reason
                    .entry(reason.to_string())
                    .or_default() += 1;
            }
            Some("failed") => {
                if let Some(run) = row["run"].as_str() {
                    failed_runs.entry(path).or_default().insert(run.to_string());
                }
            }
            None | Some("cleaned") => {
                let freed = row["bytes"].as_u64().unwrap_or(0);
                summary.freed_bytes = summary.freed_bytes.saturating_add(freed);
                let mut verdict = audit_item(&mut row);
                if freed > 0 {
                    let rebuilt = measured
                        .entry(path.clone())
                        .or_insert_with(|| measure(&path));
                    if let Some((size, rebuilt_at)) = *rebuilt {
                        if size >= freed.div_ceil(2) && rebuilt_at >= at {
                            row["rebuilt_bytes"] = json!(size);
                            row["rebuilt_after_hours"] =
                                json!(rebuilt_at.saturating_sub(at) / 3600);
                            if rebuilt_paths.insert(path) {
                                summary.rebuilt_bytes = summary.rebuilt_bytes.saturating_add(size);
                            }
                            if verdict == "ok" {
                                verdict = "rebuilt";
                            }
                        }
                    }
                }
                row["verdict"] = json!(verdict);
                *summary.counts.entry(verdict).or_default() += 1;
            }
            _ => {}
        }
        items.push(row);
    }
    summary.repeated_failures = failed_runs
        .into_iter()
        .filter_map(|(path, runs)| (runs.len() >= 2).then_some((path, runs.len())))
        .collect();
    let exit_code = if interrupted > 0 || summary.counts.contains_key("LOST") {
        3
    } else {
        0
    };
    Ok(Report {
        since,
        items,
        runs,
        summary,
        exit_code,
    })
}

fn read_runs(since: i64) -> Result<Vec<AuditedRun>> {
    let dir = runs::directory();
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e).with_context(|| format!("reading {}", dir.display())),
    };
    let mut runs = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "json") || !entry.file_type()?.is_file() {
            continue;
        }
        let read = || -> Result<Snapshot> {
            Ok(serde_json::from_reader(io::BufReader::new(
                fs::File::open(&path)?,
            ))?)
        };
        let snapshot =
            read().with_context(|| format!("reading run snapshot {}", path.display()))?;
        if snapshot.started_at >= since {
            let interrupted = snapshot.finished_at.is_none()
                && snapshot
                    .items
                    .iter()
                    .any(|item| item.outcome == Outcome::Pending);
            runs.push(AuditedRun {
                run: entry.file_name().to_string_lossy().into_owned(),
                interrupted,
                snapshot,
            });
        }
    }
    runs.sort_by(|a, b| (b.snapshot.started_at, &b.run).cmp(&(a.snapshot.started_at, &a.run)));
    Ok(runs)
}

fn audit_item(row: &mut Value) -> &'static str {
    let Some(evidence) = row.get("evidence").filter(|v| v.is_object()) else {
        return "unverifiable";
    };
    let Some(repo) = evidence["repo"].as_str().map(Path::new) else {
        return if row["rule"] == "git.worktrees" {
            "unverifiable"
        } else {
            "ok"
        };
    };
    if !repo.is_absolute() || !repo.is_dir() || !git::git_dir(repo).is_some_and(|dir| dir.is_dir())
    {
        return "repo-missing";
    }
    let Some(head) = evidence["head"]
        .as_str()
        .filter(|h| matches!(h.len(), 40 | 64) && h.bytes().all(|b| b.is_ascii_hexdigit()))
    else {
        return "unverifiable";
    };
    let reached = ref_reachability(repo, head);
    let landed = matches!(
        evidence["landed"].as_str(),
        Some("ancestor" | "tree" | "patch" | "pr")
    );
    let unlanded = matches!(evidence["landed"].as_str(), Some("none" | "gone"));
    let branch = evidence["branch"]
        .as_str()
        .map(|name| format!("refs/heads/{name}"));
    if let Some(branch) = branch {
        if let Some(refs) = git::git(repo, &["for-each-ref", "--format=%(refname)", &branch], 5) {
            row["branch_exists"] = json!(refs.lines().any(|line| line == branch));
        }
    }
    match reached {
        Some(reached) => {
            row["head_reachable"] = json!(reached);
            if reached {
                "ok"
            } else if landed {
                row["verdict_note"] = json!("landed, branch since deleted or moved");
                "ok"
            } else if unlanded {
                "LOST"
            } else {
                "unverifiable"
            }
        }
        None => {
            row["verdict_note"] = json!("could not check Git refs");
            "unverifiable"
        }
    }
}

fn ref_reachability(repo: &Path, head: &str) -> Option<bool> {
    if let Some(refs) = git::git(
        repo,
        &["for-each-ref", "--count=1", &format!("--contains={head}")],
        10,
    ) {
        return Some(!refs.trim().is_empty());
    }
    // A pruned commit makes --contains fail. Distinguish that from Git failing to answer.
    let commit = format!("{head}^{{commit}}");
    let argv = [
        "git",
        "--no-optional-locks",
        "-C",
        repo.to_str()?,
        "rev-parse",
        "--verify",
        "--quiet",
        "--end-of-options",
        &commit,
    ];
    match run_probe(&argv.map(String::from), None, 5) {
        Probe::No(message) if message.is_empty() => Some(false),
        _ => None,
    }
}

fn measure(path: &str) -> Option<(u64, i64)> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if !(meta.is_file() || meta.is_dir()) {
        return None;
    }
    let (size, _) = SizeCtx::default().size_path(path, &HashSet::new())?;
    let created = meta.created().ok().map(system_time_secs).unwrap_or(0);
    Some((size.bytes, size.newest.max(created)))
}

impl Report {
    pub fn text(&self) -> String {
        let mut text = String::new();
        let mut line = |s: String| {
            let plain: String = s
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            let _ = writeln!(text, "{}", crate::tui::fmt::fit(&plain, 80));
        };
        line(format!("Audit since {}", iso8601(self.since)));
        line(format!(
            "Freed {}  Rebuilt {}",
            bytes(self.summary.freed_bytes),
            bytes(self.summary.rebuilt_bytes)
        ));
        if self.summary.counts.is_empty() {
            line("No cleans or interrupted runs in this window.".into());
        }
        for (verdict, count) in &self.summary.counts {
            line(format!("  {verdict:14} {count}"));
        }
        for item in &self.items {
            if let Some(verdict) = item["verdict"].as_str() {
                let path = tilde(Path::new(item["path"].as_str().unwrap_or_default()));
                let timing = item["rebuilt_after_hours"]
                    .as_i64()
                    .map_or_else(String::new, |hours| format!(" after {hours}h"));
                line(format!("{verdict}{timing}  {path}"));
                if let Some(note) = item["verdict_note"].as_str() {
                    line(format!("  {note}"));
                }
            }
        }
        for run in self.runs.iter().filter(|r| r.interrupted) {
            line(format!("interrupted  {}", run.run));
        }
        for (reason, count) in &self.summary.refusals_by_reason {
            line(format!("refused ×{count}  {reason}"));
        }
        for (path, count) in &self.summary.repeated_failures {
            line(format!(
                "failed in {count} runs  {}",
                tilde(Path::new(path))
            ));
        }
        text
    }
}
