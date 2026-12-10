//! Commits made in a detached worktree after the scan: the report poo cleans from says
//! nothing about them, so the clean asks git again before the worktree goes. Everything runs
//! in a throwaway HOME and POO_HOME. One test: env vars are process-wide.
#![cfg(unix)]

mod clean_support;

use clean_support::clean;
use poo::catalog;
use poo::clean::CleanOptions;
use poo::config::Config;
use poo::model::*;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "init.defaultBranch=main", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit(dir: &Path, file: &str) {
    std::fs::write(dir.join(file), file).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-qm", file]);
}

/// A worktree item as a scan made before the commit saw it: detached at a commit main has.
fn item(wt: &Path, repo: &Path) -> Item {
    serde_json::from_value(serde_json::json!({
        "id": poo::util::short_hash(&wt.to_string_lossy()), "path": wt, "name": wt.file_name().unwrap().to_string_lossy(),
        "rule": "git.worktrees", "bucket": "worktrees", "group": "G", "bytes": 1, "total_bytes": 1, "files": 1,
        "tier": "cold", "cost": "rebuild", "reasons": [], "action": {"kind": "worktree-remove"}, "repo": repo,
    }))
    .unwrap()
}

#[test]
fn detached_commits_made_after_the_scan_are_rescued_or_refused() {
    let base = std::env::temp_dir().join(format!("poo-detached-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let base = std::fs::canonicalize(&base).unwrap();
    let home = base.join("home");
    let repo = home.join("dev/repo");
    for d in [&repo, &base.join("poo/config")] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::env::set_var("HOME", &home);
    std::env::set_var("POO_HOME", base.join("poo"));
    std::env::set_var("POO_CLEAN_ONLY_UNDER", &home);
    std::env::set_var("POO_NO_TELEMETRY", "1");
    std::env::remove_var("POO_STATE_DIR");
    std::env::remove_var("POO_READ_ONLY");
    let cat = catalog::load(&Config::load().unwrap());

    git(&repo, &["init", "-q"]);
    commit(&repo, "a.txt");
    let add = |name: &str| {
        let wt = home.join("dev").join(name);
        git(&repo, &["worktree", "add", "-q", "--detach", &wt.to_string_lossy(), "main"]);
        commit(&wt, &format!("{}.txt", name));
        let head = git(&wt, &["rev-parse", "HEAD"]);
        (wt, head)
    };
    let contains = |head: &str| git(&repo, &["for-each-ref", "--contains", head, "refs/heads"]);

    // Rescue branches on (the default): the commit gets a poo/ branch, whatever the report said.
    let (wt, head) = add("rescued");
    let force = CleanOptions { mode: RiskLevel::Force, ..Default::default() };
    let res = clean(&[item(&wt, &repo)], &cat, &force);
    assert_eq!(res.results[0].status, "cleaned", "{:?}", res.results[0]);
    assert!(!wt.exists());
    assert!(contains(&head).contains("refs/heads/poo/rescued-"), "rescued on a branch: {:?}", res.results[0]);

    // Rescue branches off: refused below danger mode.
    let mut off = force.clone();
    off.backup.rescue_branches = false;
    let (wt, head) = add("kept");
    let res = clean(&[item(&wt, &repo)], &cat, &off);
    assert_eq!(res.results[0].status, "skipped", "{:?}", res.results[0]);
    assert!(res.results[0].reason.as_deref().unwrap().contains("rescue_branches"), "{:?}", res.results[0]);
    assert!(wt.exists());

    // Danger mode with rescue off removes it and says the commits are lost, not "in the reflog".
    off.mode = RiskLevel::Danger;
    let res = clean(&[item(&wt, &repo)], &cat, &off);
    assert_eq!(res.results[0].status, "cleaned", "{:?}", res.results[0]);
    let said = res.results[0].notes.join(" ");
    assert!(said.contains("lost") && !said.contains("reflog"), "{:?}", res.results[0]);
    assert!(contains(&head).is_empty());

    let _ = std::fs::remove_dir_all(&base);
}
