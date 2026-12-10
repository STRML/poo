//! The agent hook when another clean is running: agents often finish together, and nothing
//! retries a hook, so it waits for the clean ahead of it instead of leaving its worktree's
//! build output behind. Builds a throwaway home in $TMPDIR. One test: env vars are process-wide.
#![cfg(unix)]

use poo::schedule::RunLock;
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn poo(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_poo"));
    cmd.env("HOME", home)
        .env("POO_HOME", home.join(".poo"))
        .env("TMPDIR", home.join("tmp"))
        .env("POO_NO_UPDATE_CHECK", "1")
        .env("POO_NO_TELEMETRY", "1");
    cmd
}

fn hook_home(name: &str) -> std::path::PathBuf {
    let home = std::env::temp_dir().join(format!("poo-hook-{}-{}", name, std::process::id()));
    std::fs::create_dir_all(home.join("tmp")).unwrap();
    std::fs::create_dir_all(home.join(".gemini/config")).unwrap();
    home
}

fn antigravity_installed(home: &Path) -> bool {
    let out = poo(home).args(["hooks", "status", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    report["targets"].as_array().unwrap().iter().find(|target| target["id"] == "antigravity").unwrap()["installed"].as_bool().unwrap()
}

#[test]
fn antigravity_install_preserves_other_stop_handlers() {
    let home = hook_home("preserve");
    let file = home.join(".gemini/config/hooks.json");
    let other = json!({"type": "command", "command": "other"});
    std::fs::write(&file, json!({"poo": {"Stop": [other]}}).to_string()).unwrap();

    for _ in 0..2 {
        let out = poo(&home).args(["hooks", "install", "antigravity", "--yes"]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let handlers = saved["poo"]["Stop"].as_array().unwrap();
        assert_eq!(handlers.len(), 2, "{handlers:?}");
        assert_eq!(handlers[0], other);
        assert!(handlers[1]["command"].as_str().unwrap().contains("hook agent-done --agent antigravity"));
    }

    let installed: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let moved = json!({"custom-name": installed["poo"]});
    std::fs::write(&file, moved.to_string()).unwrap();
    let out = poo(&home).args(["hooks", "install", "antigravity", "--yes"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap(), moved);
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn antigravity_reinstall_refreshes_existing_commands_in_place() {
    let home = hook_home("refresh");
    let file = home.join(".gemini/config/hooks.json");
    let other = json!({"type": "command", "command": "other"});
    let stale = json!({
        "type": "command",
        "command": "\"/old location/poo\" hook agent-done --agent agy",
        "timeout": 47
    });
    let cmd = format!(
        "\"{}\" hook agent-done --agent antigravity",
        std::fs::canonicalize(env!("CARGO_BIN_EXE_poo")).unwrap().display()
    );
    for name in ["poo", "custom-name"] {
        let mut settings = json!({});
        settings[name] = json!({"enabled": true, "Stop": [other, stale, other]});
        std::fs::write(&file, settings.to_string()).unwrap();

        let out = poo(&home).args(["hooks", "install", "antigravity", "--yes"]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        settings[name]["Stop"][1]["command"] = json!(cmd);
        let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(saved, settings, "reinstall should update the existing handler in {name}");
    }
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn antigravity_install_isolates_a_disabled_group_with_other_handlers() {
    let home = hook_home("enable");
    let file = home.join(".gemini/config/hooks.json");
    let other = json!({"type": "command", "command": "other"});
    for event in ["Stop", "SessionStart"] {
        let mut disabled = json!({"enabled": false});
        disabled[event] = json!([other]);
        let original = json!({"poo": disabled, "poo-2": {"Stop": [other]}});
        std::fs::write(&file, original.to_string()).unwrap();
        assert!(!antigravity_installed(&home));

        for _ in 0..2 {
            let out = poo(&home).args(["hooks", "install", "antigravity", "--yes"]).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
            assert_eq!(saved["poo"], original["poo"], "{event} must stay disabled");
            assert_eq!(saved["poo-2"], original["poo-2"]);
            assert_eq!(saved.as_object().unwrap().len(), 3, "{saved}");
            assert_eq!(saved["poo-3"]["enabled"], true);
            assert_eq!(saved["poo-3"]["Stop"].as_array().unwrap().len(), 1);
            assert!(antigravity_installed(&home));
        }

        let out = poo(&home).args(["hooks", "uninstall", "antigravity"]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(saved, original);
    }
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn legacy_agy_stop_obeys_the_antigravity_stop_protocol() {
    let home = hook_home("legacy");
    std::fs::create_dir_all(home.join(".poo/state")).unwrap();
    let mut child = poo(&home)
        .args(["hook", "agent-done", "--agent", "agy"])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().unwrap();
    // Attempting to spawn a cleanup with a NUL in cwd would leave an error in the hook log.
    writeln!(child.stdin.take().unwrap(), "{}", json!({"fullyIdle": false, "cwd": "/unused\0"})).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), json!({"decision": "stop"}).to_string());
    assert!(!home.join(".poo/state/hooks.log").exists());
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn either_antigravity_marker_triggers_cli_approval() {
    let home = hook_home("approval");
    for marker in ["ANTIGRAVITY_AGENT", "ANTIGRAVITY_CONVERSATION_ID"] {
        let out = poo(&home)
            .env_remove("POO_AGENT")
            .env_remove("CLAUDECODE")
            .env_remove("CODEX_THREAD_ID")
            .env_remove("CODEX_SANDBOX")
            .env_remove("AI_AGENT")
            .env_remove("ANTIGRAVITY_AGENT")
            .env_remove("ANTIGRAVITY_CONVERSATION_ID")
            .env(marker, "fixture")
            .args(["hooks", "install", "antigravity", "--json"]).output().unwrap();
        assert_eq!(out.status.code(), Some(5), "{marker}: stdout {} stderr {}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["error"]["kind"], "needs_approval");
        assert!(err["error"]["message"].as_str().unwrap().contains("asked from antigravity"));
        assert!(!home.join(".gemini/config/hooks.json").exists());
    }
    std::fs::remove_dir_all(home).unwrap();
}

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
