//! Everything poo saves before cleaning: copies of small ignored files, stashes of
//! uncommitted work and rescue branches. Each is recorded so people can list, restore
//! and prune them later.

use crate::audit::{branch_tip, Lookup};
use crate::config::state_dir;
use crate::util::{now, short_hash, tilde};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Backup {
    pub id: String,
    pub at: i64,
    /// files | stash | branch
    pub kind: String,
    pub label: String,
    /// The folder the backup came from.
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// Where copied files live (files kind).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Repository holding the stash or branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// Branch name or stash label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oid: Option<String>,
    #[serde(default)]
    pub files: u64,
    #[serde(default)]
    pub bytes: u64,
    /// Filled in when listing.
    #[serde(default)]
    pub exists: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub unverified: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

pub fn dir() -> PathBuf {
    state_dir().join("backups")
}

pub fn lock_mutation(dry_run: bool) -> std::result::Result<Option<crate::schedule::RunLock>, crate::schedule::Busy> {
    if dry_run || crate::clean::read_only() {
        return Ok(None);
    }
    crate::schedule::RunLock::acquire_wait("backups", std::time::Duration::ZERO, &|_| {}, &|| false)
        .map(Some)
}

/// Creates a new, empty dated folder for one backup: backups/2026-11-15/194407-label.
/// Two worktrees with the same name cleaned in the same second get -2, -3... so one
/// backup never lands in (or fails on) another's folder.
pub fn new_folder(label: &str) -> std::io::Result<PathBuf> {
    let stamp = crate::util::iso8601(now());
    let (date, time) = stamp.split_once('T').unwrap_or((&stamp, ""));
    let time: String = time.chars().filter(|c| c.is_ascii_digit()).collect();
    let safe: String = label.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '-' }).collect();
    let parent = dir().join(date);
    std::fs::create_dir_all(&parent)?;
    let base = format!("{}-{}", time, safe);
    for n in 1u32.. {
        let path = if n == 1 { parent.join(&base) } else { parent.join(format!("{}-{}", base, n)) };
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 100 => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// Applies the age limit and the size budget from config. Stashes and branches are only
/// pruned by age, and only when `auto_prune_git` is on.
pub fn enforce(cfg: &crate::config::BackupConfig) -> Result<PruneResult> {
    let mut res = PruneResult { pruned: vec![], failed: vec![], freed_bytes: 0, dry_run: false };
    if cfg.auto_prune_days > 0 {
        let r = prune(&[], Some(cfg.auto_prune_days), !cfg.auto_prune_git, false)?;
        res.pruned.extend(r.pruned);
        res.failed.extend(r.failed);
        res.freed_bytes += r.freed_bytes;
    }
    if cfg.max_backup_bytes > 0 {
        let mut files: Vec<Backup> = read_all()?.into_iter().filter(|b| b.kind == "files").collect();
        files.sort_by_key(|b| b.at);
        let mut total: u64 = files.iter().map(|b| b.bytes).sum();
        let mut drop = vec![];
        for b in &files {
            if total <= cfg.max_backup_bytes {
                break;
            }
            total -= b.bytes;
            drop.push(b.id.clone());
        }
        if !drop.is_empty() {
            let r = prune(&drop, None, true, false)?;
            res.pruned.extend(r.pruned);
            res.failed.extend(r.failed);
            res.freed_bytes += r.freed_bytes;
        }
    }
    Ok(res)
}

pub fn total_bytes(list: &[Backup]) -> u64 {
    list.iter().map(|b| b.bytes).sum()
}

fn index_path() -> PathBuf {
    dir().join("index.jsonl")
}

pub fn record(mut b: Backup) -> Result<Backup> {
    if b.id.is_empty() {
        b.id = short_hash(&format!("{}|{}|{}|{:?}", b.kind, b.source, b.at, b.r#ref));
    }
    std::fs::create_dir_all(dir())?;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(index_path())?;
    let mut line = serde_json::to_vec(&b)?;
    line.push(b'\n');
    f.write_all(&line)?;
    Ok(b)
}

fn read_all() -> Result<Vec<Backup>> {
    parse_index(&read_index()?).filter_map(|(_, record)| record).collect()
}

fn read_index() -> Result<Vec<u8>> {
    let index = index_path();
    match std::fs::read(&index) {
        Ok(bytes) => Ok(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound
            && std::fs::symlink_metadata(&index).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) => Ok(vec![]),
        Err(error) => Err(error).with_context(|| format!("reading {}", index.display())),
    }
}

fn parse_index(bytes: &[u8]) -> impl Iterator<Item = (&[u8], Option<Result<Backup>>)> {
    let index = index_path();
    bytes.split_inclusive(|byte| *byte == b'\n').enumerate().map(move |(n, line)| {
        let record = (!line.iter().all(u8::is_ascii_whitespace)).then(|| {
            serde_json::from_slice(line)
                .with_context(|| format!("reading {} line {}", index.display(), n + 1))
        });
        (line, record)
    })
}

pub(crate) fn read_available() -> Result<(Vec<Backup>, Vec<String>)> {
    let mut records = Vec::new();
    let mut warnings = Vec::new();
    for record in parse_index(&read_index()?).filter_map(|(_, record)| record) {
        match record {
            Ok(backup) => records.push(backup),
            Err(error) => warnings.push(format!("{error:#}")),
        }
    }
    Ok((records, warnings))
}

fn write_all(list: &[Backup]) -> Result<()> {
    let mut bytes = Vec::new();
    for b in list {
        serde_json::to_writer(&mut bytes, b)?;
        bytes.push(b'\n');
    }
    write_index(&bytes)
}

fn write_index(bytes: &[u8]) -> Result<()> {
    let index = index_path();
    let tmp = index.with_extension(format!("jsonl.tmp-{}", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(tmp, &index).with_context(|| format!("updating {}", index.display()))?;
    Ok(())
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

fn find_stash(b: &Backup) -> Option<Option<crate::providers::git::StashEntry>> {
    crate::providers::git::stash_by_oid(available_repo(b)?, b.oid.as_deref()?)
}

fn rescue_presence(b: &Backup) -> Option<bool> {
    crate::audit::rescue_presence(available_repo(b)?, b.r#ref.as_deref()?, b.oid.as_deref())
}

fn available_repo(b: &Backup) -> Option<&Path> {
    let repo = Path::new(b.repo.as_deref()?);
    matches!(crate::audit::repo_state(repo), crate::audit::Lookup::Present(())).then_some(repo)
}

fn files_presence(path: &Path) -> Option<bool> {
    match std::fs::read_dir(path) {
        Ok(_) => Some(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound
            && std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) => Some(false),
        Err(_) => None,
    }
}

fn exists(b: &Backup) -> Option<bool> {
    match b.kind.as_str() {
        "files" => files_presence(Path::new(b.path.as_deref()?)),
        "stash" => Some(find_stash(b)?.is_some()),
        "branch" => rescue_presence(b),
        _ => None,
    }
}

/// Recorded backups that exist or could not be checked, newest first.
pub fn list() -> Result<Vec<Backup>> {
    let (backups, warnings) = list_with_warnings()?;
    print_warnings(&warnings);
    Ok(backups)
}

pub fn list_with_warnings() -> Result<(Vec<Backup>, Vec<String>)> {
    let (records, warnings) = read_available()?;
    let mut v: Vec<Backup> = records
        .into_iter()
        .map(|mut b| {
            let presence = exists(&b);
            b.exists = presence == Some(true);
            b.unverified = presence.is_none();
            b
        })
        .filter(|b| b.exists || b.unverified)
        .collect();
    v.sort_by_key(|b| std::cmp::Reverse(b.at));
    Ok((v, warnings))
}

pub fn print_warnings(warnings: &[String]) {
    for warning in warnings {
        eprintln!("warning: {warning}");
    }
}

pub fn find(id: &str) -> Result<(Option<Backup>, Vec<String>)> {
    let (records, warnings) = read_available()?;
    Ok((records.into_iter().find(|backup| backup.id == id), warnings))
}

pub fn forget(id: &str, dry_run: bool) -> Result<bool> {
    let bytes = read_index()?;
    let mut keep = Vec::new();
    let mut found = false;
    for (line, record) in parse_index(&bytes) {
        if record.is_some_and(|record| record.is_ok_and(|backup| backup.id == id)) {
            found = true;
        } else {
            keep.extend_from_slice(line);
        }
    }
    if found && !dry_run && !crate::clean::read_only() {
        write_index(&keep)?;
    }
    Ok(found)
}

fn prune_branch(b: &Backup, dry_run: bool) -> Result<bool> {
    let repo = available_repo(b).ok_or_else(|| anyhow!("could not read the rescue repository"))?;
    let branch = b.r#ref.as_deref().filter(|name| name.starts_with("poo/"))
        .ok_or_else(|| anyhow!("no branch name created by poo was recorded"))?;
    let oid = b.oid.as_deref().filter(|oid| crate::providers::git::is_oid(oid))
        .ok_or_else(|| anyhow!("no valid rescue commit was recorded"))?;
    let reference = format!("refs/heads/{branch}");
    match branch_tip(repo, &reference) {
        Lookup::Absent => return Ok(false),
        Lookup::Unknown => bail!("could not read rescue branch {branch}"),
        Lookup::Present(tip) if tip != oid => bail!("rescue branch {branch} tip changed from the recorded commit {oid} to {tip}"),
        Lookup::Present(_) => {}
    }
    let checkout = git(repo, &["branch", "--list", "--format=%(worktreepath)", "--", branch])
        .ok_or_else(|| anyhow!("could not check whether rescue branch {branch} is checked out"))?;
    if checkout != "\n" || branch_in_git_operation(repo, branch, &reference)? {
        bail!("rescue branch {branch} is in use or could not be verified free to delete");
    }
    if !dry_run {
        git(repo, &["update-ref", "--no-deref", "-d", &reference, oid])
            .ok_or_else(|| anyhow!("could not delete rescue branch {branch} at {oid}"))?;
    }
    Ok(true)
}

fn branch_in_git_operation(repo: &Path, branch: &str, reference: &str) -> Result<bool> {
    let common = git(repo, &["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .ok_or_else(|| anyhow!("could not locate the worktree state for rescue branch {branch}"))?;
    let common = Path::new(common.trim_end_matches('\n'));
    if operation_uses_branch(common, branch, reference)? {
        return Ok(true);
    }
    let worktrees = match std::fs::read_dir(common.join("worktrees")) {
        Ok(worktrees) => worktrees,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    for entry in worktrees {
        let entry = entry?;
        if entry.file_type()?.is_dir() && operation_uses_branch(&entry.path(), branch, reference)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn operation_uses_branch(git_dir: &Path, branch: &str, reference: &str) -> Result<bool> {
    // Git detaches HEAD during rebase and bisect, so %(worktreepath) alone misses these branches.
    for (file, expected) in [
        ("rebase-merge/head-name", reference),
        ("rebase-apply/head-name", reference),
        ("rebase-merge/update-refs", reference),
        ("BISECT_START", branch),
    ] {
        let path = git_dir.join(file);
        match std::fs::read_to_string(&path) {
            Ok(text) if text.lines().any(|line| line == expected) => return Ok(true),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
        }
    }
    Ok(false)
}

fn remove(b: &Backup) -> Result<()> {
    match b.kind.as_str() {
        "files" => {
            let p = b.path.as_deref().ok_or_else(|| anyhow!("backup has no path"))?;
            let p = Path::new(p);
            if !p.starts_with(dir()) {
                bail!("refusing to delete {} outside poo's backups folder", tilde(p));
            }
            std::fs::remove_dir_all(p)?;
            if let Some(parent) = p.parent() {
                let _ = std::fs::remove_dir(parent); // empty date folder
            }
        }
        "stash" => {
            let entry = find_stash(b).ok_or_else(|| anyhow!("could not verify stash OID"))?
                .ok_or_else(|| anyhow!("stash not found"))?;
            let repo = Path::new(b.repo.as_deref().unwrap_or_default());
            let current = git(repo, &["rev-parse", "--verify", &entry.selector]);
            if current.as_deref().map(str::trim) != Some(&entry.oid) {
                bail!("stash list changed during prune");
            }
            git(repo, &["stash", "drop", &entry.selector])
                .ok_or_else(|| anyhow!("git stash drop {} failed", entry.selector))?;
        }
        k => bail!("unknown backup kind {}", k),
    }
    Ok(())
}

fn prune_one(b: &Backup, dry_run: bool) -> Result<u64> {
    if b.kind == "branch" {
        return Ok(if prune_branch(b, dry_run)? { b.bytes } else { 0 });
    }
    match exists(b) {
        Some(false) => Ok(0),
        None => bail!("could not verify {} backup identity", b.kind),
        Some(true) => {
            if !dry_run {
                remove(b)?;
            }
            Ok(b.bytes)
        }
    }
}

#[derive(Debug, Serialize)]
pub struct PruneResult {
    pub pruned: Vec<String>,
    pub failed: Vec<(String, String)>,
    pub freed_bytes: u64,
    pub dry_run: bool,
}

/// Prunes backups by id, or every backup older than `older_than_days` (files kind only when
/// `files_only`, which automatic pruning uses so stashes and branches stay until a person acts).
pub fn prune(ids: &[String], older_than_days: Option<u32>, files_only: bool, dry_run: bool) -> Result<PruneResult> {
    let dry_run = dry_run || crate::clean::read_only();
    let all = read_all()?;
    let cutoff = older_than_days.map(|d| now() - d as i64 * 86400);
    let selected = |b: &Backup| {
        (ids.contains(&b.id) || cutoff.is_some_and(|c| b.at < c)) && (!files_only || b.kind == "files")
    };
    let mut res = PruneResult { pruned: vec![], failed: vec![], freed_bytes: 0, dry_run };
    let mut keep = vec![];
    for b in all {
        if !selected(&b) {
            keep.push(b);
            continue;
        }
        match prune_one(&b, dry_run) {
            Ok(freed_bytes) => {
                res.pruned.push(b.id.clone());
                res.freed_bytes += freed_bytes;
            }
            Err(e) => {
                res.failed.push((b.id.clone(), e.to_string()));
                keep.push(b);
            }
        }
    }
    if !dry_run && !res.pruned.is_empty() {
        write_all(&keep)?;
    }
    Ok(res)
}

/// Copies a files backup back into its source folder, or into `to` (an existing folder, such
/// as the worktree recreated elsewhere), without overwriting anything.
pub fn restore(id: &str, to: Option<&Path>) -> Result<(String, u64)> {
    let (record, warnings) = find(id)?;
    print_warnings(&warnings);
    let record = record.ok_or_else(|| anyhow!("no backup `{id}`"))?;
    restore_record(&record, to)
}

pub fn restore_record(b: &Backup, to: Option<&Path>) -> Result<(String, u64)> {
    let id = &b.id;
    if to.is_some() && b.kind != "files" {
        bail!("--to only applies to file backups; backup `{}` is a {}", id, b.kind);
    }
    match b.kind.as_str() {
        "files" => {
            let from = PathBuf::from(b.path.clone().ok_or_else(|| anyhow!("backup has no path"))?);
            let to = match to {
                Some(t) if !t.is_dir() => bail!("{} is not a folder; create it (git worktree add) first", tilde(t)),
                Some(t) => t.to_path_buf(),
                None => PathBuf::from(&b.source),
            };
            if !to.is_dir() {
                bail!(
                    "{} no longer exists; the files are in {}. Recreate the worktree (git worktree add) and run poo backups restore {} --to <its folder>, or copy them from there",
                    tilde(&to),
                    tilde(&from),
                    id
                );
            }
            let mut n = 0;
            for f in walk(&from).with_context(|| format!("reading file backup {}", tilde(&from)))? {
                let rel = f.strip_prefix(&from)?;
                let dest = to.join(rel);
                if dest.exists() {
                    continue;
                }
                std::fs::create_dir_all(dest.parent().unwrap())?;
                std::fs::copy(&f, &dest)?;
                n += 1;
            }
            Ok((format!("restored {} into {}", crate::util::plural(n, "file"), tilde(&to)), n))
        }
        "stash" => {
            let repo = tilde(Path::new(b.repo.as_deref().unwrap_or_default()));
            let message = match find_stash(b) {
                Some(Some(entry)) => format!("recreate the worktree, then in it run: git stash apply {} (stash in {repo})", entry.oid),
                Some(None) => bail!("stash not found in {repo}"),
                None => {
                    let hint = b.oid.as_deref().or(b.r#ref.as_deref()).unwrap_or_default();
                    format!("unverified stash in {repo}. Inspect git stash list --format='%H %gs' for {hint:?} before restoring.")
                }
            };
            Ok((message, 0))
        }
        "branch" => {
            let branch = b.r#ref.as_deref().unwrap_or_default();
            let message = match rescue_presence(b) {
                Some(true) => format!("the commits are on branch {branch}: git worktree add <path> {branch}"),
                Some(false) => bail!("rescue branch {branch} no longer preserves the recorded head"),
                None => format!("unverified rescue branch {branch}; inspect its history before restoring"),
            };
            Ok((message, 0))
        }
        _ => bail!("unknown backup kind"),
    }
}

fn walk(d: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out = vec![];
    for entry in std::fs::read_dir(d)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            out.extend(walk(&path)?);
        } else {
            out.push(path);
        }
    }
    Ok(out)
}
