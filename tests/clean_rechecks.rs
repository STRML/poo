//! What can change between the scan and a clean by id: an agent opens the worktree, someone
//! commits in it, an app that uses a cache starts. The clean looks again with the process
//! list it already has. Everything runs in a throwaway HOME and POO_HOME. The agent and
//! app are copies of this test binary. One test: env vars are process-wide.
#![cfg(target_os = "macos")]

mod clean_support;

use clean_support::clean;
use poo::catalog;
use poo::clean::{self, CleanOptions};
use poo::config::Config;
use poo::model::*;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "init.defaultBranch=main", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
}

fn item(path: &Path, rule: &str, kind: &str) -> Item {
    serde_json::from_value(serde_json::json!({
        "id": poo::util::short_hash(&path.to_string_lossy()), "path": path, "name": path.file_name().unwrap().to_string_lossy(),
        "rule": rule, "bucket": "caches", "group": "G", "bytes": 1, "total_bytes": 1, "files": 1, "tier": "cold",
        "cost": "rebuild", "reasons": [], "action": {"kind": kind},
    }))
    .unwrap()
}

const PROCESS_FIXTURE: &str = "POO_TEST_PROCESS_FIXTURE";

/// Runs a process named `name` in `cwd` and waits until the process list shows it.
fn spawn_as(bin: &Path, name: &str, cwd: &Path) -> Child {
    let exe = bin.join(name);
    std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
    let mut child = Command::new(&exe)
        .args(["--exact", "agents_recent_work_and_running_apps_are_checked_again_at_clean_time"])
        .env(PROCESS_FIXTURE, "1")
        .current_dir(cwd)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("{name} fixture exited before appearing in the process list: {status}");
        }
        if poo::procs::list().iter().any(|p| p.pid == child.id() as i32 && p.name == name && p.cwd == cwd) {
            return child;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("{} never showed up in the process list", name);
}

fn set_mtime(p: &Path, when: SystemTime) {
    if p.exists() {
        std::fs::File::open(p).unwrap().set_times(std::fs::FileTimes::new().set_accessed(when).set_modified(when)).unwrap();
    }
}

fn status(res: &clean::CleanResult) -> (String, String, Vec<String>) {
    let r = &res.results[0];
    (r.status.clone(), r.reason.clone().unwrap_or_default(), r.warnings.clone())
}

#[test]
fn agents_recent_work_and_running_apps_are_checked_again_at_clean_time() {
    if std::env::var_os(PROCESS_FIXTURE).is_some() {
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    let base = std::env::temp_dir().join(format!("poo-rechecks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let base = std::fs::canonicalize(&base).unwrap();
    let home = base.join("home");
    let bin = base.join("bin");
    let repo = home.join("dev/repo");
    let cache = home.join("tools/appcache");
    for d in [&repo, &bin, &cache, &base.join("poo/config/mods")] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(cache.join("blob"), "x").unwrap();
    std::fs::write(
        base.join("poo/config/mods/fake.toml"),
        r#"
[[rule]]
id = "fake.appcache"
name = "Fake app cache"
bucket = "caches"
kind = "path"
paths = ["~/tools/appcache"]
cost = "redownload"
running_apps = ["poofakeapp"]
"#,
    )
    .unwrap();
    std::env::set_var("HOME", &home);
    std::env::set_var("POO_HOME", base.join("poo"));
    std::env::set_var("POO_CLEAN_ONLY_UNDER", &home);
    std::env::set_var("POO_NO_TELEMETRY", "1");
    std::env::remove_var("POO_STATE_DIR");
    std::env::remove_var("POO_READ_ONLY");
    let cat = catalog::load(&Config::load().unwrap());
    assert!(cat.errors.is_empty(), "{:?}", cat.errors);
    let dry = |mode| CleanOptions { dry_run: true, mode, ..Default::default() };

    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("a.txt"), "a").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "a"]);
    let wt = home.join("dev/repo-wt");
    git(&repo, &["worktree", "add", "-q", &wt.to_string_lossy()]);
    let mut wt_item = item(&wt, "git.worktrees", "worktree-remove");
    wt_item.repo = Some(repo.to_string_lossy().to_string());
    let gitdir = repo.join(".git/worktrees/repo-wt");
    let two_hours_ago = SystemTime::now() - Duration::from_secs(7200);
    let age_worktree = || {
        for f in ["HEAD", "logs/HEAD", "ORIG_HEAD"] {
            set_mtime(&gitdir.join(f), two_hours_ago);
        }
    };

    // Quiet and nobody in it: a standard clean takes it.
    age_worktree();
    let (s, why, _) = status(&clean(&[wt_item.clone()], &cat, &dry(RiskLevel::Standard)));
    assert_eq!(s, "would-clean", "{}", why);

    // An agent started in it after the scan: refused without --include-in-use.
    let mut agent = spawn_as(&bin, "claude", &wt);
    let (s, why, _) = status(&clean(&[wt_item.clone()], &cat, &dry(RiskLevel::Standard)));
    assert_eq!(s, "skipped");
    assert!(why.contains("claude") && why.contains("--include-in-use"), "{}", why);
    let (s, why, warnings) = status(&clean(&[wt_item.clone()], &cat, &dry(RiskLevel::Force)));
    assert_eq!(s, "would-clean", "{}", why);
    assert!(warnings.iter().any(|w| w.contains("claude")), "{:?}", warnings);
    let _ = agent.kill();
    let _ = agent.wait();

    // A commit after the scan: used recently, refused without --include-in-use.
    std::fs::write(wt.join("b.txt"), "b").unwrap();
    git(&wt, &["add", "-A"]);
    git(&wt, &["commit", "-qm", "b"]);
    let (s, why, _) = status(&clean(&[wt_item.clone()], &cat, &dry(RiskLevel::Standard)));
    assert_eq!(s, "skipped");
    assert!(why.contains("--include-in-use"), "{}", why);
    let (s, why, _) = status(&clean(&[wt_item.clone()], &cat, &dry(RiskLevel::Force)));
    assert_eq!(s, "would-clean", "{}", why);

    // The app the rule names started after the scan: its cache stays below danger mode.
    let cache_item = item(&cache, "fake.appcache", "delete");
    let (s, why, _) = status(&clean(&[cache_item.clone()], &cat, &dry(RiskLevel::Force)));
    assert_eq!(s, "would-clean", "{}", why);
    let mut app = spawn_as(&bin, "poofakeapp", &base);
    for mode in [RiskLevel::Standard, RiskLevel::Force] {
        let (s, why, _) = status(&clean(&[cache_item.clone()], &cat, &dry(mode)));
        assert_eq!(s, "skipped");
        assert!(why.contains("poofakeapp") && why.contains("--dangerously-include-protected"), "{}", why);
    }
    let (s, why, warnings) = status(&clean(&[cache_item.clone()], &cat, &dry(RiskLevel::Danger)));
    assert_eq!(s, "would-clean", "{}", why);
    assert!(warnings.iter().any(|w| w.contains("poofakeapp")), "{:?}", warnings);
    let _ = app.kill();
    let _ = app.wait();
    assert!(cache.join("blob").exists() && wt.exists(), "dry runs only");

    let _ = std::fs::remove_dir_all(&base);
}
