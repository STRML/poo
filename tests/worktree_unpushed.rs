#![cfg(unix)]

mod audit_support;

use audit_support::{output_json, Sandbox};
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;

fn reason(item: &Value, text: &str) {
    assert!(
        item["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r.as_str().unwrap().contains(text)),
        "{item}"
    );
}

#[test]
fn idle_agent_worktree_with_unpushed_commits_stays_out_of_stale_plan() {
    let s = Sandbox::new("unpushed");
    s.init_repo(true);
    let wt = s.worktree();
    s.commit(&wt, "unpublished.txt");
    s.scan();
    let item = s.item(&wt);
    assert_eq!(item["tier"], "review", "{item}");
    assert!(
        item["risks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["tag"] == "unpushed"),
        "{item}"
    );
    reason(&item, "1 commits on no remote");
    let plan = s.json(&["plan", "stale"]);
    assert!(plan["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i["id"] != item["id"]));
}

#[test]
fn idle_agent_worktree_with_pushed_commits_stays_idle() {
    let s = Sandbox::new("pushed");
    s.init_repo(true);
    let wt = s.worktree();
    let head = s.commit(&wt, "published.txt");
    s.remote_ref("feature", &head);
    s.scan();
    assert_eq!(s.item(&wt)["tier"], "idle");
}

fn squash_with_leftover(s: &Sandbox) -> (std::path::PathBuf, String) {
    s.init_repo(true);
    let wt = s.worktree();
    let merged_head = s.commit(&wt, "landed.txt");
    s.squash(&merged_head);
    let head = s.commit(&wt, "leftover.txt");
    // A previously discovered merged PR supplies the head from before the squash.
    fs::write(
        s.state.join("prs.json"),
        json!({
            format!("{}\tfeature", s.repo.display()): {"checked_at": 0, "merged": [42, merged_head]}
        })
        .to_string(),
    )
    .unwrap();
    s.scan();
    assert_eq!(s.item(&wt)["meta"]["landed_by"], "pr");
    (wt, head)
}

#[test]
fn worktree_with_unpushed_commits_after_a_squash_needs_review() {
    let s = Sandbox::new("leftover");
    let (wt, _) = squash_with_leftover(&s);
    let item = s.item(&wt);
    assert_eq!(item["tier"], "review", "{item}");
    reason(&item, "1 commits on no remote");
}

#[test]
fn worktree_with_pushed_commits_after_a_squash_stays_idle() {
    let s = Sandbox::new("leftover-pushed");
    let (wt, head) = squash_with_leftover(&s);
    s.remote_ref("feature", &head);
    s.scan();
    assert_eq!(s.item(&wt)["tier"], "idle");
}

#[test]
fn local_commit_made_after_scan_refuses_standard_clean() {
    let s = Sandbox::new("late");
    s.init_repo(true);
    let wt = s.worktree();
    s.scan();
    let item = s.item(&wt);
    assert_eq!(item["tier"], "cold");
    let head = s.commit(&wt, "late.txt");
    let clean = s.clean(&item, false);
    assert_eq!(clean["freed_bytes"], 0, "{clean}");
    assert!(
        clean["results"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("1 commits on no remote"),
        "{clean}"
    );
    assert_eq!(s.git(&wt, &["rev-parse", "HEAD"]), head);
}

#[test]
fn commit_made_during_backup_refuses_removal_and_records_the_new_head() {
    let s = Sandbox::new("commit-during-backup");
    s.init_repo(true);
    fs::write(s.repo.join(".gitignore"), ".env\n").unwrap();
    s.git(&s.repo, &["add", "--", ".gitignore"]);
    s.git(&s.repo, &["commit", "-qm", "ignore config"]);
    s.remote_ref("main", "HEAD");
    let wt = s.worktree();
    fs::write(wt.join(".env"), "saved config").unwrap();
    s.scan();
    let item = s.item(&wt);
    s.wrap_git(r#"#!/bin/sh
case " $* " in
  *" status "*)
    if [ -d "$POO_HOME/state/backups" ] && [ ! -f "$TMPDIR/new-head" ]; then
      echo local > "$POO_TEST_WORKTREE/late.txt" || exit
      /usr/bin/git -C "$POO_TEST_WORKTREE" add -- late.txt || exit
      /usr/bin/git -C "$POO_TEST_WORKTREE" -c user.name=test -c user.email=test@example.invalid \
        -c commit.gpgsign=false commit -qm "late local change" || exit
      /usr/bin/git -C "$POO_TEST_WORKTREE" rev-parse HEAD > "$TMPDIR/new-head" || exit
    fi
    ;;
esac
exec /usr/bin/git "$@"
"#);
    let out = s.cmd()
        .env("POO_TEST_WORKTREE", &wt)
        .args(["clean", item["id"].as_str().unwrap(), "--yes", "--json"])
        .output().unwrap();
    let head = fs::read_to_string(s.root.join("tmp/new-head")).unwrap();
    let clean = output_json(&out);
    assert_eq!(clean["cleaned"], 0, "{clean}");
    assert!(wt.exists());
    let row = &s.history()[0];
    assert_eq!(row["status"], "refused", "{row}");
    assert_eq!(row["evidence"]["head"], head.trim(), "{row}");
    assert_eq!(row["evidence"]["pushed"], false, "{row}");
    assert!(row["reason"].as_str().unwrap().contains("1 commits on no remote"), "{row}");
}

#[test]
fn failed_remote_reachability_check_needs_review() {
    let s = Sandbox::new("git-error");
    s.init_repo(true);
    let wt = s.worktree();
    s.commit(&wt, "unpublished.txt");
    let bin = s.root.join("bin");
    let git = bin.join("git");
    fs::write(&git, "#!/bin/sh\nfor arg do\n  [ \"$arg\" != --remotes ] || exit 128\ndone\nexec /usr/bin/git \"$@\"\n").unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
    let mut path = bin.into_os_string();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap());
    let out = s
        .cmd()
        .env("PATH", path)
        .args([
            "scan",
            "--root",
            s.dev.to_str().unwrap(),
            "--json",
            "--progress",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", audit_support::describe(&out));
    let report = output_json(&out);
    let item = report["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["path"] == json!(wt))
        .unwrap();
    assert_eq!(item["tier"], "review", "{item}");
    reason(item, "could not verify");
}

#[test]
fn failed_clean_time_remote_reachability_check_refuses_worktree() {
    let s = Sandbox::new("clean-git-error");
    s.init_repo(true);
    let wt = s.worktree();
    s.scan();
    let item = s.item(&wt);
    assert_eq!(item["tier"], "cold");
    let head = s.commit(&wt, "published.txt");
    s.remote_ref("feature", &head);

    let git = s.root.join("bin/git");
    let called = s.root.join("failed-rev-list");
    fs::write(&git, "#!/bin/sh\nfor arg do\n  if [ \"$arg\" = --remotes ]; then\n    touch \"$POO_TEST_FAILED_REV_LIST\"\n    exit 128\n  fi\ndone\nexec /usr/bin/git \"$@\"\n").unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
    let out = s.cmd()
        .env("POO_TEST_FAILED_REV_LIST", &called)
        .args(["clean", item["id"].as_str().unwrap(), "--yes", "--json"])
        .output().unwrap();
    let clean = output_json(&out);
    assert!(called.exists());
    assert_eq!(clean["freed_bytes"], 0, "{clean}");
    assert!(wt.exists());
    assert!(clean["results"][0]["reason"].as_str().unwrap().contains("could not verify"), "{clean}");
    let rows = s.history();
    assert_eq!(rows[0]["status"], "refused");
}

#[test]
fn active_worktrees_keep_their_tier_and_unpushed_risk() {
    for (tier, minutes) in [("warm", 0), ("hot", 60)] {
        let s = Sandbox::new(tier);
        let config = s.root.join("poo/config/config.toml");
        let cfg = fs::read_to_string(&config).unwrap()
            .replace("worktree_idle_hours = 0", "worktree_idle_hours = 24")
            .replace("hot_minutes = 0", &format!("hot_minutes = {minutes}"));
        fs::write(config, cfg).unwrap();
        s.init_repo(true);
        let wt = s.worktree();
        s.commit(&wt, "active.txt");
        s.scan();
        let item = s.item(&wt);
        assert_eq!(item["tier"], tier, "{item}");
        assert!(item["risks"].as_array().unwrap().iter().any(|r| r["tag"] == "unpushed"), "{item}");
    }
}

fn without_remote(name: &str, change: bool) -> (Sandbox, Value) {
    let s = Sandbox::new(name);
    s.init_repo(false);
    let wt = s.worktree();
    if change {
        s.commit(&wt, "local.txt");
    }
    s.scan();
    let item = s.item(&wt);
    (s, item)
}

#[test]
fn unlanded_worktree_without_a_remote_needs_review() {
    let (_s, item) = without_remote("no-remote", true);
    assert_eq!(item["tier"], "review", "{item}");
    reason(&item, "repo has no remote");
}

#[test]
fn worktree_on_local_main_without_a_remote_stays_cold() {
    let (_s, item) = without_remote("local-main", false);
    assert_eq!(item["tier"], "cold", "{item}");
}
