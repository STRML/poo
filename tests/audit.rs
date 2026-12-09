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
    assert_eq!(audit(&s, 0, &[])["items"][0]["verdict"], "ok");
}

#[test]
fn audit_accepts_squashed_head_after_branch_deletion() {
    let s = checked_worktree("audit-squashed", false, true);
    let item = &audit(&s, 0, &[])["items"][0];
    assert_eq!(item["verdict"], "ok");
    assert_eq!(item["evidence"]["landed"], "tree");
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
