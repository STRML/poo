#![cfg(unix)]

mod audit_support;

use audit_support::{age, describe, output_json, Sandbox};
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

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
if [ -n "${POO_TEST_HISTORY_ERROR:-}" ]; then
    if [ -d "$2/history.jsonl" ]; then
        rmdir "$2/history.jsonl"
    else
        mkdir "$2/history.jsonl"
        sleep 1
        rm -r -- "$1"
        exit $?
    fi
fi
if [ -n "${POO_TEST_AUDIT:-}" ]; then
    "$POO_TEST_AUDIT" audit --json > "$3.audit" 2> "$3.stderr"
    echo "$?" > "$3.exit"
fi
rm -r -- "$1" || exit
if [ -n "${POO_TEST_UNBLOCK_RUNS:-}" ]; then
    mv "$2/runs" "$2/runs-was-blocked"
fi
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
fn schedule_cleans_artifacts_in_unpushed_and_no_remote_worktrees() {
    for (name, remote) in [("scheduled-unpushed", true), ("scheduled-no-remote", false)] {
        let s = Sandbox::new(name);
        s.init_repo(remote);
        let wt = s.worktree();
        s.commit(&wt, "local-only.txt");
        let artifact = s.build(&wt);
        let run = s.json(&["schedule", "run", "nightly"]);
        assert_eq!(run["cleaned"], 1, "{name}: {run}");
        assert!(!artifact.exists(), "{name}: {}", artifact.display());
        assert!(wt.join("local-only.txt").exists());
        assert_scheduled_run(&s, "schedule:nightly", 1);
    }
}

#[test]
fn audit_reports_a_live_clean_as_running() {
    let s = Sandbox::new("running");
    let cache = observed_cleanup(&s, None);
    s.scan();
    let out = s
        .cmd()
        .args(["schedule", "run", "nightly", "--json"])
        .env("POO_TEST_AUDIT", env!("CARGO_BIN_EXE_poo"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", describe(&out));
    assert_eq!(output_json(&out)["cleaned"], 1);
    assert!(!cache.exists());
    let observed = s.root.join("seen-before-delete");
    let report: Value =
        serde_json::from_slice(&fs::read(observed.with_extension("audit")).unwrap()).unwrap();
    assert_eq!(report["exit_code"], 0, "{report}");
    assert_eq!(fs::read_to_string(observed.with_extension("exit")).unwrap().trim(), "0");
    assert_eq!(report["summary"]["counts"]["running"], 1);
    assert_eq!(report["runs"][0]["status"], "running");
    assert_eq!(report["runs"][0]["interrupted"], false);
}

#[test]
fn audit_counts_history_errors_while_a_run_is_active() {
    let s = Sandbox::new("running-history-error");
    let first = observed_cleanup(&s, None);
    let second = s.dev.join("observed-cache");
    fs::create_dir(&second).unwrap();
    fs::write(second.join("blob"), vec![b'x'; 65536]).unwrap();
    let out = s.cmd().args(["schedule", "run", "nightly", "--json"])
        .env("POO_TEST_HISTORY_ERROR", "1")
        .env("POO_TEST_AUDIT", env!("CARGO_BIN_EXE_poo"))
        .output().unwrap();
    assert!(out.status.success(), "{}", describe(&out));
    assert_eq!(output_json(&out)["cleaned"], 2);
    assert!(!first.exists() && !second.exists());
    let report: Value = serde_json::from_slice(&fs::read(s.root.join("seen-before-delete.audit")).unwrap()).unwrap();
    assert_eq!(report["runs"][0]["status"], "running");
    assert_eq!(report["summary"]["counts"], json!({"running": 1, "history-error": 1}));
    assert_eq!(report["exit_code"], 3);
}

#[test]
fn guard_retries_snapshot_after_cleanup_unblocks_directory() {
    let s = Sandbox::new("guard-recovers");
    let cache = observed_cleanup(&s, None);
    s.scan();
    fs::write(s.state.join("runs"), "blocked").unwrap();
    let out = s.cmd()
        .args(["schedule", "run", "guard", "--json"])
        .env("POO_TEST_UNBLOCK_RUNS", "1")
        .output().unwrap();
    assert!(out.status.success(), "{}", describe(&out));
    let record = output_json(&out);
    assert_eq!(record["status"], "ran", "{record}");
    assert_eq!(record["cleaned"], 1);
    assert!(!cache.exists());
    let runs = s.snapshots();
    let (name, run) = &runs[0];
    assert!(run["finished_at"].is_i64(), "{run}");
    assert_eq!(run["items"][0]["outcome"], "cleaned");
    assert_eq!(run["totals"]["cleaned"], 1);
    assert_eq!(s.history()[0]["run"], *name);
    assert!(record["message"].as_str().unwrap().contains("snapshot unwritable"));
}

#[test]
fn manual_clean_warns_and_proceeds_when_snapshot_is_blocked() {
    let s = Sandbox::new("manual-unwritable");
    let build = s.build(&s.dev.join("app"));
    s.scan();
    let item = s.item(&build);
    fs::write(s.state.join("runs"), "blocked").unwrap();
    let out = s
        .cmd()
        .args(["clean", item["id"].as_str().unwrap(), "--yes", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", describe(&out));
    let result = output_json(&out);
    assert_eq!(result["cleaned"], 1, "{result}");
    assert!(result["snapshot_warning"].as_str().unwrap().contains("snapshot unwritable"));
    assert!(!build.exists());
}

#[test]
fn conditional_non_emergency_schedule_fails_closed_when_snapshot_is_blocked() {
    let s = Sandbox::new("conditional-unwritable");
    let config = s.root.join("poo/config/config.toml");
    let mut cfg = fs::read_to_string(&config).unwrap();
    cfg.push_str("\n[[schedule]]\nid = \"conditional\"\nplan = \"stale\"\nevery = \"1d\"\nwhen_free_below = \"100%\"\nnotify = false\n");
    fs::write(config, cfg).unwrap();
    let build = s.build(&s.dev.join("app"));
    s.scan();
    fs::write(s.state.join("runs"), "blocked").unwrap();
    let record = s.json(&["schedule", "run", "conditional"]);
    assert_eq!(record["status"], "error", "{record}");
    assert!(record["message"].as_str().unwrap().contains("snapshot unwritable"));
    assert!(build.exists());
    assert!(s.history().is_empty());
}

#[test]
fn routine_emergency_plan_requires_a_receipt() {
    let s = Sandbox::new("routine-emergency");
    let config = s.root.join("poo/config/config.toml");
    let mut cfg = fs::read_to_string(&config).unwrap();
    cfg.push_str("\n[[schedule]]\nid = \"routine\"\nplan = \"emergency\"\nevery = \"1d\"\ntarget_free = \"100%\"\nnotify = false\n");
    fs::write(config, cfg).unwrap();
    let cache = observed_cleanup(&s, None);
    s.scan();
    fs::write(s.state.join("runs"), "blocked").unwrap();
    let record = s.json(&["schedule", "run", "routine"]);
    assert_eq!(record["status"], "error", "{record}");
    assert!(cache.exists());
    assert!(s.history().is_empty());
}

#[test]
fn unusable_lock_note_prevents_unattended_cleanup() {
    let s = Sandbox::new("lock-note");
    let cache = observed_cleanup(&s, None);
    s.scan();
    std::os::unix::fs::symlink("/dev/null", s.state.join("run.lock")).unwrap();
    let out = s.cmd()
        .args(["schedule", "run", "nightly", "--json"])
        .env("POO_TEST_AUDIT", env!("CARGO_BIN_EXE_poo"))
        .output().unwrap();
    assert!(out.status.success(), "{}", describe(&out));
    let record = output_json(&out);
    assert_eq!(record["status"], "error", "{record}");
    assert!(record["message"].as_str().unwrap().contains("lock note"), "{record}");
    assert!(cache.exists());
    assert!(!s.state.join("runs").exists());
}

#[test]
fn history_append_failure_warns_and_leaves_a_snapshot_note() {
    let s = Sandbox::new("blocked-history");
    let cache = s.build(&s.dev.join("app"));
    s.scan();
    let item = s.item(&cache);
    fs::create_dir(s.state.join("history.jsonl")).unwrap();
    let out = s.cmd()
        .args(["clean", item["id"].as_str().unwrap(), "--yes", "--json"])
        .output().unwrap();
    assert!(out.status.success(), "{}", describe(&out));
    assert_eq!(output_json(&out)["cleaned"], 1);
    assert!(!cache.exists());
    assert!(String::from_utf8_lossy(&out.stderr).contains("could not append clean history"), "{}", describe(&out));
    let runs = s.snapshots();
    assert_eq!(runs[0].1["items"][0]["outcome"], "cleaned");
    assert!(runs[0].1["items"][0]["note"].as_str().unwrap().contains("could not append clean history"));
    assert!(runs[0].1["finished_at"].is_i64());
    fs::remove_dir(s.state.join("history.jsonl")).unwrap();

    let audit = s.cmd().args(["audit", "--json"]).output().unwrap();
    assert_eq!(audit.status.code(), Some(3), "{}", describe(&audit));
    let report = output_json(&audit);
    assert_eq!(report["summary"]["counts"]["history-error"], 1);
    assert_eq!(report["runs"][0]["run"], runs[0].0);
    assert_eq!(report["runs"][0]["status"], "history-error");
}

#[test]
fn audit_counts_history_errors_in_unfinished_runs() {
    let s = Sandbox::new("unfinished-history-error");
    let cache = s.build(&s.dev.join("app"));
    s.scan();
    let item = s.item(&cache);
    let history = s.state.join("history.jsonl");
    fs::create_dir(&history).unwrap();
    assert_eq!(s.clean(&item, false)["cleaned"], 1);

    // Recreate the snapshot a periodic save leaves before the final update.
    let (name, mut snapshot) = s.snapshots().remove(0);
    assert!(snapshot["items"][0]["note"].as_str().unwrap().contains("could not append clean history"));
    for key in ["finished_at", "free_after", "totals"] {
        snapshot.as_object_mut().unwrap().remove(key).unwrap();
    }
    fs::write(s.state.join("runs").join(&name), snapshot.to_string()).unwrap();
    fs::remove_dir(&history).unwrap();

    let out = s.cmd().args(["audit", "--json"]).output().unwrap();
    let report = output_json(&out);
    assert_eq!(report["runs"][0]["status"], "unfinished");
    assert_eq!(report["summary"]["counts"]["unfinished"], 1);
    assert_eq!(report["summary"]["counts"]["history-error"], 1, "{report}");
    assert_eq!(report["summary"]["counts"], json!({"unfinished": 1, "history-error": 1}), "{report}");
    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
}

#[test]
fn clean_notes_when_backup_retention_cannot_read_the_index() {
    let s = Sandbox::new("clean-corrupt-index");
    let build = s.build(&s.dev.join("app"));
    s.scan();
    let backups = s.state.join("backups");
    fs::create_dir(&backups).unwrap();
    fs::write(backups.join("index.jsonl"), "bad line\n").unwrap();

    let result = s.clean(&s.item(&build), false);
    assert_eq!(result["cleaned"], 1);
    let (_, snapshot) = s.snapshots().remove(0);
    for run in [result, snapshot] {
        let notes = run["notes"].as_array().unwrap_or_else(|| panic!("missing run notes: {run}"));
        assert_eq!(notes.len(), 1, "{notes:?}");
        let note = notes[0].as_str().unwrap();
        assert!(note.contains("backup retention") && note.contains("index.jsonl line 1"), "{note}");
    }
}

#[test]
fn failed_stash_push_reports_its_error_and_the_index_write_error() {
    let s = Sandbox::new("stash-and-index-fail");
    s.init_repo(true);
    let wt = s.worktree();
    fs::write(wt.join("notes.txt"), "untracked work").unwrap();
    s.scan();
    let item = s.item(&wt);
    s.wrap_git(r#"#!/bin/sh
case " $* " in
  *" stash push "*)
    mkdir -p "$POO_HOME/state/backups/index.jsonl"
    echo 'test stash push failed' >&2
    exit 1
    ;;
esac
exec /usr/bin/git "$@"
"#);
    let out = s.cmd()
        .args(["clean", item["id"].as_str().unwrap(), "--yes", "--include-in-use", "--json"])
        .output().unwrap();
    assert_eq!(out.status.code(), Some(6), "{}", describe(&out));
    assert!(wt.join("notes.txt").exists());
    let (_, snapshot) = s.snapshots().remove(0);
    let reason = snapshot["items"][0]["reason"].as_str().unwrap();
    assert!(reason.contains("test stash push failed"), "{reason}");
    assert!(reason.contains("could not record worktree stash"), "{reason}");
}

#[test]
fn stash_recovery_survives_failed_history_and_backup_writes() {
    let s = Sandbox::new("stash-receipt-writes-fail");
    s.init_repo(true);
    let wt = s.worktree();
    fs::write(wt.join("notes.txt"), "untracked work").unwrap();
    s.scan();
    let item = s.item(&wt);
    s.wrap_git(r#"#!/bin/sh
case " $* " in
  *" stash push "*)
    set -e
    /usr/bin/git "$@"
    index="$POO_HOME/state/backups/index.jsonl"
    if [ -f "$index" ]; then mv "$index" "$index.before-test"; fi
    mkdir -p "$POO_HOME/state/history.jsonl" "$index"
    exit 0
    ;;
esac
exec /usr/bin/git "$@"
"#);
    let out = s.cmd()
        .args(["clean", item["id"].as_str().unwrap(), "--yes", "--include-in-use", "--json"])
        .output().unwrap();
    assert_eq!(out.status.code(), Some(6), "{}", describe(&out));
    assert!(wt.exists() && !wt.join("notes.txt").exists());
    let oid = s.git(&s.repo, &["rev-parse", "refs/stash"]);
    assert_eq!(s.git(&s.repo, &["show", &format!("{oid}^3:notes.txt")]), "untracked work");
    let (_, snapshot) = s.snapshots().remove(0);
    let item = &snapshot["items"][0];
    assert_eq!(item["outcome"], "failed");
    assert!(item["reason"].as_str().unwrap().contains("could not record worktree stash"), "{item}");
    assert!(item["note"].as_str().unwrap().contains("could not append clean history"));
    assert_eq!(item["recovery"]["stash"], oid, "{item}");
    assert!(item["recovery"]["note"].as_str().unwrap().contains(&oid), "{item}");
}

#[test]
fn stash_message_and_rescue_name_are_saved_before_git_stash() {
    for (name, untracked) in [("before-push", true), ("before-store", false)] {
        let s = Sandbox::new(name);
        s.init_repo(true);
        let wt = s.worktree();
        s.git(&wt, &["switch", "--detach"]);
        s.commit(&wt, "detached.txt");
        fs::write(wt.join(if untracked { "notes.txt" } else { "base.txt" }), "local work").unwrap();
        s.scan();
        let item = s.item(&wt);
        s.wrap_git(r#"#!/bin/sh
case " $* " in
  *" stash push "*|*" stash store "*)
    set -e
    cp "$POO_HOME"/state/runs/*.json "$POO_HOME/before-stash.json"
    (while [ "$1" != -m ]; do shift; done
     printf '%s' "$2" > "$POO_HOME/stash-message")
    ;;
esac
exec /usr/bin/git "$@"
"#);
        let clean = s.json(&["clean", item["id"].as_str().unwrap(), "--yes", "--dangerously-include-protected"]);
        assert_eq!(clean["cleaned"], 1, "{clean}");
        let snapshot: Value = serde_json::from_slice(&fs::read(s.root.join("poo/before-stash.json")).unwrap()).unwrap();
        let message = fs::read_to_string(s.root.join("poo/stash-message")).unwrap();
        let pending = &snapshot["items"][0];
        assert_eq!(pending["outcome"], "pending");
        assert_eq!(pending["recovery"]["stash_message"], message, "{name}: {pending}");
        let row = s.history().remove(0);
        assert_eq!(pending["recovery"]["rescue_branch"], row["evidence"]["rescue_branch"], "{pending}");
        let audit = s.cmd().args(["audit", "--text", "--all"]).output().unwrap();
        assert!(audit.status.success(), "{}", describe(&audit));
        let text = String::from_utf8(audit.stdout).unwrap();
        assert!(text.contains(&message), "{text}");
        assert!(text.contains(row["evidence"]["stash"].as_str().unwrap()), "{text}");
        assert!(text.contains(row["evidence"]["rescue_branch"].as_str().unwrap()), "{text}");
    }
}

#[test]
fn failed_pre_stash_snapshot_save_refuses_to_stash() {
    let s = Sandbox::new("pre-stash-save-fails");
    s.init_repo(true);
    let wt = s.worktree();
    let notes = wt.join("notes.txt");
    fs::write(&notes, "untracked work").unwrap();
    s.scan();
    let item = s.item(&wt);
    s.wrap_git(r#"#!/bin/sh
for snapshot in "$POO_HOME"/state/runs/*.json; do
  if [ -f "$snapshot" ]; then mkdir -p "$snapshot.tmp"; fi
done
exec /usr/bin/git "$@"
"#);
    let clean = s.clean(&item, true);
    assert_eq!(clean["skipped"], 1, "{clean}");
    assert!(clean["results"][0]["reason"].as_str().unwrap().contains("snapshot unwritable"), "{clean}");
    assert_eq!(fs::read_to_string(&notes).unwrap(), "untracked work");
    assert!(s.git(&s.repo, &["stash", "list"]).is_empty());
    assert_eq!(s.history()[0]["status"], "refused");
}

#[test]
fn clean_records_two_thousand_items_without_per_item_snapshot_rewrites() {
    let s = Sandbox::new("large-run");
    let observed = observed_cleanup(&s, None);
    let build = s.build(&s.dev.join("app"));
    s.scan();
    let first = s.item(&observed);
    let template = s.item(&build);
    let mut items = vec![first];
    for n in 1..2000 {
        let mut item = template.clone();
        item["id"] = json!(format!("bulk-{n}"));
        item["path"] = json!(s.dev.join(format!("p{n}/node_modules")));
        items.push(item);
    }
    let report_path = s.state.join("report.json");
    let mut report: Value = serde_json::from_slice(&fs::read(&report_path).unwrap()).unwrap();
    report["items"] = json!(items);
    fs::write(report_path, report.to_string()).unwrap();

    let ids = items.iter().map(|item| item["id"].as_str().unwrap());
    let start = Instant::now();
    let out = s.cmd().args(["clean", "--yes", "--json"]).args(ids).output().unwrap();
    let elapsed = start.elapsed();
    assert!(out.status.success(), "{}", describe(&out));
    assert_eq!(output_json(&out)["results"].as_array().unwrap().len(), 2000);
    let pending: Value =
        serde_json::from_slice(&fs::read(s.root.join("seen-before-delete")).unwrap()).unwrap();
    let initial = pending["items"].as_array().unwrap();
    assert_eq!(initial.len(), 2000);
    assert!(initial.iter().all(|item| item["outcome"] == "pending"));
    let runs = s.snapshots();
    let run = &runs[0].1;
    assert!(run["finished_at"].is_i64());
    let items = run["items"].as_array().unwrap();
    assert_eq!(items.len(), 2000);
    assert!(items.iter().all(|item| item["outcome"] != "pending"));
    assert!(elapsed < Duration::from_secs(4), "clean took {elapsed:?}");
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

#[test]
fn snapshot_retention_keeps_recovery_without_matching_backup_index_record() {
    for matching in [false, true] {
        let s = Sandbox::new(if matching { "retention-indexed" } else { "retention-unindexed" });
        s.init_repo(true);
        let wt = s.worktree();
        fs::write(wt.join("notes.txt"), "untracked work").unwrap();
        s.scan();
        assert_eq!(s.clean(&s.item(&wt), true)["cleaned"], 1);
        let (name, snapshot) = s.snapshots().remove(0);
        let saved = &snapshot["items"][0]["recovery"];
        assert_eq!(saved["stash_verified"], true);
        let path = s.state.join("runs").join(name);
        age(&path, 3);
        if !matching {
            let index = s.state.join("backups/index.jsonl");
            let mut backup: Value = serde_json::from_slice(&fs::read(&index).unwrap()).unwrap();
            backup["oid"] = json!("1111111111111111111111111111111111111111");
            fs::write(index, format!("{backup}\n")).unwrap();
        }
        let build = s.build(&s.dev.join("app"));
        s.scan();
        assert_eq!(s.clean(&s.item(&build), false)["cleaned"], 1);
        assert_eq!(path.exists(), !matching, "recovery: {saved}");
    }
}
