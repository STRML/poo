//! Check the effects of past cleans without scanning for new items.

use crate::fsutil::SizeCtx;
use crate::providers::git;
use crate::runs::{self, Outcome, Snapshot};
use crate::util::{bytes, iso8601, now, system_time_secs, tilde};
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
    items: Vec<AuditedItem>,
    runs: Vec<AuditedRun>,
    summary: Summary,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    malformed_history_lines: Vec<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    history_read_error: Option<String>,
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

#[derive(Serialize)]
struct AuditedItem {
    #[serde(flatten)]
    row: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    verdict: Option<&'static str>,
    checks: Vec<Check>,
}

#[derive(Serialize)]
struct Check {
    check: &'static str,
    verdict: &'static str,
    note: Option<&'static str>,
}

impl Check {
    fn new(check: &'static str, verdict: &'static str, note: Option<&'static str>) -> Self {
        Self { check, verdict, note }
    }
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
    let runs = scan_runs(since, &mut summary)?;
    let mut items = Vec::new();
    let mut failed_runs: HashMap<String, HashSet<String>> = HashMap::new();
    let mut rebuilt_paths = HashSet::new();
    let mut measured = HashMap::new();
    let mut malformed_history_lines = Vec::new();
    let mut worst_check = "ok";
    let (history, history_read_error) = match crate::clean::read_history() {
        Ok(history) => (history, None),
        Err(error) => {
            summary.counts.insert("history-unreadable", 1);
            (Vec::new(), Some(error.to_string()))
        }
    };
    for (line, row) in history {
        let Some((mut row, at)) = row.and_then(|row| row["at"].as_i64().map(|at| (row, at))) else {
            malformed_history_lines.push(line);
            continue;
        };
        if at < since {
            continue;
        }
        let path = row["path"].as_str().unwrap_or_default();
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
                    failed_runs.entry(path.to_owned()).or_default().insert(run.to_string());
                }
            }
            None | Some("cleaned") => {
                let freed = row["bytes"].as_u64().unwrap_or(0);
                summary.freed_bytes = summary.freed_bytes.saturating_add(freed);
                if freed > 0 {
                    let rebuilt = measured
                        .entry(path.to_owned())
                        .or_insert_with(|| measure(path));
                    if let Some((size, rebuilt_at)) = *rebuilt {
                        if size >= freed.div_ceil(2) && rebuilt_at >= at {
                            if rebuilt_paths.insert(path.to_owned()) {
                                summary.rebuilt_bytes = summary.rebuilt_bytes.saturating_add(size);
                            }
                            row["rebuilt_bytes"] = json!(size);
                            row["rebuilt_after_hours"] =
                                json!(rebuilt_at.saturating_sub(at) / 3600);
                        }
                    }
                }
            }
            _ => {}
        }
        let item = audit_row(row, &mut summary);
        if let Some(verdict) = item.verdict {
            worst_check = worst(worst_check, verdict);
        }
        if all || item.verdict != Some("ok") || matches!(item.row["status"].as_str(), Some("refused" | "failed" | "skipped")) {
            items.push(item);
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
    let exit_code = if matches!(worst_check, "LOST" | "backup-missing")
        || ["interrupted", "malformed", "history-error", "history-unreadable"].iter().any(|v| summary.counts.contains_key(v)) {
        3
    } else {
        0
    };
    Ok(Report {
        since,
        items,
        runs: runs.into_iter().filter(|run| all || run.status != "finished" || !run.snapshot.notes.is_empty()).collect(),
        summary,
        malformed_history_lines,
        history_read_error,
        exit_code,
    })
}

fn scan_runs(since: i64, summary: &mut Summary) -> Result<Vec<AuditedRun>> {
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
        if !matches!(status, "finished" | "history-error") {
            *summary.counts.entry(status).or_default() += 1;
        }
        for item in &snapshot.items {
            if item.history_error().is_some() {
                *summary.counts.entry("history-error").or_default() += 1;
            }
        }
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

fn audit_row(mut row: Value, summary: &mut Summary) -> AuditedItem {
    let mut checks = check_item_and_backups(&mut row);
    if row["rebuilt_bytes"].is_u64() {
        checks.push(Check::new("rebuild", "rebuilt", None));
    }
    let verdict = checks.iter().map(|check| check.verdict).reduce(worst);
    for check in checks.iter().filter(|check| check.verdict != "ok") {
        *summary.counts.entry(check.verdict).or_default() += 1;
    }
    if verdict == Some("ok") && was_cleaned(&row) {
        *summary.counts.entry("ok").or_default() += 1;
    }
    AuditedItem { row, verdict, checks }
}

fn was_cleaned(row: &Value) -> bool {
    matches!(row["status"].as_str(), None | Some("cleaned"))
}

fn check_item_and_backups(row: &mut Value) -> Vec<Check> {
    let cleaned = was_cleaned(row);
    let evidence = &row["evidence"];
    let repo = evidence["repo"].as_str().map(Path::new);
    let rescue = evidence["rescue_branch"].as_str().or_else(|| {
        legacy_backup_name(row, "kept detached commits on branch ", " (backup ")
            .map(|note| note.split_once(" at ").map_or(note, |(branch, _)| branch))
    });
    let has_stash = evidence["stash"].is_string()
        || evidence["stash_message"].is_string()
        || legacy_backup_name(row, "stashed uncommitted work as \"", "\" in ").is_some();
    if !cleaned && !has_stash && rescue.is_none() {
        return vec![];
    }
    let mut checks = Vec::new();
    if let Some(repo) = repo {
        let check = match repo_state(repo) {
            Lookup::Absent => Check::new("repo", "repo-missing", Some("skipped head, stash, and rescue checks")),
            Lookup::Unknown => Check::new("repo", "unverifiable", Some("could not read the recorded repository; skipped head, stash, and rescue checks")),
            Lookup::Present(()) => Check::new("repo", "ok", None),
        };
        if check.verdict != "ok" {
            return vec![check];
        }
        checks.push(check);
    }
    if has_stash {
        checks.push(check_stash(evidence, repo));
    }
    if let Some(branch) = rescue {
        checks.push(check_rescue_branch(repo, branch, evidence["rescue_oid"].as_str()));
    }
    if cleaned {
        checks.insert(usize::from(repo.is_some()), check_head(row));
    }
    checks
}

fn legacy_backup_name<'a>(row: &'a Value, prefix: &str, suffix: &str) -> Option<&'a str> {
    row["notes"].as_array()?.iter().find_map(|note| {
        let (name, _) = note.as_str()?.strip_prefix(prefix)?.rsplit_once(suffix)?;
        Some(name)
    })
}

#[derive(Clone, Copy)]
pub(crate) enum Lookup<T> {
    Present(T),
    Absent,
    Unknown,
}

impl<T> From<Option<Option<T>>> for Lookup<T> {
    fn from(result: Option<Option<T>>) -> Self {
        match result {
            Some(Some(value)) => Self::Present(value),
            Some(None) => Self::Absent,
            None => Self::Unknown,
        }
    }
}

pub(crate) fn repo_state(repo: &Path) -> Lookup<()> {
    if !repo.is_absolute() {
        return Lookup::Unknown;
    }
    let dot = repo.join(".git");
    match fs::symlink_metadata(&dot) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return match fs::metadata(repo) {
                Ok(meta) if meta.is_dir() => Lookup::Absent,
                Err(e) if e.kind() == io::ErrorKind::NotFound => Lookup::Absent,
                _ => Lookup::Unknown,
            };
        }
        Err(_) => return Lookup::Unknown,
    }
    let Some(dir) = git::git_dir(repo) else { return Lookup::Unknown };
    let expected = match dir.canonicalize() {
        Ok(dir) => dir,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Lookup::Absent,
        Err(_) => return Lookup::Unknown,
    };
    match git::git_quiet_status(repo, &["rev-parse", "--absolute-git-dir"], 5) {
        Some((status, out)) if status.success()
            && Path::new(out.trim_end_matches('\n')).canonicalize().is_ok_and(|actual| actual == expected) => Lookup::Present(()),
        _ => Lookup::Unknown,
    }
}

fn check_head(row: &mut Value) -> Check {
    let evidence = &row["evidence"];
    if !evidence.is_object() {
        return Check::new("head", "unverifiable", Some("no clean-time evidence recorded"));
    }
    let repo = evidence["repo"].as_str().map(Path::new);
    if repo.is_none() && row["rule"] != "git.worktrees" {
        return Check::new("item", "ok", None);
    }
    let Some(repo) = repo else {
        return Check::new("head", "unverifiable", Some("no repository recorded"));
    };
    let Some(head) = evidence["head"].as_str().filter(|h| git::is_oid(h)) else {
        return Check::new("head", "unverifiable", Some("no head commit recorded"));
    };
    let landed = match evidence["landed"].as_str() {
        Some("ancestor" | "tree" | "patch") => Some(true),
        Some("pr") if evidence["merged_head"].as_str().is_some_and(git::is_oid)
            && evidence["ahead"].as_u64() == Some(0) => Some(true),
        Some("none") => Some(false),
        _ => None,
    };
    let reached = ref_reachability(repo, head);
    let branch_exists = evidence["branch"].as_str().and_then(|branch| {
        lookup_bool(branch_tip(repo, &format!("refs/heads/{branch}")))
    });
    if let Some(exists) = branch_exists {
        row["branch_exists"] = json!(exists);
    }
    if let Some(reachable) = lookup_bool(reached) {
        row["head_reachable"] = json!(reachable);
    }
    match (reached, landed) {
        (Lookup::Present(()), _) => Check::new("head", "ok", None),
        (Lookup::Absent, Some(true)) => {
            Check::new("head", "ok", Some("landed, branch since deleted or moved"))
        }
        (Lookup::Absent, Some(false)) => Check::new("head", "LOST", None),
        (Lookup::Absent, None) => {
            Check::new("head", "unverifiable", Some("head unreachable and its landing was not recorded"))
        }
        (Lookup::Unknown, _) => Check::new("head", "unverifiable", Some("could not check Git refs")),
    }
}

fn check_stash(evidence: &Value, repo: Option<&Path>) -> Check {
    let stash = evidence["stash"].as_str().filter(|oid| {
        evidence["stash_verified"] == true && git::is_oid(oid)
    });
    let Some(oid) = stash else {
        return Check::new("stash", "unverifiable", Some("no verified stash OID recorded"));
    };
    let Some(repo) = repo else {
        return Check::new("stash", "unverifiable", Some("no repository recorded"));
    };
    match Lookup::from(git::stash_by_oid(repo, oid)) {
        Lookup::Present(_) => Check::new("stash", "ok", None),
        Lookup::Absent => Check::new("stash", "backup-missing", Some("recorded OID is absent from the stash list")),
        Lookup::Unknown => Check::new("stash", "unverifiable", Some("could not read the Git stash list")),
    }
}

pub(crate) fn rescue_presence(repo: &Path, branch: &str, oid: Option<&str>) -> Option<bool> {
    match rescue_state(repo, branch, oid?).0 {
        "ok" => Some(true),
        "backup-missing" => Some(false),
        _ => None,
    }
}

fn check_rescue_branch(repo: Option<&Path>, branch: &str, oid: Option<&str>) -> Check {
    let Some(oid) = oid else {
        return Check::new("rescue", "unverifiable", Some("no rescue commit recorded"));
    };
    let Some(repo) = repo else {
        return Check::new("rescue", "unverifiable", Some("no repository recorded"));
    };
    let (verdict, note) = rescue_state(repo, branch, oid);
    Check::new("rescue", verdict, note)
}

fn rescue_state(repo: &Path, branch: &str, oid: &str) -> (&'static str, Option<&'static str>) {
    if !git::is_oid(oid) {
        return ("unverifiable", Some("invalid rescue commit recorded"));
    }
    let name = format!("refs/heads/{branch}");
    let tip = match branch_tip(repo, &name) {
        Lookup::Present(tip) => tip,
        Lookup::Absent => return ("backup-missing", Some("recorded rescue branch is absent")),
        Lookup::Unknown => return ("unverifiable", Some("could not read the rescue branch")),
    };
    let ancestry = match git::git_quiet_status(repo, &["merge-base", "--is-ancestor", oid, &tip], 10) {
        Some((status, out)) if status.success() && out.is_empty() => Lookup::Present(()),
        Some((status, out)) if status.code() == Some(1) && out.is_empty() => Lookup::Absent,
        _ if matches!(commit_state(repo, oid), Lookup::Absent) => Lookup::Absent,
        _ => Lookup::Unknown,
    };
    match ancestry {
        Lookup::Present(()) => ("ok", None),
        Lookup::Absent => {
            ("backup-missing", Some("rescue branch does not contain the recorded commit"))
        }
        Lookup::Unknown => ("unverifiable", Some("could not verify the rescue branch ancestry")),
    }
}

pub(crate) fn branch_tip(repo: &Path, name: &str) -> Lookup<String> {
    if !git::git_quiet_status(repo, &["check-ref-format", name], 5)
        .is_some_and(|(status, _)| status.success()) {
        return Lookup::Unknown;
    }
    let Some((status, output)) = git::git_quiet_status(
        repo, &["for-each-ref", "--format=%(refname)%00%(objectname)", name], 5,
    ) else {
        return Lookup::Unknown;
    };
    if !status.success() {
        return Lookup::Unknown;
    }
    for line in output.lines() {
        let Some((reference, tip)) = line.split_once('\0') else {
            return Lookup::Unknown;
        };
        if reference == name {
            return if git::is_oid(tip) { Lookup::Present(tip.to_owned()) } else { Lookup::Unknown };
        }
    }
    Lookup::Absent
}

fn lookup_bool<T>(lookup: Lookup<T>) -> Option<bool> {
    match lookup {
        Lookup::Present(_) => Some(true),
        Lookup::Absent => Some(false),
        Lookup::Unknown => None,
    }
}

/// The more serious of two verdicts.
fn worst(a: &'static str, b: &'static str) -> &'static str {
    const ORDER: [&str; 6] = ["LOST", "backup-missing", "repo-missing", "unverifiable", "rebuilt", "ok"];
    let rank = |v: &str| ORDER.iter().position(|o| *o == v).unwrap_or(ORDER.len());
    if rank(b) < rank(a) { b } else { a }
}

fn ref_reachability(repo: &Path, head: &str) -> Lookup<()> {
    let args = ["for-each-ref", "--count=1", &format!("--contains={head}")];
    if let Some((status, refs)) = git::git_quiet_status(repo, &args, 10) {
        if status.success() {
            return if refs.trim().is_empty() { Lookup::Absent } else { Lookup::Present(()) };
        }
    }
    match commit_state(repo, head) {
        Lookup::Absent => Lookup::Absent,
        _ => Lookup::Unknown,
    }
}

fn commit_state(repo: &Path, head: &str) -> Lookup<()> {
    // A pruned commit makes --contains fail. Git's quiet revision lookup reports
    // an unresolved commit with exit 1. Other failures leave reachability unknown.
    let commit = format!("{head}^{{commit}}");
    match git::git_quiet_status(repo, &["rev-parse", "--verify", "--quiet", "--end-of-options", &commit], 5) {
        Some((status, out)) if status.success() && git::is_oid(out.trim()) => Lookup::Present(()),
        Some((status, out)) if status.code() == Some(1) && out.is_empty() => Lookup::Absent,
        _ => Lookup::Unknown,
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
        let mut line = |s: String| write_line(&mut text, &s);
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
        if let Some(error) = &self.history_read_error {
            line(format!("  could not read history.jsonl: {error}"));
        }
        for item in &self.items {
            let status = item.row["status"].as_str().unwrap_or("cleaned");
            let heading = match item.verdict {
                Some(verdict) => format!("{status} ({verdict})"),
                None => status.to_owned(),
            };
            let path = tilde(Path::new(item.row["path"].as_str().unwrap_or_default()));
            let timing = item.row["rebuilt_after_hours"]
                .as_i64()
                .map_or_else(String::new, |hours| format!(" after {hours}h"));
            write_path(&mut text, &format!("{heading}{timing}"), &path);
            for check in item.checks.iter().filter(|check| check.verdict != "ok") {
                let note = check.note.map_or_else(String::new, |note| format!("  {note}"));
                write_line(&mut text, &format!("  {}: {}{note}", check.check, check.verdict));
            }
            if let Some(reason) = item.row["reason"].as_str() {
                write_line(&mut text, &format!("  {reason}"));
            }
        }
        for run in &self.runs {
            write_line(&mut text, &format!("{}  {}", run.status, run.run));
            for note in &run.snapshot.notes {
                write_line(&mut text, &format!("  {note}"));
            }
            for item in &run.snapshot.items {
                if let Some(note) = item.history_error() {
                    write_path(&mut text, "  history-error", &tilde(Path::new(&item.path)));
                    write_line(&mut text, &format!("    {note}"));
                }
                if let Some(recovery) = &item.recovery {
                    write_path(&mut text, "  recovery", &tilde(Path::new(&item.path)));
                    write_line(&mut text, &format!("    repository {}", tilde(Path::new(&recovery.repo))));
                    for note in recovery.note.lines() {
                        write_line(&mut text, &format!("    {note}"));
                    }
                }
            }
        }
        for (reason, count) in &self.summary.refusals_by_reason {
            write_line(&mut text, &format!("refused ×{count}  {reason}"));
        }
        for (path, count) in &self.summary.repeated_failures {
            write_path(&mut text, &format!("failed in {count} runs"), &tilde(Path::new(path)));
        }
        text
    }
}

fn plain(line: &str) -> String {
    line.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

fn write_line(text: &mut String, line: &str) {
    let _ = writeln!(text, "{}", plain(line));
}

fn write_path(text: &mut String, status: &str, path: &str) {
    let path = plain(path);
    let line = format!("{status}  {path}");
    if crate::tui::fmt::cells(&line) <= 80 {
        let _ = writeln!(text, "{line}");
    } else {
        write_line(text, status);
        let _ = writeln!(text, "{path}");
    }
}
