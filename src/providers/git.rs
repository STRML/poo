//! Git repos, linked worktrees and ignored folders.

use crate::util::{run_capture, run_capture_bytes};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WorktreeInfo {
    pub path: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub detached: bool,
    pub locked: bool,
    pub prunable: bool,
    pub is_main: bool,
}

pub fn git(dir: &Path, args: &[&str], timeout: u64) -> Option<String> {
    let d = dir.to_string_lossy().to_string();
    // --no-optional-locks: never refresh .git/index, which would make poo itself look like activity.
    let mut cmd = vec!["git", "--no-optional-locks", "-C", d.as_str()];
    cmd.extend_from_slice(args);
    run_capture(&cmd, timeout)
}

pub fn worktrees(repo: &Path) -> Vec<WorktreeInfo> {
    let Some(out) = git(repo, &["worktree", "list", "--porcelain"], 10) else { return vec![] };
    let mut list = vec![];
    let mut cur: Option<WorktreeInfo> = None;
    for line in out.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            if let Some(w) = cur.take() {
                list.push(w);
            }
            cur = Some(WorktreeInfo {
                path: PathBuf::from(p),
                head: None,
                branch: None,
                detached: false,
                locked: false,
                prunable: false,
                is_main: list.is_empty(),
            });
        } else if let Some(w) = cur.as_mut() {
            if let Some(h) = line.strip_prefix("HEAD ") {
                w.head = Some(h.to_string());
            } else if let Some(b) = line.strip_prefix("branch ") {
                w.branch = Some(b.trim_start_matches("refs/heads/").to_string());
            } else if line == "detached" {
                w.detached = true;
            } else if line.starts_with("locked") {
                w.locked = true;
            } else if line.starts_with("prunable") {
                w.prunable = true;
            }
        }
    }
    if let Some(w) = cur {
        list.push(w);
    }
    list
}

/// Resolves the git dir of a checkout: `.git` dir, or the target of a `.git` file.
pub fn git_dir(checkout: &Path) -> Option<PathBuf> {
    let dot = checkout.join(".git");
    let md = std::fs::symlink_metadata(&dot).ok()?;
    if md.is_dir() {
        return Some(dot);
    }
    let text = std::fs::read_to_string(&dot).ok()?;
    let p = text.trim().strip_prefix("gitdir:")?.trim();
    let p = PathBuf::from(p);
    Some(if p.is_absolute() { p } else { checkout.join(p) })
}

/// Last commit, checkout, merge or rebase in the checkout. The index is not used: any tool
/// running `git status` rewrites it, so it says nothing about real work.
pub fn last_activity(checkout: &Path) -> Option<i64> {
    let gd = git_dir(checkout)?;
    let mut best = None;
    for f in ["HEAD", "logs/HEAD", "ORIG_HEAD"] {
        if let Some(t) = crate::fsutil::mtime(&gd.join(f)) {
            best = Some(best.map_or(t, |b: i64| b.max(t)));
        }
    }
    best
}

/// Uncommitted work in a checkout: modified tracked files, and untracked paths that are
/// not build output poo already knows about (agents often leave .dd or build/ unignored).
pub struct DirtyState {
    pub modified: Vec<OsString>,
    pub untracked: Vec<OsString>,
}

impl DirtyState {
    pub fn is_dirty(&self) -> bool {
        !self.modified.is_empty() || !self.untracked.is_empty()
    }
    pub fn summary(&self) -> String {
        let mut parts = vec![];
        let m = self.modified.len();
        if m > 0 {
            parts.push(format!("{} modified file{}", m, if m == 1 { "" } else { "s" }));
        }
        if !self.untracked.is_empty() {
            let shown: Vec<String> = self.untracked.iter().take(3).map(|s| s.to_string_lossy().into_owned()).collect();
            parts.push(format!("untracked {}{}", shown.join(", "), if self.untracked.len() > 3 { ", ..." } else { "" }));
        }
        parts.join("; ")
    }
}

fn nul_paths(output: &[u8]) -> impl Iterator<Item = &OsStr> {
    output.split(|&b| b == 0).filter(|path| !path.is_empty()).map(OsStr::from_bytes)
}

pub fn dirty_state(checkout: &Path, artifacts: &[PathBuf]) -> Option<DirtyState> {
    let dir = checkout.to_str()?;
    // -z prints paths raw (no C quoting) and a rename as "XY new\0old\0": both sides go
    // in, so stashing takes the deletion of the old path along with the new one.
    let status = run_capture_bytes(&["git", "--no-optional-locks", "-C", dir, "status", "--porcelain", "-z", "--ignore-submodules=dirty", "-uno"], 20)?;
    let mut modified: Vec<OsString> = Vec::new();
    let mut entries = status.split(|&b| b == 0).filter(|e| !e.is_empty());
    while let Some(entry) = entries.next() {
        if entry.len() <= 3 {
            continue;
        }
        modified.push(OsStr::from_bytes(&entry[3..]).to_os_string());
        if matches!(entry[0], b'R' | b'C') || matches!(entry[1], b'R' | b'C') {
            if let Some(from) = entries.next() {
                modified.push(OsStr::from_bytes(from).to_os_string());
            }
        }
    }
    let ls_files = ["git", "--no-optional-locks", "-C", dir, "ls-files", "--others", "--exclude-standard", "-z"];
    let mut grouped_args = ls_files.to_vec();
    grouped_args.extend(["--directory", "--no-empty-directory"]);
    let grouped = run_capture_bytes(&grouped_args, 20)?;
    let is_artifact = |path: &Path| artifacts.iter().any(|artifact| path.starts_with(artifact));
    let mut untracked = Vec::new();
    let mut mixed = Vec::new();
    for path in nul_paths(&grouped) {
        let absolute = checkout.join(path);
        if is_artifact(&absolute) {
            continue;
        }
        if path.as_bytes().ends_with(b"/") && artifacts.iter().any(|artifact| artifact.starts_with(&absolute)) {
            mixed.push(absolute);
        } else {
            untracked.push(path.to_os_string());
        }
    }
    // Keep fully eligible directories grouped to avoid overflowing git stash's argument list.
    if !mixed.is_empty() {
        let files = run_capture_bytes(&ls_files, 20)?;
        for path in nul_paths(&files) {
            let absolute = checkout.join(path);
            if mixed.iter().any(|dir| absolute.starts_with(dir)) && !is_artifact(&absolute) {
                untracked.push(path.to_os_string());
            }
        }
    }
    Some(DirtyState { modified, untracked })
}

pub fn is_dirty(checkout: &Path) -> Option<bool> {
    dirty_state(checkout, &[]).map(|d| d.is_dirty())
}

pub fn default_branch(repo: &Path) -> Option<String> {
    if let Some(out) = git(repo, &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"], 5) {
        let b = out.trim().to_string();
        if !b.is_empty() {
            return Some(b);
        }
    }
    for b in ["main", "master", "trunk", "develop"] {
        if git(repo, &["rev-parse", "--verify", "--quiet", b], 5).is_some() {
            return Some(b.to_string());
        }
    }
    None
}

/// How a branch's work reached the default branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Landed {
    /// Its commits are ancestors of the default branch (fast-forward or merge commit).
    Ancestor,
    /// Merging it into the default branch changes nothing: squash or rebase merges.
    Tree,
    /// Every commit has an equivalent patch in the default branch (rebase merges).
    Patch,
    /// Its pull request merged. `extra` counts local commits made after the merged head;
    /// None when that head is not in this clone, so poo cannot tell.
    Pr { number: u64, extra: Option<u64> },
    /// Its upstream branch was deleted (hosts do this on merge). A hint, not proof.
    Gone,
}

impl Landed {
    /// The work is in the default branch, so removing the checkout loses nothing.
    pub fn complete(&self) -> bool {
        match self {
            Landed::Ancestor | Landed::Tree | Landed::Patch => true,
            Landed::Pr { extra, .. } => *extra == Some(0),
            Landed::Gone => false,
        }
    }
    pub fn tag(&self) -> &'static str {
        match self {
            Landed::Ancestor => "ancestor",
            Landed::Tree => "tree",
            Landed::Patch => "patch",
            Landed::Pr { .. } => "pr",
            Landed::Gone => "gone",
        }
    }
    /// What the user reads, after "its work".
    pub fn describe(&self, default: &str) -> String {
        match self {
            Landed::Ancestor => format!("its commits are already in {}", default),
            Landed::Tree | Landed::Patch => format!("its changes are already in {} (squash or rebase merge)", default),
            Landed::Pr { number, extra: Some(0) } => format!("its pull request #{} merged into {}", number, default),
            Landed::Pr { number, extra: Some(n) } => format!(
                "its pull request #{} merged; {} local commit{} made after it never landed",
                number,
                n,
                if *n == 1 { "" } else { "s" }
            ),
            Landed::Pr { number, extra: None } => format!("its pull request #{} merged; local commits may differ from what merged", number),
            Landed::Gone => "its remote branch was deleted, usually after a merge".to_string(),
        }
    }
}

fn succeeds(repo: &Path, args: &[&str]) -> bool {
    let d = repo.to_string_lossy().to_string();
    std::process::Command::new("git")
        .args(["--no-optional-locks", "-C", &d])
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// The default branch refs that exist: the remote one first, it is the freshest.
fn default_targets(repo: &Path, default: &str) -> Vec<String> {
    let local = default.trim_start_matches("origin/").to_string();
    let mut v = vec![];
    for t in [format!("origin/{}", local), default.to_string(), local] {
        if !v.contains(&t) && git(repo, &["rev-parse", "--verify", "--quiet", &format!("{}^{{commit}}", t)], 5).is_some() {
            v.push(t);
        }
    }
    v
}

/// Whether `head` is already contained in the default branch, locally or on the remote.
pub fn is_merged(repo: &Path, head: &str, default: &str) -> bool {
    landed(repo, head, default, None).map_or(false, |l| l.complete())
}

/// Whether and how `head`'s work reached the default branch, from cheapest check to dearest.
/// `branch` enables the upstream check; PR state is asked separately (see `merged_pr`).
pub fn landed(repo: &Path, head: &str, default: &str, branch: Option<&str>) -> Option<Landed> {
    let targets = default_targets(repo, default);
    if targets.iter().any(|t| succeeds(repo, &["merge-base", "--is-ancestor", head, t])) {
        return Some(Landed::Ancestor);
    }
    let target = targets.first()?;
    // Commits only on this branch. Huge counts mean an unrelated or very old base: skip
    // the content checks rather than make git chew on them.
    let ahead: u64 = git(repo, &["rev-list", "--count", &format!("{}..{}", target, head)], 10)?.trim().parse().ok()?;
    if ahead > 0 && ahead <= 500 {
        let merged_tree = git(repo, &["merge-tree", "--write-tree", target, head], 20).and_then(|o| o.lines().next().map(|l| l.trim().to_string()));
        let main_tree = git(repo, &["rev-parse", &format!("{}^{{tree}}", target)], 5).map(|o| o.trim().to_string());
        if merged_tree.is_some() && merged_tree == main_tree {
            return Some(Landed::Tree);
        }
        if let Some(out) = git(repo, &["cherry", target, head], 20) {
            let lines: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
            if !lines.is_empty() && lines.iter().all(|l| l.starts_with('-')) {
                return Some(Landed::Patch);
            }
        }
    }
    let b = branch?;
    let track = git(repo, &["for-each-ref", "--format=%(upstream)|%(upstream:track)", &format!("refs/heads/{}", b)], 5)?;
    let (upstream, state) = track.trim().split_once('|')?;
    (!upstream.is_empty() && state.contains("gone")).then_some(Landed::Gone)
}

/// A merged pull request for `branch`, through the GitHub CLI: (number, merged head sha).
/// Outer None: gh could not answer (not installed, signed out, offline, not on GitHub).
pub fn merged_pr(repo: &Path, branch: &str) -> Option<Option<(u64, String)>> {
    let slug = github_slug(repo)?;
    let out = run_capture(
        &["gh", "pr", "list", "-R", &slug, "--head", branch, "--state", "merged", "--limit", "1", "--json", "number,headRefOid"],
        15,
    )?;
    let v: serde_json::Value = serde_json::from_str(&out).ok()?;
    let Some(pr) = v.as_array()?.first() else { return Some(None) };
    Some(Some((pr.get("number")?.as_u64()?, pr.get("headRefOid")?.as_str()?.to_string())))
}

/// `owner/name` of the origin remote when it is on github.com.
pub fn github_slug(repo: &Path) -> Option<String> {
    let url = git(repo, &["remote", "get-url", "origin"], 5)?;
    let url = url.trim().trim_end_matches('/').trim_end_matches(".git");
    let rest = url
        .strip_prefix("git@github.com:")
        .or_else(|| url.strip_prefix("https://github.com/"))
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))?;
    let mut parts = rest.split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    (!owner.is_empty() && !name.is_empty() && parts.next().is_none()).then(|| format!("{}/{}", owner, name))
}

/// Local commits made after `merged_head`; None when that commit is not in this clone.
pub fn commits_after(repo: &Path, merged_head: &str, head: &str) -> Option<u64> {
    if !succeeds(repo, &["cat-file", "-e", &format!("{}^{{commit}}", merged_head)]) {
        return None;
    }
    git(repo, &["rev-list", "--count", &format!("{}..{}", merged_head, head)], 10)?.trim().parse().ok()
}

/// Whether a commit is reachable from any branch or remote branch.
pub fn reachable(repo: &Path, head: &str) -> bool {
    git(repo, &["for-each-ref", "--contains", head, "--count=1", "refs/heads", "refs/remotes"], 10)
        .map_or(false, |o| !o.trim().is_empty())
}

/// Ignored files (not folders) small enough to be config: .env, Local.xcconfig, keys.
pub fn small_ignored_files(checkout: &Path, max_bytes: u64) -> Result<Vec<PathBuf>, String> {
    let dir = checkout.to_str().ok_or("worktree path is not valid UTF-8")?;
    let out = run_capture_bytes(
        &["git", "--no-optional-locks", "-C", dir, "ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "-z"],
        30,
    ).ok_or("could not list ignored files for backup")?;
    let mut files = Vec::new();
    for entry in out.split(|&b| b == 0).filter(|s| !s.is_empty() && !s.ends_with(b"/")) {
        let path = PathBuf::from(OsStr::from_bytes(entry));
        let metadata = std::fs::symlink_metadata(checkout.join(&path))
            .map_err(|e| format!("could not inspect ignored file for backup: {}", e))?;
        if metadata.is_file() && metadata.len() <= max_bytes {
            files.push(path);
        }
    }
    Ok(files)
}

/// Ignored directories at the top of each ignored subtree, relative to the repo.
pub fn ignored_dirs(repo: &Path) -> Vec<PathBuf> {
    let Some(out) = git(
        repo,
        &["ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "-z"],
        30,
    ) else {
        return vec![];
    };
    out.split('\0')
        .filter(|s| s.ends_with('/'))
        .map(|s| repo.join(s.trim_end_matches('/')))
        .collect()
}

pub fn agent_for_path(path: &Path, homes: &[(PathBuf, String)]) -> Option<String> {
    for (home, agent) in homes {
        if path.starts_with(home) {
            return Some(agent.clone());
        }
    }
    let s = path.to_string_lossy();
    let guesses = [
        ("/.claude/worktrees/", "claude"),
        ("/.codex/worktrees/", "codex"),
        ("/conductor/", "conductor"),
        ("/.cursor/worktrees/", "cursor"),
        ("/.opencode/", "opencode"),
        ("/.t3/", "t3code"),
        ("/.superset/", "superset"),
        ("/.crystal/", "crystal"),
        ("/.vibe-kanban/", "vibe-kanban"),
        ("/.sculptor/", "sculptor"),
        ("/.terragon/", "terragon"),
    ];
    guesses.iter().find(|(m, _)| s.contains(m)).map(|(_, a)| a.to_string())
}
