#![cfg(unix)]

mod audit_support;

use audit_support::{age, Sandbox};
use serde_json::json;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn assert_scheduled_run(s: &Sandbox, actor: &str, count: usize) {
    let runs = s.snapshots();
    assert_eq!(runs.len(), 1);
    let (filename, run) = &runs[0];
    assert!(filename.ends_with(&format!("-{actor}.json")), "{filename}");
    assert_eq!(run["actor"], actor);
    assert_eq!(run["schema"], 1);
    assert_eq!(run["plan"], "stale");
    assert!(run["finished_at"].is_i64());
    let items = run["items"].as_array().unwrap();
    assert_eq!(items.len(), count);
    let rows = s.history();
    assert_eq!(rows.len(), count);
    for item in items {
        assert_eq!(item["outcome"], "cleaned");
        let row = rows.iter().find(|r| r["id"] == item["id"]).unwrap();
        assert_eq!(row["run"], *filename);
        assert_eq!(item["freed_bytes"], row["bytes"]);
        assert!(run["started_at"].as_i64().unwrap() <= row["at"].as_i64().unwrap());
    }
}

fn observed_cleanup(s: &Sandbox, dirty: Option<&Path>) -> std::path::PathBuf {
    let mods = s.root.join("poo/config/mods");
    fs::create_dir_all(&mods).unwrap();
    let script = s.root.join("bin/observe-clean");
    let observer = s.root.join("seen-before-delete");
    // This is an ordinary owner cleanup command. Look at the receipt while its item still
    // exists, then run the cleanup. It also lets the dirty-worktree case edit after planning.
    fs::write(
        &script,
        r#"#!/bin/sh
for snapshot in "$2"/runs/*.json; do
    if [ -f "$snapshot" ] && [ -d "$1" ]; then
        cp "$snapshot" "$3"
        break
    fi
done
if [ -n "$4" ]; then
    echo edited >> "$4"
fi
rm -r -- "$1"
"#,
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        mods.join("fixture.toml"),
        format!(
            r#"
[[rule]]
id = "fixture.observed"
name = "Observed cache"
bucket = "caches"
kind = "artifact"
names = ["observed-cache"]
cost = "none"
clean_command = ["observe-clean", "{{path}}", {:?}, {:?}, {:?}]
"#,
            s.state,
            observer,
            dirty.map(|p| p.to_str().unwrap()).unwrap_or_default()
        ),
    )
    .unwrap();
    let cache = s.dev.join("app/observed-cache");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("blob"), vec![b'x'; 65536]).unwrap();
    cache
}

#[test]
fn schedule_records_its_plan_before_first_delete_and_joins_history() {
    let s = Sandbox::new("scheduled");
    let first = observed_cleanup(&s, None);
    let second = s.build(&s.dev.join("x"));
    s.scan();
    let rec = s.json(&["schedule", "run", "nightly"]);
    assert_eq!(rec["cleaned"], 2, "{rec}");
    assert!(!first.exists() && !second.exists());
    let pending: serde_json::Value =
        serde_json::from_slice(&fs::read(s.root.join("seen-before-delete")).unwrap()).unwrap();
    assert!(pending.get("finished_at").is_none());
    let items = pending["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|i| i["outcome"] == "pending"), "{pending}");
    assert_scheduled_run(&s, "schedule:nightly", 2);
}

#[test]
fn nightly_aborts_before_deleting_when_snapshot_directory_is_blocked() {
    let s = Sandbox::new("unwritable");
    let build = s.build(&s.dev.join("app"));
    s.scan();
    // A file is unwritable as a directory even with elevated test-runner permissions.
    fs::write(s.state.join("runs"), "blocked").unwrap();
    let rec = s.json(&["schedule", "run", "nightly"]);
    assert_eq!(rec["status"], "error", "{rec}");
    assert!(build.exists());
    assert!(s.history().is_empty());
    let log = fs::read_to_string(s.state.join("scheduler.log")).unwrap();
    assert!(log.contains("snapshot unwritable"), "{log}");
}

#[test]
fn guard_cleans_even_when_snapshot_directory_is_blocked() {
    let s = Sandbox::new("guard");
    let build = s.build(&s.dev.join("app"));
    s.scan();
    fs::write(s.state.join("runs"), "blocked").unwrap();
    let rec = s.json(&["schedule", "run", "guard"]);
    assert_eq!(rec["status"], "ran", "{rec}");
    assert_eq!(rec["cleaned"], 1, "{rec}");
    assert!(!build.exists());
    assert!(
        rec["message"]
            .as_str()
            .unwrap()
            .contains("snapshot unwritable"),
        "{rec}"
    );
    let log = fs::read_to_string(s.state.join("scheduler.log")).unwrap();
    assert!(log.contains("snapshot unwritable"), "{log}");
}

#[test]
fn scheduled_worktree_dirtied_after_planning_is_refused_in_history_and_run() {
    let s = Sandbox::new("dirty");
    s.init_repo(true);
    let wt = s.worktree();
    observed_cleanup(&s, Some(&wt.join("base.txt")));
    s.scan();
    let item = s.item(&wt);
    let rec = s.json(&["schedule", "run", "nightly"]);
    assert_eq!(rec["cleaned"], 1, "{rec}");
    assert!(wt.exists());
    let rows = s.history();
    let row = rows.iter().find(|r| r["id"] == item["id"]).unwrap();
    assert_eq!(row["status"], "refused", "{row}");
    assert_eq!(row["bytes"], 0);
    assert!(
        row["reason"].as_str().unwrap().contains("uncommitted work"),
        "{row}"
    );
    assert_eq!(row["evidence"]["head"], s.git(&wt, &["rev-parse", "HEAD"]));
    assert_eq!(
        rec["freed_bytes"].as_u64().unwrap(),
        rows.iter()
            .map(|r| r["bytes"].as_u64().unwrap())
            .sum::<u64>()
    );
    let runs = s.snapshots();
    assert_eq!(row["run"], runs[0].0);
    let outcomes = runs[0].1["items"].as_array().unwrap();
    let refused = outcomes.iter().find(|r| r["id"] == item["id"]).unwrap();
    assert_eq!(refused["outcome"], "refused");
    assert_eq!(refused["reason"], row["reason"]);
    assert_eq!(refused["freed_bytes"], 0);
}

#[test]
fn items_excluded_from_plan_do_not_add_history_rows() {
    let s = Sandbox::new("not-planned");
    s.init_repo(true);
    let wt = s.worktree();
    fs::write(wt.join("base.txt"), "dirty from the start").unwrap();
    let build = s.build(&s.dev.join("app"));
    s.scan();
    let item = s.item(&wt);
    assert_eq!(item["tier"], "review");
    assert_eq!(s.json(&["schedule", "run", "nightly"])["cleaned"], 1);
    assert!(wt.exists());
    assert!(!build.exists());
    assert_eq!(s.history().len(), 1);
    assert_eq!(s.history()[0]["path"], json!(build));
}

#[test]
fn agent_done_records_a_hook_snapshot() {
    let s = Sandbox::new("hook");
    s.init_repo(false);
    fs::write(s.repo.join(".gitignore"), "node_modules/\n").unwrap();
    fs::write(s.repo.join("package.json"), "{}").unwrap();
    s.git(&s.repo, &["add", "--", ".gitignore", "package.json"]);
    s.git(&s.repo, &["commit", "-qm", "build fixture"]);
    let wt = s.worktree();
    let build = s.build(&wt);
    let out = s
        .cmd()
        .args([
            "hook",
            "agent-done",
            "--agent",
            "claude",
            "--cwd",
            wt.to_str().unwrap(),
            "--detached",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", audit_support::describe(&out));
    assert!(!build.exists());
    let runs = s.snapshots();
    assert_eq!(runs.len(), 1);
    let (name, run) = &runs[0];
    assert_eq!(run["actor"], "hook:claude");
    assert_eq!(run["items"][0]["outcome"], "cleaned");
    assert_eq!(s.history()[0]["run"], *name);
}

#[test]
fn next_manual_clean_prunes_run_snapshots_by_backup_retention() {
    let s = Sandbox::new("prune");
    let runs = s.state.join("runs");
    fs::create_dir(&runs).unwrap();
    for days in [1, 3] {
        let at = poo::util::now() - days * 86400;
        let path = runs.join(format!("{}-cli.json", poo::util::iso8601(at)));
        fs::write(
            &path,
            json!({
                "schema": 1, "actor": "cli", "plan": null, "started_at": at,
                "free_before": 100, "finished_at": at + 1, "free_after": 101, "items": []
            })
            .to_string(),
        )
        .unwrap();
        age(&path, days as u64);
    }
    let build = s.build(&s.dev.join("app"));
    s.scan();
    assert_eq!(s.clean(&s.item(&build), false)["cleaned"], 1);
    let runs = s.snapshots();
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert!(runs
        .iter()
        .all(|(_, r)| r["started_at"].as_i64().unwrap() > poo::util::now() - 2 * 86400));
    assert!(runs
        .iter()
        .any(|(name, r)| r["items"][0]["path"] == json!(build) && s.history()[0]["run"] == *name));
}
