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

fn check<'a>(item: &'a Value, name: &str) -> &'a Value {
    item["checks"]
        .as_array()
        .and_then(|checks| checks.iter().find(|check| check["check"] == name))
        .unwrap_or_else(|| panic!("missing {name} check in {item}"))
}

fn audit_text(s: &Sandbox, code: i32) -> String {
    let out = s.cmd().args(["audit", "--text"]).output().unwrap();
    assert_eq!(out.status.code(), Some(code), "{}", describe(&out));
    String::from_utf8(out.stdout).unwrap()
}

fn failed_clean(s: &Sandbox, item: &Value) -> Value {
    let out = s.cmd()
        .args(["clean", item["id"].as_str().unwrap(), "--yes", "--include-in-use", "--json"])
        .output().unwrap();
    assert_eq!(out.status.code(), Some(6), "{}", describe(&out));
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
fn audit_preserves_count_after_a_squash_merged_pr_without_calling_it_lost() {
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
    let report = audit(&s, 0, &[]);
    assert_eq!(report["items"][0]["verdict"], "unverifiable");
}

#[test]
fn audit_marks_unresolved_default_unverifiable() {
    audit_uncertain_landing("unresolved-default", "unknown");
}

#[test]
fn audit_marks_gone_upstream_unverifiable() {
    audit_uncertain_landing("gone-upstream", "gone");
}

fn audit_uncertain_landing(fixture: &str, landed: &str) {
    let s = Sandbox::new(fixture);
    s.init_repo(true);
    let wt = s.worktree();
    let head = s.commit(&wt, "feature.txt");
    if landed == "gone" {
        s.remote_ref("feature", &head);
        s.git(&wt, &["branch", "--set-upstream-to=origin/feature"]);
        s.git(&s.repo, &["update-ref", "-d", "refs/remotes/origin/feature"]);
    } else {
        s.git(&s.repo, &["branch", "-m", "main", "other"]);
        s.git(&s.repo, &["symbolic-ref", "--delete", "refs/remotes/origin/HEAD"]);
        s.git(&s.repo, &["update-ref", "-d", "refs/remotes/origin/main"]);
    }
    s.scan();
    assert_eq!(s.clean(&s.item(&wt), true)["cleaned"], 1);
    s.git(&s.repo, &["branch", "-D", "feature"]);
    let report = audit(&s, 0, &[]);
    assert_eq!(report["items"][0]["evidence"]["landed"], landed);
    assert_eq!(report["items"][0]["verdict"], "unverifiable");
}

#[test]
fn missing_merged_pr_head_leaves_pr_relative_count_unknown() {
    let s = Sandbox::new("missing-pr-head");
    s.init_repo(true);
    let wt = s.worktree();
    let head = s.commit(&wt, "feature.txt");
    let missing = "f".repeat(head.len());
    fs::write(
        s.state.join("prs.json"),
        json!({
            format!("{}\tfeature", s.repo.display()): {"checked_at": 0, "merged": [42, missing]}
        }).to_string(),
    ).unwrap();
    s.scan();
    assert_eq!(s.clean(&s.item(&wt), true)["cleaned"], 1);
    s.git(&s.repo, &["branch", "-D", "feature"]);
    let rows = s.history();
    assert_eq!(rows[0]["evidence"]["landed"], "pr");
    assert!(rows[0]["evidence"].get("ahead").is_none(), "{}", rows[0]);
    assert_eq!(audit(&s, 0, &[])["items"][0]["verdict"], "unverifiable");
}

#[test]
fn audit_requires_a_pr_base_for_legacy_zero_ahead_evidence() {
    let s = checked_worktree("legacy-pr-base", false, false);
    let mut row = s.history().remove(0);
    row["evidence"]["landed"] = json!("pr");
    row["evidence"]["ahead"] = json!(0);
    fs::write(s.state.join("history.jsonl"), format!("{row}\n")).unwrap();
    assert_eq!(audit(&s, 0, &["--all"])["items"][0]["verdict"], "unverifiable");
}

#[test]
fn audit_marks_legacy_stash_evidence_without_oid_unverifiable() {
    let s = Sandbox::new("legacy-stash-label");
    s.init_repo(true);
    let wt = s.worktree();
    fs::write(wt.join("base.txt"), "uncommitted work").unwrap();
    s.scan();
    assert_eq!(s.clean(&s.item(&wt), true)["cleaned"], 1);
    let mut row = s.history().remove(0);
    let label = s.git(&s.repo, &["stash", "list", "--format=%gs", "-1"]);
    row["evidence"].as_object_mut().unwrap().remove("stash").unwrap();
    row["notes"] = json!([format!("stashed uncommitted work as \"{label}\" in fixture (backup old)")]);
    fs::write(s.state.join("history.jsonl"), format!("{row}\n")).unwrap();
    assert_eq!(audit(&s, 0, &[])["items"][0]["verdict"], "unverifiable");
}

#[test]
fn audit_does_not_trust_stash_oids_from_rows_without_verified_identity() {
    let s = Sandbox::new("legacy-stash-oid");
    s.init_repo(true);
    let wt = s.worktree();
    fs::write(wt.join("base.txt"), "uncommitted work").unwrap();
    s.scan();
    assert_eq!(s.clean(&s.item(&wt), true)["cleaned"], 1);
    let mut row = s.history().remove(0);
    assert!(row["evidence"]["stash"].is_string(), "{row}");
    row["evidence"].as_object_mut().unwrap().remove("stash_verified");
    fs::write(s.state.join("history.jsonl"), format!("{row}\n")).unwrap();
    let report = audit(&s, 0, &["--all"]);
    let item = &report["items"][0];
    assert_eq!(item["verdict"], "unverifiable");
    assert_eq!(check(item, "head")["verdict"], "ok");
    let stash = check(item, "stash");
    assert_eq!(stash["verdict"], "unverifiable");
    assert!(stash["note"].is_string(), "{stash}");
}

#[test]
fn unverifiable_backup_still_reports_a_lost_head() {
    let s = checked_worktree("lost-with-legacy-stash", false, false);
    let mut row = s.history().remove(0);
    row["evidence"]["stash_message"] = json!("poo: legacy label");
    fs::write(s.state.join("history.jsonl"), format!("{row}\n")).unwrap();
    assert_eq!(audit(&s, 3, &[])["items"][0]["verdict"], "LOST");
}

#[test]
fn lost_head_and_dropped_stash_are_both_reported() {
    let s = Sandbox::new("lost-and-stash");
    s.init_repo(true);
    let wt = s.worktree();
    s.commit(&wt, "prelude.txt");
    let head = s.commit(&wt, "feature.txt");
    fs::write(wt.join("base.txt"), "uncommitted work").unwrap();
    s.scan();
    assert_eq!(s.clean(&s.item(&wt), true)["cleaned"], 1);
    assert!(s.history()[0]["evidence"]["stash"].is_string());
    s.git(&s.repo, &["branch", "-D", "feature"]);
    s.git(&s.repo, &["stash", "drop"]);
    assert!(s.git(&s.repo, &["for-each-ref", "--contains", &head]).is_empty());
    let report = audit(&s, 3, &[]);
    let item = &report["items"][0];
    assert_eq!(item["verdict"], "LOST", "{report}");
    assert_eq!(check(item, "head")["verdict"], "LOST");
    assert_eq!(check(item, "stash")["verdict"], "backup-missing");
    assert_eq!(report["summary"]["counts"]["LOST"], 1, "{report}");
    assert_eq!(report["summary"]["counts"]["backup-missing"], 1, "{report}");
    let text = audit_text(&s, 3);
    assert!(text.contains("  head: LOST"), "{text}");
    assert!(text.contains("  stash: backup-missing"), "{text}");
}

#[test]
fn audit_includes_successful_head_and_stash_checks_under_all() {
    let s = Sandbox::new("intact-stash");
    s.init_repo(true);
    let wt = s.worktree();
    fs::write(wt.join("base.txt"), "uncommitted work").unwrap();
    s.scan();
    assert_eq!(s.clean(&s.item(&wt), true)["cleaned"], 1);
    assert_eq!(audit(&s, 0, &[])["items"], json!([]));
    let report = audit(&s, 0, &["--all"]);
    let item = &report["items"][0];
    assert_eq!(item["verdict"], "ok");
    assert_eq!(check(item, "head")["verdict"], "ok");
    assert_eq!(check(item, "stash")["verdict"], "ok");
}

#[test]
fn audit_keeps_the_landing_and_stash_explanations_separate() {
    let s = checked_worktree("squashed-legacy-stash", false, true);
    let mut row = s.history().remove(0);
    row["evidence"]["stash_message"] = json!("poo: legacy label");
    fs::write(s.state.join("history.jsonl"), format!("{row}\n")).unwrap();
    let item = &audit(&s, 0, &[])["items"][0];
    assert_eq!(item["verdict"], "unverifiable", "{item}");
    assert_eq!(check(item, "head")["note"], "landed, branch since deleted or moved");
    assert_eq!(check(item, "head")["verdict"], "ok");
    assert_eq!(check(item, "stash")["note"], "no verified stash OID recorded");
    let text = audit_text(&s, 0);
    assert!(text.contains("  stash: unverifiable  no verified stash OID recorded"), "{text}");
}

#[test]
fn audit_fails_loudly_on_malformed_history_and_keeps_valid_rows() {
    let s = Sandbox::new("malformed-history");
    let history = s.state.join("history.jsonl");
    let now = poo::util::now();
    let old = json!({"at": now - 8 * 86400});
    let recent = json!({"at": now, "path": s.dev.join("build")});
    fs::write(history, format!("{old}\n{recent}\n{{\"path\":")).unwrap();
    let report = audit(&s, 3, &[]);
    assert_eq!(report["summary"]["counts"]["malformed"], 1);
    assert_eq!(report["malformed_history_lines"], json!([3]));
    assert_eq!(report["items"].as_array().unwrap().len(), 1);
    let text = s.cmd().args(["audit", "--text"]).output().unwrap();
    assert_eq!(text.status.code(), Some(3), "{}", describe(&text));
    assert!(String::from_utf8_lossy(&text.stdout).contains("history.jsonl line 3"));
}

#[test]
fn stash_evidence_identifies_this_clean_when_another_stash_is_pushed() {
    let s = Sandbox::new("concurrent-stash");
    s.init_repo(true);
    let wt = s.worktree();
    fs::write(wt.join("base.txt"), "worktree changes").unwrap();
    fs::write(s.repo.join("base.txt"), "unrelated changes").unwrap();
    s.scan();
    let item = s.item(&wt);
    s.wrap_git(r#"#!/bin/sh
case " $* " in
  *" stash store "*)
    /usr/bin/git "$@" || exit
    /usr/bin/git -C "$POO_TEST_REPO" rev-parse refs/stash > "$TMPDIR/own-stash" || exit
    /usr/bin/git -C "$POO_TEST_REPO" -c user.name=test -c user.email=test@example.invalid \
      stash push -m "concurrent stash"
    exit $?
    ;;
esac
exec /usr/bin/git "$@"
"#);
    let out = s.cmd().env("POO_TEST_REPO", &s.repo)
        .env("GIT_COMMITTER_NAME", "test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .args(["clean", item["id"].as_str().unwrap(), "--yes", "--include-in-use", "--json"])
        .output().unwrap();
    assert!(out.status.success(), "{}", describe(&out));
    assert_eq!(output_json(&out)["cleaned"], 1, "{}", describe(&out));
    let own_stash = fs::read_to_string(s.root.join("tmp/own-stash")).unwrap();
    assert_ne!(s.git(&s.repo, &["rev-parse", "refs/stash"]), own_stash.trim());
    assert_eq!(s.history()[0]["evidence"]["stash"], own_stash.trim());
    s.git(&s.repo, &["stash", "drop", "stash@{1}"]);
    assert_eq!(audit(&s, 3, &[])["items"][0]["verdict"], "backup-missing");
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
}

#[test]
fn audit_requires_the_recorded_oid_when_another_stash_reuses_its_message() {
    let s = Sandbox::new("replacement-stash");
    s.init_repo(true);
    let wt = s.worktree();
    fs::write(wt.join("base.txt"), "original changes").unwrap();
    s.scan();
    assert_eq!(s.clean(&s.item(&wt), true)["cleaned"], 1);
    let original = s.git(&s.repo, &["rev-parse", "refs/stash"]);
    let message = s.git(&s.repo, &["stash", "list", "--format=%gs", "-1"]);
    fs::write(s.repo.join("base.txt"), "replacement changes").unwrap();
    let replacement = s.git(&s.repo, &["stash", "create"]);
    s.git(&s.repo, &["stash", "store", "-m", &message, &replacement]);
    assert_ne!(s.git(&s.repo, &["rev-parse", "refs/stash"]), original);
    let list = s.json(&["backups", "list"]);
    let backup = &list["backups"][0];
    assert_eq!(backup["oid"], original);
    let id = backup["id"].as_str().unwrap();
    let restore = s.json(&["backups", "restore", id, "--yes"]);
    assert!(restore["message"].as_str().unwrap().contains(&format!("git stash apply {original}")));
    let prune = s.json(&["backups", "prune", id, "--yes"]);
    assert_eq!(prune["pruned"], json!([id]));
    assert_eq!(s.git(&s.repo, &["stash", "list", "--format=%H"]), replacement);
    assert_eq!(audit(&s, 3, &[])["items"][0]["verdict"], "backup-missing");
}

#[test]
fn audit_checks_stashes_created_by_failed_and_refused_cleans() {
    let s = Sandbox::new("failed-and-refused-stash");
    s.init_repo(true);
    let wt = s.worktree();
    fs::write(wt.join("base.txt"), "saved before worktree removal").unwrap();
    s.scan();
    s.wrap_git(r#"#!/bin/sh
case " $* " in *" worktree remove "*) exit 1;; esac
exec /usr/bin/git "$@"
"#);
    let clean = failed_clean(&s, &s.item(&wt));
    assert_eq!(clean["failed"], 1, "{clean}");
    assert!(wt.exists());
    let failed = s.history().remove(0);
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["evidence"]["stash"], s.git(&s.repo, &["rev-parse", "refs/stash"]));
    let mut refused = failed.clone();
    refused["status"] = json!("refused");
    fs::write(s.state.join("history.jsonl"), format!("{failed}\n{refused}\n")).unwrap();
    let intact = audit(&s, 0, &[]);
    assert_eq!(intact["summary"]["freed_bytes"], 0);
    assert_eq!(intact["summary"]["counts"], json!({}));
    let text = audit_text(&s, 0);
    for status in ["failed", "refused"] {
        assert!(text.lines().any(|line| line.starts_with(&format!("{status} (ok)"))), "{text}");
    }

    s.git(&s.repo, &["stash", "drop", "stash@{0}"]);
    let report = audit(&s, 3, &[]);
    assert_eq!(report["summary"]["counts"]["backup-missing"], 2);
    assert_eq!(report["items"][0]["status"], "refused");
    assert_eq!(report["items"][1]["status"], "failed");
    assert_eq!(report["summary"]["freed_bytes"], 0);
}

#[test]
fn failed_stash_verification_keeps_the_index_and_recovery_receipt() {
    let s = Sandbox::new("stash-list-failed");
    s.init_repo(true);
    let wt = s.worktree();
    fs::write(wt.join("base.txt"), "tracked changes").unwrap();
    fs::write(wt.join("notes.txt"), "untracked work").unwrap();
    s.scan();
    let item = s.item(&wt);
    s.wrap_git(r#"#!/bin/sh
case " $* " in
  *" stash push "*) /usr/bin/git "$@" && touch "$TMPDIR/stashed"; exit $?;;
  *" stash list "*) [ ! -f "$TMPDIR/stashed" ] || exit 128;;
esac
exec /usr/bin/git "$@"
"#);
    let clean = failed_clean(&s, &item);
    assert_eq!(clean["failed"], 1, "{clean}");
    assert!(wt.is_dir() && !wt.join("notes.txt").exists());
    let oid = s.git(&s.repo, &["rev-parse", "refs/stash"]);
    assert_eq!(s.git(&s.repo, &["show", &format!("{oid}^3:notes.txt")]), "untracked work");
    let row = s.history().remove(0);
    assert_eq!(row["evidence"]["stash"], oid);
    assert!(row["notes"].to_string().contains(&oid), "{row}");
    assert!(clean["results"][0]["notes"].to_string().contains(&oid), "{clean}");

    fs::remove_file(s.root.join("tmp/stashed")).unwrap();
    let list = s.json(&["backups", "list"]);
    assert_eq!(list["backups"][0]["oid"], oid);
    assert_eq!(list["backups"][0]["exists"], true);
}

#[test]
fn failed_oid_capture_keeps_a_stash_label_for_manual_recovery() {
    let s = Sandbox::new("stash-rev-parse-failed");
    s.init_repo(true);
    let wt = s.worktree();
    fs::write(wt.join("notes.txt"), "untracked work").unwrap();
    s.scan();
    let item = s.item(&wt);
    s.wrap_git(r#"#!/bin/sh
case " $* " in
  *" stash push "*) /usr/bin/git "$@" && touch "$TMPDIR/stashed"; exit $?;;
  *" rev-parse --verify refs/stash "*) [ ! -f "$TMPDIR/stashed" ] || exit 128;;
esac
exec /usr/bin/git "$@"
"#);
    let clean = failed_clean(&s, &item);
    assert_eq!(clean["failed"], 1, "{clean}");
    assert!(wt.is_dir() && !wt.join("notes.txt").exists());
    let row = s.history().remove(0);
    let message = row["evidence"]["stash_message"].as_str().unwrap();
    assert!(s.git(&s.repo, &["stash", "list", "--format=%gs"]).contains(message));
    assert!(row["notes"].to_string().contains(message), "{row}");
    assert!(row["evidence"].get("stash").is_none());
    let list = s.json(&["backups", "list"]);
    let backup = &list["backups"][0];
    assert_eq!(backup["ref"], message);
    assert_eq!(backup["unverified"], true);
    assert_eq!(backup["exists"], false);
    let restore = s.json(&["backups", "restore", backup["id"].as_str().unwrap(), "--yes"]);
    assert!(restore["message"].as_str().unwrap().contains(message));
    assert_eq!(audit(&s, 0, &[])["items"][0]["verdict"], "unverifiable");
}

#[test]
fn backups_keep_legacy_records_with_ambiguous_stash_messages() {
    let s = Sandbox::new("ambiguous-legacy-stashes");
    s.init_repo(true);
    let message = "same stash label";
    for contents in ["first changes", "second changes"] {
        fs::write(s.repo.join("base.txt"), contents).unwrap();
        s.git(&s.repo, &["stash", "push", "-m", message]);
    }
    let stashes = s.git(&s.repo, &["stash", "list", "--format=%H"]);
    assert_eq!(stashes.lines().count(), 2);
    let dir = s.state.join("backups");
    fs::create_dir(&dir).unwrap();
    let first = json!({"id": "legacy1", "at": 1, "kind": "stash", "label": "first",
        "source": s.dev.join("first"), "repo": s.repo, "ref": message});
    let second = json!({"id": "legacy2", "at": 2, "kind": "stash", "label": "second",
        "source": s.dev.join("second"), "repo": s.repo, "ref": message});
    fs::write(dir.join("index.jsonl"), format!("{first}\n{second}\n")).unwrap();

    let prune = s.json(&["backups", "prune", "legacy1", "legacy2", "--yes"]);
    assert_eq!(prune["pruned"], json!([]), "{prune}");
    assert_eq!(prune["failed"].as_array().unwrap().len(), 2);
    let list = s.json(&["backups", "list"]);
    let listed = list["backups"].as_array().unwrap();
    assert_eq!(listed.len(), 2, "{list}");
    for entry in listed {
        assert_eq!(entry["exists"], false);
        assert_eq!(entry["unverified"], true);
    }
    assert_eq!(s.git(&s.repo, &["stash", "list", "--format=%H"]), stashes);
}

#[test]
fn backups_keep_git_records_when_the_repository_is_offline() {
    let s = Sandbox::new("offline-repo-backup");
    clean_detached(&s, true);
    let list = s.json(&["backups", "list"]);
    let ids: Vec<_> = list["backups"].as_array().unwrap().iter()
        .map(|backup| backup["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 2);
    let offline = s.root.join("offline");
    fs::rename(&s.repo, &offline).unwrap();
    for dry_run in [true, false] {
        let mut args = vec!["backups", "prune", "--yes"];
        args.extend(&ids);
        if dry_run { args.push("--dry-run"); }
        let result = s.json(&args);
        assert_eq!(result["pruned"], json!([]), "{result}");
        assert_eq!(result["failed"].as_array().unwrap().len(), 2, "{result}");
    }
    let list = s.json(&["backups", "list"]);
    let entries = list["backups"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "{list}");
    assert!(entries.iter().all(|entry| entry["unverified"] == true), "{list}");
    fs::rename(offline, &s.repo).unwrap();
    assert_eq!(s.json(&["backups", "list"])["backups"].as_array().unwrap().len(), 2);
}

#[test]
fn backups_prune_aborts_without_overwriting_an_unreadable_index() {
    use std::os::unix::fs::PermissionsExt;

    let s = Sandbox::new("unreadable-backup-index");
    clean_detached(&s, false);
    let path = s.state.join("backups/index.jsonl");
    let original = fs::read(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let out = s.cmd().args(["backups", "prune", "--all", "--yes", "--json"]).output().unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(!out.status.success(), "{}", describe(&out));
    assert!(describe(&out).contains("index.jsonl"), "{}", describe(&out));
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn backups_prune_aborts_before_deleting_when_an_index_line_is_bad() {
    let s = Sandbox::new("prune-corrupt-line");
    let (_, branch) = clean_detached(&s, false);
    let id = s.json(&["backups", "list"])["backups"][0]["id"].as_str().unwrap().to_owned();
    let path = s.state.join("backups/index.jsonl");
    let contents = format!("{}garbage\n", fs::read_to_string(&path).unwrap());
    fs::write(&path, &contents).unwrap();

    let out = s.cmd().args(["backups", "prune", &id, "--yes", "--json"]).output().unwrap();
    assert!(!out.status.success(), "{}", describe(&out));
    assert!(describe(&out).contains("index.jsonl line 2"), "{}", describe(&out));
    assert_eq!(fs::read(&path).unwrap(), contents.as_bytes());
    assert!(!s.git(&s.repo, &["rev-parse", "--verify", &branch]).is_empty());
}

#[test]
fn backups_list_and_restore_report_bad_lines_and_use_valid_records() {
    let s = Sandbox::new("read-corrupt-line");
    let (_, branch) = clean_detached(&s, false);
    let id = s.json(&["backups", "list"])["backups"][0]["id"].as_str().unwrap().to_owned();
    let path = s.state.join("backups/index.jsonl");
    let mut contents = b"garbage\n\xff\n".to_vec();
    contents.extend(fs::read(&path).unwrap());
    fs::write(&path, &contents).unwrap();

    let list = s.json(&["backups", "list"]);
    assert_eq!(list["backups"][0]["id"], id);
    let restore = s.json(&["backups", "restore", &id, "--yes"]);
    assert!(restore["message"].as_str().unwrap().contains(&branch));
    for response in [list, restore] {
        let warnings = response["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 2, "{response}");
        for (n, warning) in warnings.iter().enumerate() {
            assert!(warning.as_str().unwrap().contains(&format!("index.jsonl line {}", n + 1)));
        }
    }
    assert_eq!(fs::read(&path).unwrap(), contents);
}

#[test]
fn backups_forget_removes_only_the_confirmed_record() {
    let s = Sandbox::new("forget-record");
    let (head, branch) = clean_detached(&s, false);
    let index = s.state.join("backups/index.jsonl");
    let mut record: Value = serde_json::from_slice(&fs::read(&index).unwrap()).unwrap();
    let id = record["id"].as_str().unwrap().to_owned();
    record.as_object_mut().unwrap().remove("oid");
    let keep = b"malformed bytes \xff\n";
    let mut contents = format!("{record}\n").into_bytes();
    contents.extend(keep);
    fs::write(&index, &contents).unwrap();

    let out = s.cmd().args(["backups", "forget", &id, "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(5), "{}", describe(&out));
    assert_eq!(fs::read(&index).unwrap(), contents);
    let result = s.json(&["backups", "forget", &id, "--yes"]);
    assert_eq!(result["forgotten"], id);
    assert_eq!(fs::read(&index).unwrap(), keep);
    assert_eq!(s.git(&s.repo, &["rev-parse", &branch]), head);
}

#[test]
fn backups_restore_fails_when_the_file_backup_folder_is_unreadable() {
    use std::os::unix::fs::PermissionsExt;

    let s = Sandbox::new("restore-unreadable-folder");
    let backups = s.state.join("backups");
    fs::create_dir(&backups).unwrap();
    let path = backups.join("saved");
    fs::create_dir(&path).unwrap();
    let record = json!({"id":"saved", "at":0, "kind":"files", "label":"saved", "source":s.dev, "path":path});
    fs::write(backups.join("index.jsonl"), format!("{record}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let out = s.cmd().args(["backups", "restore", "saved", "--yes", "--json"]).output().unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!out.status.success(), "{}", describe(&out));
    assert!(describe(&out).contains("reading file backup"), "{}", describe(&out));
    fs::remove_dir(&path).unwrap();
    let missing = s.cmd().args(["backups", "restore", "saved", "--yes", "--json"]).output().unwrap();
    assert!(!missing.status.success(), "{}", describe(&missing));
    assert!(describe(&missing).contains("reading file backup"), "{}", describe(&missing));
}

#[test]
fn backups_keep_an_unreadable_files_backup() {
    use std::os::unix::fs::PermissionsExt;

    let s = Sandbox::new("unreadable-files-backup");
    let backups = s.state.join("backups");
    let parent = backups.join("date");
    let path = parent.join("file-backup");
    fs::create_dir_all(&path).unwrap();
    let record = json!({"id": "files", "at": 1, "kind": "files", "label": "files",
        "source": s.dev, "path": path});
    fs::write(backups.join("index.jsonl"), format!("{record}\n")).unwrap();
    for dir in [&parent, &path] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o000)).unwrap();
        let list = s.json(&["backups", "list"]);
        let prune = s.json(&["backups", "prune", "files", "--yes"]);
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(list["backups"][0]["unverified"], true, "{list}");
        assert_eq!(prune["pruned"], json!([]), "{prune}");
    }
    assert_eq!(s.json(&["backups", "list"])["backups"][0]["id"], "files");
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

fn clean_detached(s: &Sandbox, dirty: bool) -> (String, String) {
    s.init_repo(true);
    let wt = s.worktree();
    s.git(&wt, &["switch", "--detach"]);
    let head = s.commit(&wt, "detached.txt");
    if dirty {
        fs::write(wt.join("base.txt"), "uncommitted work").unwrap();
    }
    s.scan();
    let item = s.item(&wt);
    let clean = s.json(&["clean", item["id"].as_str().unwrap(), "--yes", "--dangerously-include-protected"]);
    assert_eq!(clean["cleaned"], 1, "{clean}");
    let row = s.history().remove(0);
    let rescue = row["evidence"]["rescue_branch"].as_str().unwrap().to_owned();
    s.remote_ref("saved-elsewhere", &head);
    (head, rescue)
}

#[test]
fn backups_prune_keeps_a_rescue_branch_with_a_new_tip() {
    let s = Sandbox::new("prune-advanced-rescue");
    let (head, branch) = clean_detached(&s, false);
    let id = s.json(&["backups", "list"])["backups"][0]["id"].as_str().unwrap().to_owned();
    s.git(&s.repo, &["switch", &branch]);
    let newer = s.commit(&s.repo, "later.txt");
    s.git(&s.repo, &["switch", "main"]);

    for flag in ["--dry-run", "--yes"] {
        let result = s.json(&["backups", "prune", &id, flag]);
        assert_eq!(result["pruned"], json!([]), "{result}");
        assert_eq!(result["failed"][0][0], id);
        assert!(result["failed"][0][1].as_str().unwrap().contains("tip changed"), "{result}");
        assert_eq!(s.git(&s.repo, &["rev-parse", &branch]), newer);
        assert_eq!(s.json(&["backups", "list"])["backups"][0]["id"], id);
    }
    s.git(&s.repo, &["branch", "-f", &branch, &head]);
    assert_eq!(s.json(&["backups", "prune", &id, "--yes"])["pruned"], json!([id]));
    assert_eq!(s.git(&s.repo, &["branch", "--list", &branch]), "");
}

#[test]
fn backups_prune_does_not_delete_a_rescue_ref_moved_during_prune() {
    let s = Sandbox::new("prune-moved-rescue");
    let (_, branch) = clean_detached(&s, false);
    let id = s.json(&["backups", "list"])["backups"][0]["id"].as_str().unwrap().to_owned();
    let reference = format!("refs/heads/{branch}");
    let main = s.git(&s.repo, &["rev-parse", "main"]);
    s.wrap_git(r#"#!/bin/sh
case " $* " in
  *" update-ref "*" -d "*|*" branch -D "*)
    /usr/bin/git -C "$POO_TEST_REPO" update-ref "$POO_TEST_REF" refs/heads/main || exit
    ;;
esac
exec /usr/bin/git "$@"
"#);
    let out = s.cmd().args(["backups", "prune", &id, "--yes", "--json"])
        .env("POO_TEST_REPO", &s.repo)
        .env("POO_TEST_REF", &reference)
        .output().unwrap();

    assert!(out.status.success(), "{}", describe(&out));
    let result = output_json(&out);
    assert_eq!(result["pruned"], json!([]), "{result}");
    assert_eq!(result["failed"][0][0], id);
    assert_eq!(s.git(&s.repo, &["rev-parse", &reference]), main);
    assert!(fs::read_to_string(s.state.join("backups/index.jsonl")).unwrap().contains(&id));
}

#[test]
fn backups_prune_keeps_a_rescue_branch_being_rebased() {
    let s = Sandbox::new("prune-rebasing-rescue");
    let (head, branch) = clean_detached(&s, false);
    let id = s.json(&["backups", "list"])["backups"][0]["id"].as_str().unwrap().to_owned();
    fs::write(s.repo.join("detached.txt"), "conflicts with the rescue commit").unwrap();
    s.git(&s.repo, &["add", "--", "detached.txt"]);
    s.git(&s.repo, &["commit", "-qm", "add conflicting file"]);
    s.git(&s.repo, &["switch", &branch]);
    let rebase = std::process::Command::new("/usr/bin/git")
        .args(["-c", "user.name=poo test", "-c", "user.email=poo@example.invalid", "rebase", "main"])
        .current_dir(&s.repo)
        .env("HOME", &s.home)
        .env("TMPDIR", s.root.join("tmp"))
        .output().unwrap();
    assert!(!rebase.status.success());
    let state = fs::read_to_string(s.repo.join(".git/rebase-merge/head-name")).unwrap();
    assert_eq!(state.trim_end(), format!("refs/heads/{branch}"));

    let result = s.json(&["backups", "prune", &id, "--yes"]);
    assert_eq!(result["pruned"], json!([]), "{result}");
    assert_eq!(result["failed"][0][0], id);
    assert_eq!(s.git(&s.repo, &["rev-parse", &branch]), head);
}

#[test]
fn audit_keeps_missing_rescue_and_failed_stash_lookup_visible() {
    let s = Sandbox::new("rescue-missing-stash-unknown");
    let (_, rescue) = clean_detached(&s, true);
    assert!(s.history()[0]["evidence"]["stash"].is_string());
    s.git(&s.repo, &["branch", "-D", &rescue]);
    s.wrap_git(r#"#!/bin/sh
case " $* " in
  *" stash list "*) exit 128;;
esac
exec /usr/bin/git "$@"
"#);
    let report = audit(&s, 3, &[]);
    let item = &report["items"][0];
    assert_eq!(check(item, "rescue")["verdict"], "backup-missing");
    let stash = check(item, "stash");
    assert_eq!(stash["verdict"], "unverifiable");
    assert!(stash["note"].is_string(), "{stash}");
    assert_eq!(report["summary"]["counts"]["backup-missing"], 1);
    assert_eq!(report["summary"]["counts"]["unverifiable"], 1);
}

#[test]
fn audit_flags_rescue_recreated_at_an_unrelated_commit() {
    let s = Sandbox::new("replaced-rescue");
    let (_, rescue) = clean_detached(&s, false);
    s.git(&s.repo, &["switch", &rescue]);
    s.commit(&s.repo, "descendant.txt");
    s.git(&s.repo, &["switch", "main"]);
    assert_eq!(audit(&s, 0, &["--all"])["items"][0]["verdict"], "ok");
    let list = s.json(&["backups", "list"]);
    let id = list["backups"][0]["id"].as_str().unwrap();
    s.git(&s.repo, &["branch", "-D", &rescue]);
    s.git(&s.repo, &["branch", &rescue, "main"]);
    let report = audit(&s, 3, &[]);
    let item = &report["items"][0];
    assert_eq!(check(item, "head")["verdict"], "ok");
    assert_eq!(check(item, "rescue")["verdict"], "backup-missing");
    assert_eq!(s.json(&["backups", "list"])["backups"], json!([]));
    s.json(&["backups", "prune", id, "--yes"]);
    assert_eq!(
        s.git(&s.repo, &["rev-parse", &rescue]),
        s.git(&s.repo, &["rev-parse", "main"])
    );
}

#[test]
fn audit_requires_the_rescue_oid_even_when_a_head_was_recorded() {
    let s = Sandbox::new("legacy-rescue-oid");
    clean_detached(&s, false);
    let mut row = s.history().remove(0);
    row["evidence"].as_object_mut().unwrap().remove("rescue_oid");
    fs::write(s.state.join("history.jsonl"), format!("{row}\n")).unwrap();
    let report = audit(&s, 0, &[]);
    let item = &report["items"][0];
    assert_eq!(check(item, "rescue")["verdict"], "unverifiable");
    assert_eq!(check(item, "head")["verdict"], "ok");
}

#[test]
fn audit_checks_the_rescue_oid_when_head_moves_after_branch_creation() {
    let s = Sandbox::new("rescue-head-moves");
    s.init_repo(true);
    let wt = s.worktree();
    s.git(&wt, &["switch", "--detach"]);
    let head = s.commit(&wt, "detached.txt");
    s.scan();
    let id = s.item(&wt)["id"].as_str().unwrap().to_owned();
    s.wrap_git(r#"#!/bin/sh
case " $* " in
  *" branch poo/"*)
    set -e
    /usr/bin/git "$@"
    /usr/bin/git -C "$POO_TEST_WORKTREE" -c user.name=poo -c user.email=poo@example.invalid \
      -c commit.gpgsign=false commit -qm 'late commit' --allow-empty
    exit 0
    ;;
esac
exec /usr/bin/git "$@"
"#);
    let out = s.cmd().args(["clean", &id, "--yes", "--dangerously-include-protected", "--json"])
        .env("POO_TEST_WORKTREE", &wt).output().unwrap();
    assert!(out.status.success(), "{}", describe(&out));
    let row = s.history().remove(0);
    assert_eq!(row["status"], "refused");
    assert_ne!(row["evidence"]["head"], head);
    assert_eq!(row["evidence"]["rescue_oid"], head);
    let report = audit(&s, 0, &["--all"]);
    assert_eq!(check(&report["items"][0], "rescue")["verdict"], "ok");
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
fn audit_counts_one_missing_repository_with_both_git_backups() {
    let s = Sandbox::new("missing-repo-both-backups");
    clean_detached(&s, true);
    fs::rename(&s.repo, s.root.join("offline")).unwrap();
    let report = audit(&s, 0, &[]);
    let item = &report["items"][0];
    assert_eq!(item["verdict"], "repo-missing");
    assert_eq!(item["checks"].as_array().unwrap().len(), 1, "{item}");
    let repo = check(item, "repo");
    let note = repo["note"].as_str().unwrap();
    assert!(note.contains("skipped"), "{note}");
    assert_eq!(report["summary"]["counts"], json!({"repo-missing": 1}));
}

#[test]
fn audit_marks_an_unreadable_repository_unverifiable() {
    use std::os::unix::fs::PermissionsExt;

    let s = checked_worktree("unreadable-repo", true, false);
    let permissions = fs::metadata(&s.repo).unwrap().permissions();
    fs::set_permissions(&s.repo, fs::Permissions::from_mode(0o000)).unwrap();
    let out = s.cmd().args(["audit", "--json", "--all"]).output();
    fs::set_permissions(&s.repo, permissions).unwrap();
    let out = out.unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", describe(&out));
    let report = output_json(&out);
    let item = &report["items"][0];
    assert_eq!(item["verdict"], "unverifiable", "{item}");
    assert!(check(item, "repo")["note"].is_string(), "{item}");
    assert!(report["summary"]["counts"]["repo-missing"].is_null(), "{report}");
}

#[test]
fn audit_text_shows_both_long_lost_paths() {
    let s = checked_worktree("long-lost-paths", false, false);
    let mut first = s.history().remove(0);
    let parent = format!("~/dev/{}", "long-component-".repeat(8));
    let first_path = format!("{parent}/first-worktree");
    let second_path = format!("{parent}/second-worktree");
    let reason = format!("{}end of the reason", "long detail ".repeat(10));
    first["path"] = json!(s.home.join(first_path.strip_prefix("~/").unwrap()));
    first["reason"] = json!(reason);
    let mut second = first.clone();
    second["path"] = json!(s.home.join(second_path.strip_prefix("~/").unwrap()));
    fs::write(s.state.join("history.jsonl"), format!("{first}\n{second}\n")).unwrap();
    let text = audit_text(&s, 3);
    assert!(text.lines().any(|line| line.trim() == first_path), "{text}");
    assert!(text.lines().any(|line| line.trim() == second_path), "{text}");
    assert!(text.lines().any(|line| line.trim() == reason), "{text}");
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
fn audit_skips_malformed_receipt_outside_since_window() {
    let s = Sandbox::new("old-malformed-receipt");
    let build = s.build(&s.dev.join("app"));
    s.scan();
    assert_eq!(s.clean(&s.item(&build), false)["cleaned"], 1);
    let old = poo::util::iso8601(poo::util::now() - 2 * 86400);
    let old = old.trim_end_matches('Z');
    fs::write(s.state.join(format!("runs/{old}.000000000Z-cli.json")), "{").unwrap();
    let report = audit(&s, 0, &["--since", "1d", "--all"]);
    assert_eq!(report["runs"].as_array().unwrap().len(), 1);
}

#[test]
fn audit_skips_receipt_pruned_during_liveness_check() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let s = Sandbox::new("concurrent-prune");
    let build = s.build(&s.dev.join("app"));
    s.scan();
    assert_eq!(s.clean(&s.item(&build), false)["cleaned"], 1);
    let now = poo::util::now();
    let stamp = poo::util::iso8601(now);
    let pruned = s.state.join(format!("runs/{stamp}-schedule:old.json"));
    let mut receipt = s.snapshots().remove(0).1;
    receipt.as_object_mut().unwrap().remove("finished_at");
    receipt["items"][0]["outcome"] = json!("pending");
    fs::write(&pruned, receipt.to_string()).unwrap();

    // Hold the audit between its first read of the receipt and its read of the lock note.
    let lock = s.state.join("run.lock");
    fs::remove_file(&lock).unwrap();
    let lock_path = std::ffi::CString::new(lock.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(lock_path.as_ptr(), 0o600) }, 0);
    let mut child = s.cmd().args(["audit", "--all", "--json"])
        .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let start = Instant::now();
    let writer = loop {
        match fs::OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK).open(&lock) {
            Ok(writer) => break writer,
            Err(error) if error.raw_os_error() == Some(libc::ENXIO)
                && start.elapsed() < Duration::from_secs(5) =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                let _ = child.kill();
                let out = child.wait_with_output().unwrap();
                panic!("audit did not read its lock note: {error}: {}", describe(&out));
            }
        }
    };
    fs::remove_file(pruned).unwrap();
    drop(writer);
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", describe(&out));
    assert_eq!(output_json(&out)["runs"].as_array().unwrap().len(), 1);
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
