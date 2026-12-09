#![cfg(unix)]

mod audit_support;

use audit_support::{describe, output_json, Sandbox};
use serde_json::{json, Value};
use std::fs;

#[test]
fn landed_worktree_history_captures_head_at_clean_time() {
    let s = Sandbox::new("landed-evidence");
    s.init_repo(true);
    let wt = s.worktree();
    s.scan();
    let scanned = s.item(&wt);
    let head = s.commit(&wt, "landed-late.txt");
    s.git(&s.repo, &["merge", "--ff-only", "feature"]);
    s.remote_ref("main", &head);
    let branch = s.git(&wt, &["symbolic-ref", "--short", "HEAD"]);
    assert_eq!(s.clean(&scanned, false)["cleaned"], 1);
    assert!(!wt.exists());
    let rows = s.history();
    let evidence = &rows[0]["evidence"];
    assert_eq!(evidence["branch"], branch);
    assert_eq!(evidence["head"], head);
    assert_eq!(evidence["landed"], "ancestor");
    assert_eq!(evidence["pushed"], true);
    assert_eq!(evidence["ahead"], 0);
    assert_eq!(evidence["repo"], json!(s.repo));
}

#[test]
fn build_history_adds_evidence_with_only_applicable_keys() {
    let s = Sandbox::new("build-evidence");
    let build = s.build(&s.dev.join("app"));
    s.scan();
    let item = s.item(&build);
    let clean = s.clean(&item, false);
    assert_eq!(clean["cleaned"], 1, "{clean}");
    let rows = s.history();
    let row = &rows[0];
    assert!(row["at"].is_i64());
    assert_eq!(row["bytes"], clean["freed_bytes"]);
    let evidence = &row["evidence"];
    assert_eq!(evidence["tier_reasons"], item["reasons"]);
    assert_eq!(evidence["cost"], "redownload");
    assert!(evidence.get("last_used").is_some());
    for key in [
        "repo",
        "branch",
        "head",
        "landed",
        "pr",
        "ahead",
        "pushed",
        "rescue_branch",
        "stash",
    ] {
        assert!(evidence.get(key).is_none(), "{evidence}");
    }
}

fn audit(s: &Sandbox, code: i32, extra: &[&str]) -> Value {
    let out = s
        .cmd()
        .arg("audit")
        .args(extra)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(code), "{}", describe(&out));
    output_json(&out)
}

fn checked_worktree(name: &str, pushed: bool, squashed: bool) -> Sandbox {
    let s = Sandbox::new(name);
    s.init_repo(true);
    let wt = s.worktree();
    // Two commits keep the squash from reproducing either original commit.
    s.commit(&wt, "prelude.txt");
    let head = s.commit(&wt, "feature.txt");
    if pushed {
        s.remote_ref("feature", &head);
    }
    if squashed {
        s.squash(&head);
    }
    s.scan();
    let clean = s.clean(&s.item(&wt), true);
    assert_eq!(clean["cleaned"], 1, "{clean}");
    s.git(&s.repo, &["branch", "-D", "feature"]);
    assert_eq!(
        s.git(&s.repo, &["for-each-ref", "--contains", &head])
            .is_empty(),
        !pushed
    );
    s
}

#[test]
fn audit_flags_lost_head_after_branch_deletion() {
    let s = checked_worktree("lost", false, false);
    assert_eq!(audit(&s, 3, &[])["items"][0]["verdict"], "LOST");
}

#[test]
fn audit_accepts_head_still_on_a_remote_ref() {
    let s = checked_worktree("audit-pushed", true, false);
    assert_eq!(audit(&s, 0, &["--all"])["items"][0]["verdict"], "ok");
}

#[test]
fn audit_accepts_squashed_head_after_branch_deletion() {
    let s = checked_worktree("audit-squashed", false, true);
    let item = &audit(&s, 0, &["--all"])["items"][0];
    assert_eq!(item["verdict"], "ok");
    assert_eq!(item["evidence"]["landed"], "tree");
}

#[test]
fn audit_flags_local_commits_after_a_squash_merged_pr() {
    let s = Sandbox::new("lost-after-pr");
    s.init_repo(true);
    let wt = s.worktree();
    s.commit(&wt, "prelude.txt");
    let merged_head = s.commit(&wt, "merged.txt");
    s.squash(&merged_head);
    s.commit(&wt, "later-one.txt");
    let head = s.commit(&wt, "later-two.txt");
    fs::write(
        s.state.join("prs.json"),
        json!({
            format!("{}\tfeature", s.repo.display()): {"checked_at": 0, "merged": [42, merged_head]}
        })
        .to_string(),
    )
    .unwrap();
    s.scan();
    assert_eq!(s.clean(&s.item(&wt), true)["cleaned"], 1);
    let rows = s.history();
    assert_eq!(rows[0]["evidence"]["landed"], "pr");
    assert_eq!(rows[0]["evidence"]["ahead"], 2);
    s.git(&s.repo, &["branch", "-D", "feature"]);
    assert!(s.git(&s.repo, &["for-each-ref", "--contains", &head]).is_empty());
    let report = audit(&s, 3, &[]);
    assert_eq!(report["items"][0]["verdict"], "LOST");
}

#[test]
fn audit_flags_dropped_stash_even_when_the_head_is_landed() {
    let s = Sandbox::new("dropped-stash");
    s.init_repo(true);
    let wt = s.worktree();
    fs::write(wt.join("base.txt"), "uncommitted work").unwrap();
    s.scan();
    assert_eq!(s.clean(&s.item(&wt), true)["cleaned"], 1);
    assert!(s.history()[0]["evidence"]["stash"].is_string());
    fs::write(s.repo.join("base.txt"), "more uncommitted work").unwrap();
    s.git(&s.repo, &["stash", "push", "-m", "newer stash"]);
    assert_eq!(audit(&s, 0, &[])["summary"]["counts"]["ok"], 1);
    s.git(&s.repo, &["stash", "drop", "stash@{1}"]);
    let report = audit(&s, 3, &[]);
    assert_eq!(report["summary"]["counts"]["backup-missing"], 1);
    assert_eq!(report["items"][0]["verdict"], "backup-missing");
    audit_with_backup_noted_only(&s, "stash");
}

#[test]
fn audit_flags_deleted_rescue_branch_even_when_head_is_reachable() {
    let s = Sandbox::new("deleted-rescue");
    s.init_repo(true);
    let wt = s.worktree();
    s.git(&wt, &["switch", "--detach"]);
    let head = s.commit(&wt, "detached.txt");
    s.scan();
    let item = s.item(&wt);
    let clean = s.json(&["clean", item["id"].as_str().unwrap(), "--yes", "--dangerously-include-protected"]);
    assert_eq!(clean["cleaned"], 1, "{clean}");
    let rows = s.history();
    let rescue = rows[0]["evidence"]["rescue_branch"].as_str().unwrap();
    s.remote_ref("saved-elsewhere", &head);
    assert_eq!(audit(&s, 0, &[])["summary"]["counts"]["ok"], 1);
    s.git(&s.repo, &["branch", "-D", rescue]);
    assert_eq!(audit(&s, 3, &[])["items"][0]["verdict"], "backup-missing");
    audit_with_backup_noted_only(&s, "rescue_branch");
}

fn audit_with_backup_noted_only(s: &Sandbox, field: &str) {
    let mut row = s.history().remove(0);
    row["evidence"].as_object_mut().unwrap().remove(field).unwrap();
    fs::write(s.state.join("history.jsonl"), format!("{row}\n")).unwrap();
    assert_eq!(audit(s, 3, &[])["items"][0]["verdict"], "backup-missing");
}

#[test]
fn audit_accepts_work_landed_on_local_main_before_push() {
    let s = Sandbox::new("landed-local-main");
    s.init_repo(true);
    let wt = s.worktree();
    let head = s.commit(&wt, "local.txt");
    s.git(&s.repo, &["merge", "--ff-only", "feature"]);
    s.scan();
    assert_eq!(s.clean(&s.item(&wt), false)["cleaned"], 1);
    s.git(&s.repo, &["branch", "-d", "feature"]);
    let row = &audit(&s, 0, &["--all"])["items"][0];
    assert_eq!(row["evidence"]["head"], head);
    assert_eq!(row["evidence"]["pushed"], false);
    assert_eq!(row["verdict"], "ok");
}

#[test]
fn audit_summary_omits_ok_rows_in_json_and_text_unless_all() {
    let s = Sandbox::new("audit-summary");
    let build = s.build(&s.dev.join("successful-clean"));
    s.scan();
    assert_eq!(s.clean(&s.item(&build), false)["cleaned"], 1);
    let legacy = json!({"at": poo::util::now(), "path": s.dev.join("old-clean"), "bytes": 10});
    let history = s.state.join("history.jsonl");
    fs::write(&history, format!("{}{legacy}\n", fs::read_to_string(&history).unwrap())).unwrap();

    let summary = audit(&s, 0, &[]);
    assert_eq!(summary["items"].as_array().unwrap().len(), 1);
    let full = audit(&s, 0, &["--all"]);
    assert_eq!(summary["summary"], full["summary"]);
    assert_eq!(summary["summary"]["counts"]["ok"], 1);
    assert_eq!(summary["items"][0]["verdict"], "unverifiable");
    assert_eq!(summary["runs"], json!([]));
    assert_eq!(full["items"].as_array().unwrap().len(), 2);
    assert_eq!(full["runs"].as_array().unwrap().len(), 1);
    for (extra, shows_ok) in [(&[][..], false), (&["--all"][..], true)] {
        let out = s.cmd().args(["audit", "--text"]).args(extra).output().unwrap();
        assert!(out.status.success(), "{}", describe(&out));
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.contains("old-clean"), "{text}");
        assert_eq!(text.contains("successful-clean"), shows_ok, "{text}");
        assert_eq!(text.contains("-cli.json"), shows_ok, "{text}");
    }
}

#[test]
fn audit_reports_deleted_repository() {
    let s = checked_worktree("missing-repo", true, false);
    fs::remove_dir_all(&s.repo).unwrap();
    assert_eq!(audit(&s, 0, &[])["items"][0]["verdict"], "repo-missing");
}

#[test]
fn audit_reports_rebuilt_bytes_and_elapsed_hours() {
    let s = Sandbox::new("rebuilt");
    let app = s.dev.join("app");
    let build = s.build(&app);
    s.scan();
    let clean = s.clean(&s.item(&build), false);
    assert_eq!(clean["cleaned"], 1, "{clean}");
    let mut row = s.history().remove(0);
    row["at"] = json!(poo::util::now() - 7200);
    fs::write(s.state.join("history.jsonl"), format!("{row}\n")).unwrap();
    s.build(&app);
    // The fixture ages normal builds for scanning. This build came back just now.
    fs::write(build.join("blob"), vec![b'x'; 65536]).unwrap();
    let report = audit(&s, 0, &["--since", "1d"]);
    assert_eq!(report["items"][0]["verdict"], "rebuilt");
    assert_eq!(report["items"][0]["rebuilt_after_hours"].as_u64(), Some(2));
    assert!(report["summary"]["rebuilt_bytes"].as_u64().unwrap() >= 32768);
}

#[test]
fn audit_counts_legacy_history_as_unverifiable() {
    let s = Sandbox::new("legacy");
    let row = |at| json!({"at": at, "actor": "cli", "mode": "standard", "id": "old", "path": s.dev.join("old"), "name": "old", "rule": "node.modules", "bucket": "deps", "tier": "cold", "bytes": 4096});
    let now = poo::util::now();
    fs::write(
        s.state.join("history.jsonl"),
        format!("{}\n{}\n", row(now - 8 * 86400), row(now)),
    )
    .unwrap();
    let report = audit(&s, 0, &[]);
    assert_eq!(report["summary"]["counts"]["unverifiable"], 1);
    assert_eq!(report["summary"]["freed_bytes"], 4096);
    assert_eq!(
        audit(&s, 0, &["--since", "2020-01-01"])["summary"]["counts"]["unverifiable"],
        2
    );
}

#[test]
fn audit_exits_three_for_snapshot_with_pending_items() {
    let s = Sandbox::new("interrupted");
    let runs = s.state.join("runs");
    fs::create_dir(&runs).unwrap();
    let file = format!(
        "{}-schedule:nightly.json",
        poo::util::iso8601(poo::util::now())
    );
    fs::write(runs.join(&file), json!({
        "schema": 1, "actor": "schedule:nightly", "plan": "stale", "started_at": poo::util::now(),
        "free_before": 1000,
        "items": [
            {"id": "a", "path": s.dev.join("first"), "rule": "node.modules", "tier": "cold", "bytes": 10, "outcome": "cleaned", "freed_bytes": 10},
            {"id": "b", "path": s.dev.join("second"), "rule": "node.modules", "tier": "cold", "bytes": 10, "outcome": "pending"}
        ]
    }).to_string()).unwrap();
    let report = audit(&s, 3, &[]);
    assert_eq!(report["summary"]["counts"]["interrupted"], 1);
    assert_eq!(report["runs"][0]["run"], file);
    let out = s.cmd().args(["audit", "--text"]).output().unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("interrupted"), "{text}");
    assert!(text.lines().all(|l| l.chars().count() <= 80), "{text}");
}
