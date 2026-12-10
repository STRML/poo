#![cfg(unix)]

mod audit_support;

#[test]
fn hook_refuses_nested_linked_worktree_with_unpushed_commits() {
    let s = audit_support::Sandbox::new("hook-nested-unpushed");
    let outer = hook_worktree(&s);
    let nested = outer.join("nested");
    s.git(&s.repo, &["worktree", "add", "-qb", "nested", nested.to_str().unwrap(), "main"]);
    let cache = outer.join("hook-cache");
    install_commit_and_clean(&s, &cache);

    let out = done_hook(&s, &outer).env("POO_TEST_WORKTREE", &nested).output().unwrap();
    assert!(out.status.success(), "{}", audit_support::describe(&out));
    assert!(!cache.exists());
    let runs = s.snapshots();
    let items = runs[0].1["items"].as_array().unwrap();
    let item = items.iter().find(|item| item["path"] == serde_json::json!(nested))
        .unwrap_or_else(|| panic!("nested worktree missing from hook selection: {items:?}"));
    assert_eq!(item["outcome"], "refused", "{item}");
    assert!(item["reason"].as_str().unwrap().contains("1 commits on no remote"), "{item}");
    assert_eq!(s.git(&nested, &["log", "-1", "--format=%s"]), "late commit");
}

#[test]
fn hook_keeps_artifacts_inside_a_nested_worktree_with_unpushed_commits() {
    let s = audit_support::Sandbox::new("hook-nested-artifact");
    let outer = hook_worktree(&s);
    let nested = outer.join("nested");
    s.git(&s.repo, &["worktree", "add", "-qb", "nested", nested.to_str().unwrap(), "main"]);
    s.commit(&nested, "unpushed.txt");
    let build = s.build(&nested);

    let out = done_hook(&s, &outer).output().unwrap();
    assert!(out.status.success(), "{}", audit_support::describe(&out));
    assert!(build.exists(), "hook removed a build inside a nested worktree with unpushed commits");
}

#[test]
fn hook_fails_closed_when_snapshot_is_blocked() {
    let s = audit_support::Sandbox::new("hook-unwritable");
    let wt = hook_worktree(&s);
    let build = s.build(&wt);
    std::fs::write(s.state.join("runs"), "blocked").unwrap();
    let out = done_hook(&s, &wt).output().unwrap();
    assert!(out.status.success(), "{}", audit_support::describe(&out));
    assert!(build.exists() && wt.exists());
    assert!(s.history().is_empty());
    let log = std::fs::read_to_string(s.state.join("hooks.log")).unwrap();
    assert!(log.contains("snapshot unwritable"), "{log}");
}

#[test]
fn hook_excludes_unpushed_worktree_if_commit_arrives_after_landed_check() {
    let s = audit_support::Sandbox::new("hook-scan-race");
    let wt = hook_worktree(&s);
    let build = s.build(&wt);
    let counter = s.root.join("merge-base-count");
    install_hook_script(&s.root.join("bin/git"), r#"#!/bin/sh
case "$*" in
  *"merge-base --is-ancestor"*)
    /usr/bin/git "$@" || exit $?
    if [ ! -f "$POO_TEST_COUNTER" ]; then
      touch "$POO_TEST_COUNTER"
    elif [ ! -f "$POO_TEST_WORKTREE/late.txt" ]; then
      /bin/sh "$POO_TEST_COMMIT"
    fi
    exit $?
    ;;
esac
exec /usr/bin/git "$@"
"#);
    let out = done_hook(&s, &wt)
        .env("POO_TEST_COUNTER", counter)
        .output().unwrap();
    assert!(out.status.success(), "{}", audit_support::describe(&out));
    assert!(wt.join("late.txt").exists());
    assert!(build.exists(), "hook removed a build inside the unpushed worktree");
    assert_eq!(s.git(&wt, &["log", "-1", "--format=%s"]), "late commit");
    let log = std::fs::read_to_string(s.state.join("hooks.log")).unwrap();
    assert!(log.contains("1 commits on no remote"), "{log}");
    assert_hook_refused_artifact(&s, &build);
}

#[test]
fn always_hook_keeps_artifacts_inside_unpushed_worktrees() {
    let s = audit_support::Sandbox::new("hook-always-unpushed");
    let wt = hook_worktree(&s);
    s.commit(&wt, "local.txt");
    let build = s.build(&wt);
    let config = s.root.join("poo/config/config.toml");
    let cfg = std::fs::read_to_string(&config).unwrap()
        .replace("[hooks]", "[hooks]\non_agent_done = \"always\"");
    std::fs::write(config, cfg).unwrap();

    let out = done_hook(&s, &wt).output().unwrap();
    assert!(out.status.success(), "{}", audit_support::describe(&out));
    assert!(build.exists(), "hook removed a build inside the unpushed worktree");
    assert_hook_refused_artifact(&s, &build);
}

fn assert_hook_refused_artifact(s: &audit_support::Sandbox, path: &std::path::Path) {
    let rows = s.history();
    let row = rows.iter().find(|row| row["path"] == serde_json::json!(path)).unwrap();
    assert_eq!(row["status"], "refused", "{row}");
    assert!(row["reason"].as_str().unwrap().contains("commits on no remote"), "{row}");
}

#[test]
fn hook_refuses_unpushed_worktree_if_commit_arrives_during_clean() {
    hook_with_commit_during_clean("hook-clean-race", None, "1 commits on no remote");
}

#[test]
fn hook_refuses_worktree_when_clean_time_remote_check_fails() {
    let git = r#"#!/bin/sh
if [ -f "$POO_TEST_WORKTREE/late.txt" ]; then
  for arg do
    [ "$arg" != --remotes ] || exit 128
  done
fi
exec /usr/bin/git "$@"
"#;
    hook_with_commit_during_clean("hook-clean-git-failure", Some(git), "could not verify");
}

#[test]
fn hook_refuses_later_artifacts_after_a_commit_during_clean() {
    let s = audit_support::Sandbox::new("hook-late-artifacts");
    let wt = hook_worktree(&s);
    let first = wt.join("longer-subdirectory/hook-cache");
    std::fs::create_dir(first.parent().unwrap()).unwrap();
    install_commit_and_clean(&s, &first);
    let later = [s.build(&wt), wt.join("a/hook-cache")];
    std::fs::create_dir_all(&later[1]).unwrap();
    std::fs::write(later[1].join("blob"), vec![0; 8192]).unwrap();
    let out = done_hook(&s, &wt).output().unwrap();
    assert!(out.status.success(), "{}", audit_support::describe(&out));
    assert!(!first.exists());
    assert_eq!(s.git(&wt, &["log", "-1", "--format=%s"]), "late commit");

    let runs = s.snapshots();
    let items = runs[0].1["items"].as_array().unwrap();
    for path in later.iter().chain(std::iter::once(&wt)) {
        assert!(path.exists(), "hook cleaned {}", path.display());
        let item = items.iter().find(|item| item["path"] == serde_json::json!(path))
            .unwrap_or_else(|| panic!("{} missing from the run: {items:?}", path.display()));
        assert_eq!(item["outcome"], "refused", "{item}");
        assert!(item["reason"].as_str().unwrap().contains("1 commits on no remote"), "{item}");
    }
}

fn hook_with_commit_during_clean(name: &str, git: Option<&str>, reason: &str) {
    let s = audit_support::Sandbox::new(name);
    let wt = hook_worktree(&s);
    if let Some(git) = git {
        install_hook_script(&s.root.join("bin/git"), git);
    }
    let scratch = wt.join("hook-cache");
    install_commit_and_clean(&s, &scratch);
    let out = done_hook(&s, &wt).output().unwrap();
    assert!(out.status.success(), "{}", audit_support::describe(&out));
    assert!(!scratch.exists());
    assert!(wt.join("late.txt").exists());
    assert_eq!(s.git(&wt, &["log", "-1", "--format=%s"]), "late commit");
    let log = std::fs::read_to_string(s.state.join("hooks.log")).unwrap();
    assert!(log.contains(reason), "{log}");
    let runs = s.snapshots();
    assert_eq!(runs[0].1["items"][1]["outcome"], "refused");
}

fn install_commit_and_clean(s: &audit_support::Sandbox, scratch: &std::path::Path) {
    std::fs::create_dir(scratch).unwrap();
    std::fs::write(scratch.join("blob"), vec![0; 8192]).unwrap();
    let mods = s.root.join("poo/config/mods");
    std::fs::create_dir_all(&mods).unwrap();
    std::fs::write(mods.join("hook-fixture.toml"), r#"
[[rule]]
id = "fixture.hook.cache"
name = "Hook cache"
bucket = "caches"
kind = "artifact"
names = ["hook-cache"]
cost = "none"
clean_command = ["commit-and-clean", "{path}"]
"#).unwrap();
    install_hook_script(&s.root.join("bin/commit-and-clean"), r#"#!/bin/sh
/bin/sh "$POO_TEST_COMMIT" && rm -r -- "$1"
"#);
}

fn hook_worktree(s: &audit_support::Sandbox) -> std::path::PathBuf {
    s.init_repo(true);
    let config = s.root.join("poo/config/config.toml");
    let cfg = std::fs::read_to_string(&config).unwrap()
        .replace("[hooks]", "[hooks]\nremove_landed_worktrees = true");
    std::fs::write(config, cfg).unwrap();
    std::fs::write(s.repo.join(".gitignore"), "hook-cache/\nnode_modules/\n").unwrap();
    std::fs::write(s.repo.join("package.json"), "{}").unwrap();
    s.git(&s.repo, &["add", "--", ".gitignore", "package.json"]);
    s.git(&s.repo, &["commit", "-qm", "hook fixture"]);
    s.remote_ref("main", "HEAD");
    let wt = s.worktree();
    install_hook_script(&s.root.join("bin/late-commit"), r#"#!/bin/sh
set -e
cd "$POO_TEST_WORKTREE"
echo late > late.txt
/usr/bin/git add -- late.txt
/usr/bin/git -c user.name=poo -c user.email=poo@example.invalid -c commit.gpgsign=false commit -qm "late commit"
"#);
    wt
}

fn done_hook(s: &audit_support::Sandbox, wt: &std::path::Path) -> std::process::Command {
    let mut cmd = s.cmd();
    cmd.args(["hook", "agent-done", "--agent", "claude", "--cwd", wt.to_str().unwrap(), "--detached"])
        .env("POO_TEST_WORKTREE", wt)
        .env("POO_TEST_COMMIT", s.root.join("bin/late-commit"));
    cmd
}

fn install_hook_script(path: &std::path::Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}
