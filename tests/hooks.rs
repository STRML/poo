//! The agent hook when another clean is running: agents often finish together, and nothing
//! retries a hook, so it waits for the clean ahead of it instead of leaving its worktree's
//! build output behind. Builds a throwaway home in $TMPDIR. One test: env vars are process-wide.
#![cfg(unix)]

use poo::schedule::RunLock;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "init.defaultBranch=main", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
}

#[test]
fn hook_waits_for_a_running_clean() {
    let home = std::env::temp_dir().join(format!("poo-hook-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let repo = home.join("dev/app");
    let wt = home.join("dev/app-wt");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(home.join(".poo/config")).unwrap();
    std::fs::write(home.join(".poo/config/config.toml"), "[hooks]\nnotify = false\n").unwrap();
    std::fs::write(repo.join("package.json"), "{\"name\":\"app\"}\n").unwrap();
    std::fs::write(repo.join(".gitignore"), "node_modules/\n").unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    // A worktree whose work landed (nothing past main), with build output in it.
    git(&repo, &["worktree", "add", "-q", "-b", "feat", wt.to_str().unwrap()]);
    let deps = wt.join("node_modules/left-pad");
    std::fs::create_dir_all(&deps).unwrap();
    std::fs::write(deps.join("index.js"), vec![b'x'; 1 << 20]).unwrap();

    std::env::set_var("POO_HOME", home.join(".poo"));
    let log_path = home.join(".poo/state/hooks.log");

    // Another clean holds the run lock and finishes a moment after the hook starts.
    let out = hook_behind_a_clean(&home, &wt, || {});
    let log = std::fs::read_to_string(&log_path).unwrap_or_default();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    // A slow start adds "(running for 6s)" before "to finish".
    assert!(log.contains("app-wt: waiting for the scheduled clean `guard`"), "the hook did not wait for the clean ahead of it: {}", log);
    assert!(log.contains("(1 cleaned, 0 skipped)"), "{}", log);
    assert!(!wt.join("node_modules").exists(), "the worktree's build output is still there: {}", log);

    // Work that lands on the branch while the hook waits is not landed: the hook decides
    // again once it has the lock and leaves the worktree alone.
    let wt2 = home.join("dev/app-wt2");
    git(&repo, &["worktree", "add", "-q", "-b", "feat2", wt2.to_str().unwrap()]);
    let deps = wt2.join("node_modules/left-pad");
    std::fs::create_dir_all(&deps).unwrap();
    std::fs::write(deps.join("index.js"), vec![b'x'; 1 << 20]).unwrap();
    let during = wt2.clone();
    let out = hook_behind_a_clean(&home, &wt2, move || {
        std::fs::write(during.join("feature.txt"), "new work\n").unwrap();
        git(&during, &["add", "feature.txt"]);
        git(&during, &["commit", "-q", "-m", "new work"]);
    });
    let log = std::fs::read_to_string(&log_path).unwrap_or_default();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(log.contains("new work arrived while waiting; left alone"), "{}", log);
    assert!(wt2.join("node_modules").exists(), "the hook cleaned a worktree whose work has not landed: {}", log);

    // Antigravity CLI Stop hook must emit valid `{}` JSON on stdout and skip when `fullyIdle: false`.
    let mut child = Command::new(env!("CARGO_BIN_EXE_poo"))
        .args(["hook", "agent-done", "--agent", "agy"])
        .env("HOME", &home)
        .env("POO_HOME", home.join(".poo"))
        .env("POO_NO_UPDATE_CHECK", "1")
        .env("POO_NO_TELEMETRY", "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        let payload = format!("{{\"cwd\":\"{}\",\"fullyIdle\":false}}", wt2.display());
        child.stdin.take().unwrap().write_all(payload.as_bytes()).unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "{}");

    let _ = std::fs::remove_dir_all(&home);
}

/// Runs the hook for `wt` while another clean holds the run lock. Once the hook says it is
/// waiting, the holder runs `during` and lets go.
fn hook_behind_a_clean(home: &Path, wt: &Path, during: impl FnOnce() + Send + 'static) -> std::process::Output {
    let held = RunLock::try_acquire("schedule:guard").expect("lock");
    let log_path = home.join(".poo/state/hooks.log");
    let mark = format!("{}: waiting for", wt.file_name().unwrap().to_string_lossy());
    let releaser = std::thread::spawn(move || {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(60) && !std::fs::read_to_string(&log_path).unwrap_or_default().contains(&mark) {
            std::thread::sleep(Duration::from_millis(50));
        }
        during();
        drop(held);
    });
    let out = Command::new(env!("CARGO_BIN_EXE_poo"))
        .args(["hook", "agent-done", "--agent", "claude", "--cwd", wt.to_str().unwrap(), "--detached"])
        .env("HOME", home)
        .env("POO_HOME", home.join(".poo"))
        .env("POO_NO_UPDATE_CHECK", "1")
        .env("POO_NO_TELEMETRY", "1")
        .output()
        .unwrap();
    releaser.join().unwrap();
    out
}
