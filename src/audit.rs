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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    malformed_history_lines: Vec<usize>,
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
    status: &'static str,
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

pub fn report(since: i64, all: bool) -> Result<Report> {
    let mut summary = Summary::default();
    let runs = read_runs(since)?;
    let mut items = Vec::new();
    let mut failed_runs: HashMap<String, HashSet<String>> = HashMap::new();
    let mut rebuilt_paths = HashSet::new();
    let mut measured = HashMap::new();
    let mut malformed_history_lines = Vec::new();
    for run in runs.iter().filter(|run| run.status != "finished") {
        *summary.counts.entry(run.status).or_default() += 1;
    }
    for (line, row) in crate::clean::read_history()? {
        let Some((mut row, at)) = row.and_then(|row| row["at"].as_i64().map(|at| (row, at))) else {
            malformed_history_lines.push(line);
            continue;
        };
        if at < since {
            continue;
        }
        let path = row["path"].as_str().unwrap_or_default().to_string();
        let mut verdict = audit_backups(&mut row);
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
                let item_verdict = audit_item(&mut row);
                let mut clean_verdict = verdict.map_or(item_verdict, |v| worst(v, item_verdict));
                if let Some(backup) = verdict {
                    // Both checks stay visible: the row's verdict is the worse one, and a problem
                    // found by the other check is recorded and counted too.
                    row["head_verdict"] = json!(item_verdict);
                    row["backup_verdict"] = json!(backup);
                    let other = if backup == clean_verdict { item_verdict } else { backup };
                    if other != clean_verdict && other != "ok" {
                        *summary.counts.entry(other).or_default() += 1;
                    }
                }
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
                            if clean_verdict == "ok" {
                                clean_verdict = "rebuilt";
                            }
                        }
                    }
                }
                verdict = Some(clean_verdict);
            }
            _ => {}
        }
        if let Some(verdict) = verdict {
            *summary.counts.entry(verdict).or_default() += 1;
            row["verdict"] = json!(verdict);
        }
        if all || row["verdict"] != "ok" {
            items.push(row);
        }
    }
    summary.repeated_failures = failed_runs
        .into_iter()
        .filter_map(|(path, runs)| (runs.len() >= 2).then_some((path, runs.len())))
        .collect();
    malformed_history_lines.reverse();
    if !malformed_history_lines.is_empty() {
        summary.counts.insert("malformed", malformed_history_lines.len());
    }
    let exit_code = if ["interrupted", "LOST", "backup-missing", "malformed", "history-error"].iter().any(|v| summary.counts.contains_key(v)) {
        3
    } else {
        0
    };
    Ok(Report {
        since,
        items,
        runs: runs.into_iter().filter(|run| all || run.status != "finished").collect(),
        summary,
        malformed_history_lines,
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
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let run = entry.file_name().to_string_lossy().into_owned();
        if runs::started_at_from_name(&run).is_some_and(|at| at < since) {
            continue;
        }
        match entry.file_type() {
            Ok(ty) if ty.is_file() => {}
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("checking {}", path.display())),
        }
        let Some(mut snapshot) = read_snapshot(&path)? else { continue };
        if snapshot.started_at < since {
            continue;
        }
        let status = if let Some(status) = finished_status(&snapshot) {
            status
        } else if crate::schedule::snapshot_is_running(&run) {
            "running"
        } else {
            // The final atomic rename may have happened between our read and the lock check.
            let Some(final_snapshot) = read_snapshot(&path)? else { continue };
            snapshot = final_snapshot;
            if let Some(status) = finished_status(&snapshot) {
                status
            } else if snapshot.items.iter().any(|item| item.outcome == Outcome::Pending) {
                "interrupted"
            } else {
                "unfinished"
            }
        };
        runs.push(AuditedRun {
            run,
            status,
            interrupted: status == "interrupted",
            snapshot,
        });
    }
    runs.sort_by(|a, b| (b.snapshot.started_at, &b.run).cmp(&(a.snapshot.started_at, &a.run)));
    Ok(runs)
}

fn finished_status(snapshot: &Snapshot) -> Option<&'static str> {
    snapshot.finished_at?;
    Some(if snapshot.items.iter().any(|item| item.history_error().is_some()) {
        "history-error"
    } else {
        "finished"
    })
}

fn read_snapshot(path: &Path) -> Result<Option<Snapshot>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("opening run snapshot {}", path.display())),
    };
    serde_json::from_reader(io::BufReader::new(file))
        .map(Some)
        .with_context(|| format!("reading run snapshot {}", path.display()))
}

fn audit_item(row: &mut Value) -> &'static str {
    let Some(evidence) = row.get("evidence").filter(|v| v.is_object()) else {
        row["head_note"] = json!("no clean-time evidence recorded");
        return "unverifiable";
    };
    let Some(repo) = evidence["repo"].as_str().map(Path::new) else {
        if row["rule"] != "git.worktrees" {
            return "ok";
        }
        row["head_note"] = json!("no repository recorded for this worktree");
        return "unverifiable";
    };
    if !repo_exists(repo) {
        return "repo-missing";
    }
    let Some(head) = evidence["head"].as_str().filter(|h| git::is_oid(h)) else {
        row["head_note"] = json!("no head commit recorded");
        return "unverifiable";
    };
    let reached = ref_reachability(repo, head);
    let landed = match evidence["landed"].as_str() {
        Some("ancestor" | "tree" | "patch") => Some(true),
        Some("pr") if evidence["merged_head"].as_str().is_some_and(git::is_oid)
            && evidence["ahead"].as_u64() == Some(0) => Some(true),
        Some("none") => Some(false),
        _ => None,
    };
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
            match (reached, landed) {
                (true, _) => "ok",
                (false, Some(true)) => {
                    row["head_note"] = json!("landed, branch since deleted or moved");
                    "ok"
                }
                (false, Some(false)) => "LOST",
                (false, None) => {
                    row["head_note"] = json!("head unreachable and its landing was not recorded");
                    "unverifiable"
                }
            }
        }
        None => {
            row["head_note"] = json!("could not check Git refs");
            "unverifiable"
        }
    }
}

fn repo_exists(repo: &Path) -> bool {
    repo.is_absolute() && repo.is_dir() && git::git_dir(repo).is_some_and(|dir| dir.is_dir())
}

/// The more serious of two verdicts: a backup we can't verify never hides lost work.
fn worst(a: &'static str, b: &'static str) -> &'static str {
    const ORDER: [&str; 6] = ["LOST", "backup-missing", "repo-missing", "unverifiable", "rebuilt", "ok"];
    let rank = |v: &str| ORDER.iter().position(|o| *o == v).unwrap_or(ORDER.len());
    if rank(b) < rank(a) { b } else { a }
}

fn audit_backups(row: &mut Value) -> Option<&'static str> {
    let evidence = &row["evidence"];
    let notes = &row["notes"];
    let note = |prefix: &str, suffix: &str| {
        notes.as_array()?.iter().find_map(|note| {
            let (name, _) = note.as_str()?.strip_prefix(prefix)?.rsplit_once(suffix)?;
            Some(name)
        })
    };
    let rescue = evidence["rescue_branch"].as_str()
        .or_else(|| note("kept detached commits on branch ", " (backup "));
    // Only rows written since stashes are captured by OID prove which stash is ours.
    let stash = evidence["stash"].as_str().filter(|_| evidence["stash_verified"] == true);
    let has_stash = evidence["stash"].is_string() || evidence["stash_message"].is_string()
        || note("stashed uncommitted work as \"", "\" in ").is_some();
    if rescue.is_none() && !has_stash {
        return None;
    }
    let Some(repo) = evidence["repo"].as_str().map(Path::new) else {
        row["backup_note"] = json!("could not verify Git backups without a repository");
        return Some("unverifiable");
    };
    if !repo_exists(repo) {
        return Some("repo-missing");
    }
    let branch_exists = if let Some(branch) = rescue {
        let name = format!("refs/heads/{branch}");
        git::git(repo, &["for-each-ref", "--format=%(refname)", &name], 5)
            .map(|refs| refs.lines().any(|r| r == name))
    } else {
        Some(true)
    };
    let stash_exists = if has_stash {
        stash.and_then(|oid| git::stash_by_oid(repo, oid)).map(|entry| entry.is_some())
    } else {
        Some(true)
    };
    match (branch_exists, stash_exists) {
        (Some(false), _) | (_, Some(false)) => Some("backup-missing"),
        (Some(true), Some(true)) => None,
        _ => {
            row["backup_note"] = json!("could not verify Git backups");
            Some("unverifiable")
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
            line("No clean history or run findings in this window.".into());
        }
        for (verdict, count) in &self.summary.counts {
            line(format!("  {verdict:14} {count}"));
        }
        for number in &self.malformed_history_lines {
            line(format!("  malformed history.jsonl line {number}"));
        }
        for item in &self.items {
            let verdict = item["verdict"].as_str().or(item["status"].as_str()).unwrap_or("unknown");
            let path = tilde(Path::new(item["path"].as_str().unwrap_or_default()));
            let timing = item["rebuilt_after_hours"]
                .as_i64()
                .map_or_else(String::new, |hours| format!(" after {hours}h"));
            line(format!("{verdict}{timing}  {path}"));
            for (label, key) in [("head: ", "head_note"), ("backup: ", "backup_note"), ("", "reason")] {
                if let Some(note) = item[key].as_str() {
                    line(format!("  {label}{note}"));
                }
            }
        }
        for run in &self.runs {
            line(format!("{}  {}", run.status, run.run));
            for item in &run.snapshot.items {
                if let Some(note) = item.history_error() {
                    line(format!("  {}  {note}", tilde(Path::new(&item.path))));
                }
            }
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
