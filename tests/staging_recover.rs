//! A clean that dies after moving a worktree's ignored folders aside (before git removed the
//! worktree, or before the staging folder was handed to the reaper) must not hide them
//! forever: the next clean or `poo gc` puts back what still has a place, buries the rest, and
//! `poo doctor` lists what it could not handle. Everything runs in a throwaway HOME and
//! POO_HOME. One test: env vars are process-wide.
#![cfg(unix)]

use poo::clean;
use poo::delete::{self, Staging};
use std::path::{Path, PathBuf};

fn staging_dirs() -> Vec<PathBuf> {
    std::fs::read_dir(delete::graveyard())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".staging-"))
        .map(|e| e.path())
        .collect()
}

/// A pid that no longer runs: a child that already exited.
fn dead_pid() -> u32 {
    let mut c = std::process::Command::new("/usr/bin/true").spawn().unwrap();
    let pid = c.id();
    c.wait().unwrap();
    pid
}

fn fill(dir: &Path) {
    std::fs::create_dir_all(dir.join("pkg")).unwrap();
    std::fs::write(dir.join("pkg/index.js"), "1").unwrap();
}

#[test]
fn an_interrupted_clean_gives_staged_folders_back() {
    let base = std::env::temp_dir().join(format!("poo-staging-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let base = std::fs::canonicalize(&base).unwrap();
    let home = base.join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::env::set_var("HOME", &home);
    std::env::set_var("POO_HOME", base.join("poo"));
    std::env::set_var("POO_CLEAN_ONLY_UNDER", &home);
    std::env::set_var("POO_NO_TELEMETRY", "1");
    std::env::remove_var("POO_STATE_DIR");
    std::env::remove_var("POO_READ_ONLY");

    // A worktree that is still there, and one git already removed.
    let kept = home.join("dev/wt/node_modules");
    let gone = home.join("dev/removed/node_modules");
    fill(&kept);
    fill(&gone);
    let mut s = Staging::new(&home.join("dev/wt")).unwrap();
    s.take(&kept).unwrap();
    s.take(&gone).unwrap();
    assert!(!kept.exists() && !gone.exists());
    // The clean dies here: nothing commits or undoes the staging folder.
    std::mem::forget(s);
    std::fs::remove_dir_all(home.join("dev/removed")).unwrap();

    // While its clean runs, nothing touches it, and doctor does not call it a leftover.
    let dirs = staging_dirs();
    assert_eq!(dirs.len(), 1);
    assert_eq!(delete::recover_staging().restored, 0);
    assert!(delete::staging_leftovers().is_empty());
    assert!(!kept.exists());

    // Once that process is gone, `poo gc` puts the worktree's folder back and erases the one
    // whose worktree is gone.
    let manifest = dirs[0].join("poo-staging.json");
    let mut m: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    m["pid"] = dead_pid().into();
    std::fs::write(&manifest, serde_json::to_vec(&m).unwrap()).unwrap();
    assert_eq!(delete::staging_leftovers(), dirs, "doctor lists it until something handles it");
    clean::empty_graveyard();
    assert_eq!(std::fs::read_to_string(kept.join("pkg/index.js")).unwrap(), "1", "put back");
    assert!(!home.join("dev/removed").exists(), "not recreated");
    assert!(staging_dirs().is_empty() && delete::pending().is_empty(), "buried and erased");
    assert!(delete::staging_leftovers().is_empty());

    // A staging folder poo cannot read is left for the user, and doctor says so.
    let odd = delete::graveyard().join(".staging-odd");
    std::fs::create_dir_all(odd.join("0")).unwrap();
    clean::empty_graveyard();
    assert!(odd.join("0").exists());
    assert_eq!(delete::staging_leftovers(), vec![odd]);

    let _ = std::fs::remove_dir_all(&base);
}
