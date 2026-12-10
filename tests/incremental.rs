//! Incremental scans (file-change journal + index) must agree with full walks.
//! Runs the real binary against a throwaway HOME, so nothing real is scanned or touched.
#![cfg(target_os = "macos")]

use poo::model::RuleKind;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

struct Env {
    dir: PathBuf,
}

impl Env {
    fn new(name: &str) -> Env {
        let dir = std::env::temp_dir().join(format!("poo-incremental-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["home", "tmp", "poo/config", "root"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let dir = std::fs::canonicalize(dir).unwrap();
        // Providers shell out to simctl, Docker and Homebrew on the real machine: keep them off.
        let cat = poo::catalog::load(&poo::config::Config::default());
        let off: Vec<String> = cat
            .rules
            .iter()
            .filter(|r| r.kind == RuleKind::Provider && !r.id.starts_with("git."))
            .map(|r| format!("{:?}", r.id))
            .collect();
        std::fs::write(
            dir.join("poo/config/config.toml"),
            format!(
                "roots = [{:?}]\ndisabled_rules = [{}]\n[scan]\nmin_item_bytes = 1000000\n",
                dir.join("root").to_string_lossy(),
                off.join(", ")
            ),
        )
        .unwrap();
        Env { dir }
    }

    fn root(&self) -> PathBuf {
        self.dir.join("root")
    }

    fn poo(&self, args: &[&str]) -> (serde_json::Value, String) {
        self.poo_with(args, &[])
    }

    fn poo_with(&self, args: &[&str], envs: &[(&str, String)]) -> (serde_json::Value, String) {
        let out = self.command()
            .args(args)
            .envs(envs.iter().map(|(k, v)| (k, v)))
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(out.status.success(), "poo {:?} failed: {}", args, stderr);
        (serde_json::from_slice(&out.stdout).unwrap_or(serde_json::Value::Null), stderr)
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_poo"));
        cmd
            .env("HOME", self.dir.join("home"))
            .env("TMPDIR", self.dir.join("tmp"))
            .env("POO_HOME", self.dir.join("poo"))
            .env("POO_NO_UPDATE_CHECK", "1")
            .env("POO_NO_TELEMETRY", "1")
            .env("POO_CLEAN_ONLY_UNDER", self.dir.join("home"))
            .env("POO_TRACE", "1")
            .env("NO_COLOR", "1")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_STATE_HOME")
            .env_remove("POO_CONFIG_DIR")
            .env_remove("POO_STATE_DIR");
        cmd
    }

    /// Scans (incrementally unless `full`) and returns item path -> MB under the test root.
    fn items(&self, full: bool) -> (BTreeMap<String, u64>, bool) {
        let (_, stderr) = if full { self.poo(&["scan", "--full", "--json"]) } else { self.poo(&["scan", "--json"]) };
        // Only incremental scans replay the journal; a fallback says why it walked.
        let incremental = stderr.contains("ms  replay") && !stderr.contains("full walk:");
        let (v, _) = self.poo(&["ls", "-n", "0", "--json"]);
        let root = self.root().to_string_lossy().to_string();
        let mut m = BTreeMap::new();
        for i in v["items"].as_array().unwrap() {
            let p = i["path"].as_str().unwrap();
            if let Some(rel) = p.strip_prefix(&root) {
                let kind = i["action"]["kind"].as_str().unwrap_or("");
                m.insert(format!("{} {}", rel, kind), i["bytes"].as_u64().unwrap() / 1_000_000);
            }
        }
        (m, incremental)
    }
}

impl Env {
    fn hint_fixture(name: &str, enabled: bool) -> Self {
        Self::hint_fixture_with_providers(name, enabled, &["hint.declared"])
    }

    fn hint_fixture_with_providers(name: &str, enabled: bool, providers: &[&str]) -> Self {
        let env = Self::new(name);
        let cat = poo::catalog::load(&poo::config::Config::default());
        let off: Vec<_> = cat.rules.iter().filter(|r| {
            (r.kind == RuleKind::Path && r.id != "system.xdg-cache")
                || (r.kind == RuleKind::Provider && !providers.contains(&r.id.as_str()))
        }).map(|r| r.id.as_str()).collect();
        fs::write(env.config(), format!(
            "roots = [{:?}]\ndisabled_rules = {off:?}\n[scan]\nmin_item_bytes = 1\nhot_minutes = 0\npr_lookup = false\n[hints]\nenabled = {enabled}\n[hooks]\nnotify = false\n",
            env.root().to_string_lossy(),
        )).unwrap();
        env
    }

    fn config(&self) -> PathBuf {
        self.dir.join("poo/config/config.toml")
    }

    fn report_path(&self) -> PathBuf {
        self.dir.join("poo/state/report.json")
    }

    fn report(&self) -> Value {
        serde_json::from_slice(&fs::read(self.report_path()).unwrap()).unwrap()
    }

    fn scan(&self, full: bool) -> String {
        let args = if full { &["scan", "--json", "--full"][..] } else { &["scan", "--json"][..] };
        self.poo(args).1
    }

    fn register(&self, path: &Path) {
        let registry = self.dir.join("poo/config/hints");
        fs::create_dir_all(&registry).unwrap();
        fs::write(registry.join(format!("{}.json", path.file_name().unwrap().to_string_lossy())), json!({"path": path}).to_string()).unwrap();
    }
}

fn item<'a>(report: &'a Value, path: &Path) -> Option<&'a Value> {
    report["items"].as_array().unwrap().iter().find(|i| i["path"] == json!(path))
}

fn assert_incremental(trace: &str) {
    assert!(trace.contains("ms  replay") && !trace.contains("full walk:"), "{trace}");
}

fn node_modules(project: &Path) -> PathBuf {
    let modules = project.join("node_modules");
    write_mb(&modules.join("blob"), 1);
    fs::write(project.join("package.json"), "{}").unwrap();
    modules
}

fn indexed_ignored_folder(env: &Env) -> (PathBuf, PathBuf) {
    let repo = env.root().join("repo");
    init_repo(&repo);
    fs::write(repo.join(".gitignore"), "ignored/\n").unwrap();
    let mods = env.dir.join("poo/config/mods");
    fs::create_dir_all(&mods).unwrap();
    fs::write(
        mods.join("ignored.toml"),
        "[[rule]]\nid = \"git.ignored\"\nparams.min_bytes = 1\n",
    )
    .unwrap();
    let parent = repo.join("ignored");
    let child = parent.join("child");
    write_mb(&parent.join("blob"), 1);
    write_mb(&child.join("blob"), 1);
    env.scan(true);
    let report = env.report();
    assert_eq!(item(&report, &parent).unwrap()["rule"], "git.ignored");
    assert!(item(&report, &parent).unwrap()["report_only"].is_null());
    assert!(item(&report, &child).is_none());
    (parent, child)
}

#[test]
fn new_folder_hint_inside_indexed_ignored_output_protects_the_parent() {
    let env = Env::hint_fixture_with_providers("hint-in-indexed-ignored", false, &["hint.declared", "git.ignored"]);
    let (parent, child) = indexed_ignored_folder(&env);
    fs::write(child.join(".poo.json"), "{}").unwrap();
    settle();
    let trace = env.scan(false);
    let report = env.report();
    assert_eq!(item(&report, &parent).unwrap()["report_only"], true, "{trace}");
    assert_eq!(item(&report, &child).unwrap()["rule"], "hint.folder");
    assert_eq!(item(&report, &child).unwrap()["report_only"], true);
    assert!(trace.contains("full walk:"), "{trace}");

    fs::remove_file(child.join(".poo.json")).unwrap();
    settle();
    let trace = env.scan(false);
    let report = env.report();
    assert!(item(&report, &child).is_none());
    assert!(item(&report, &parent).unwrap()["report_only"].is_null());
    assert!(trace.contains("full walk:"), "{trace}");
}

#[test]
fn moving_a_subtree_with_a_hint_into_indexed_output_protects_the_parent() {
    let env = Env::hint_fixture_with_providers("moved-hint", false, &["hint.declared", "git.ignored"]);
    let (parent, child) = indexed_ignored_folder(&env);
    let staged = env.dir.join("staged");
    let hinted = staged.join("nested");
    write_mb(&hinted.join("blob"), 1);
    fs::write(hinted.join(".poo.json"), "{}").unwrap();
    settle();

    fs::rename(staged, child.join("moved")).unwrap();
    settle();
    let trace = env.scan(false);
    let report = env.report();
    assert_eq!(item(&report, &parent).unwrap()["report_only"], true, "{trace}");
    assert_eq!(item(&report, &child.join("moved/nested")).unwrap()["rule"], "hint.folder");
}

#[test]
fn registration_inside_indexed_ignored_output_remeasures_the_parent() {
    let env = Env::hint_fixture_with_providers("registry-in-indexed-ignored", false, &["hint.declared", "git.ignored"]);
    let (parent, child) = indexed_ignored_folder(&env);
    env.register(&child);
    let trace = env.scan(false);
    let report = env.report();
    env.scan(true);
    let full = env.report();
    let parent_bytes = &item(&full, &parent).unwrap()["bytes"];
    assert_eq!(item(&report, &parent).unwrap()["bytes"], *parent_bytes);
    assert_eq!(item(&report, &child).unwrap()["report_only"], true);
    assert!(trace.contains("full walk:"), "{trace}");

    fs::remove_dir_all(&child).unwrap();
    settle();
    assert_incremental(&env.scan(false));
    assert!(item(&env.report(), &child).is_none());

    write_mb(&child.join("blob"), 1);
    settle();
    assert_incremental(&env.scan(false));
    let report = env.report();
    assert_eq!(item(&report, &parent).unwrap()["bytes"], *parent_bytes);
    assert_eq!(item(&report, &child).unwrap()["report_only"], true);
}

#[test]
fn editing_hint_fields_forces_a_full_walk() {
    let env = Env::hint_fixture("edit-hint-fields", false);
    let folder = env.root().join("folder");
    let registered = env.root().join("registered");
    for path in [&folder, &registered] {
        write_mb(&path.join("blob"), 1);
    }
    let hint = folder.join(".poo.json");
    fs::write(&hint, "{}").unwrap();
    env.register(&registered);
    settle();
    env.scan(true);

    fs::write(&hint, r#"{"cost":"data"}"#).unwrap();
    settle();
    let folder_trace = env.scan(false);
    fs::write(
        env.dir.join("poo/config/hints/registered.json"),
        json!({"path": registered, "cost": "data"}).to_string(),
    )
    .unwrap();
    let registry_trace = env.scan(false);
    let report = env.report();
    assert!(folder_trace.contains("full walk:") && registry_trace.contains("full walk:"),
        "folder edit: {folder_trace}\nregistry edit: {registry_trace}");
    assert_eq!(item(&report, &folder).unwrap()["cost"], "data");
    assert_eq!(item(&report, &registered).unwrap()["cost"], "data");
}

#[test]
fn registered_output_churn_stays_incremental() {
    for enabled in [true, false] {
        let env = Env::hint_fixture(&format!("registry-churn-{enabled}"), enabled);
        let output = env.root().join("registered");
        write_mb(&output.join("blob"), 1);
        env.register(&output);
        env.scan(true);
        assert_eq!(item(&env.report(), &output).unwrap()["report_only"] == true, !enabled);

        fs::remove_dir_all(&output).unwrap();
        settle();
        assert_incremental(&env.scan(false));
        assert!(item(&env.report(), &output).is_none());

        write_mb(&output.join("blob"), 1);
        settle();
        assert_incremental(&env.scan(false));
        assert_eq!(item(&env.report(), &output).unwrap()["report_only"] == true, !enabled);
    }
}

#[test]
fn new_registry_entry_rewalks_an_indexed_descendant() {
    for enabled in [true, false] {
        let env = Env::hint_fixture(&format!("registry-overlap-{enabled}"), enabled);
        let output = env.root().join("registered");
        let modules = node_modules(&output.join("project"));
        env.scan(true);
        assert!(item(&env.report(), &modules).is_some());

        env.register(&output);
        env.scan(false);
        let report = env.report();
        assert!(item(&report, &modules).is_none());
        assert_eq!(item(&report, &output).unwrap()["report_only"] == true, !enabled);
        assert_incremental(&env.scan(false));
    }
}

#[test]
fn incremental_registry_removal_reveals_descendants() {
    for enabled in [false, true] {
        let env = Env::hint_fixture(&format!("registry-removal-{enabled}"), enabled);
        let output = env.root().join("registered");
        let modules = node_modules(&output.join("project"));
        env.register(&output);
        env.scan(true);
        assert!(item(&env.report(), &modules).is_none());

        fs::remove_file(env.dir.join("poo/config/hints/registered.json")).unwrap();
        env.scan(false);
        let replayed = env.report();
        env.scan(true);
        assert!(item(&replayed, &output).is_none(), "{replayed}");
        assert_eq!(item(&replayed, &modules).unwrap()["rule"], "node.modules");
        assert_eq!(item(&replayed, &modules), item(&env.report(), &modules));
    }
}

fn project_kind<'a>(report: &'a Value, path: &Path) -> Option<&'a str> {
    report["projects"].as_array().unwrap().iter()
        .find(|p| p["path"] == json!(path))
        .and_then(|p| p["kind"].as_str())
}

fn assert_checkout_transition(env: &Env, output: &Path, modules: &Path, checkout: bool) {
    settle();
    env.scan(false);
    let updated = env.report();
    env.scan(true);
    let full = env.report();
    assert_eq!(project_kind(&full, output), checkout.then_some("repo"));
    assert_eq!(project_kind(&updated, output), project_kind(&full, output));
    assert_eq!(item(&full, output).is_none(), checkout);
    assert_eq!(item(&full, modules).is_some(), checkout);
    assert_eq!(item(&updated, output), item(&full, output));
    assert_eq!(item(&updated, modules), item(&full, modules));
}

#[test]
fn incremental_registered_folder_becomes_checkout() {
    let env = Env::hint_fixture("registered-becomes-checkout", true);
    let output = env.root().join("registered");
    let modules = node_modules(&output);
    env.register(&output);
    env.scan(true);
    assert_eq!(item(&env.report(), &output).unwrap()["rule"], "hint.declared");

    fs::create_dir(output.join(".git")).unwrap();
    assert_checkout_transition(&env, &output, &modules, true);
}

#[test]
fn incremental_checkout_becomes_registered_folder_again() {
    let env = Env::hint_fixture("checkout-becomes-registered", false);
    let output = env.root().join("registered");
    let modules = node_modules(&output);
    env.register(&output);
    fs::create_dir(output.join(".git")).unwrap();
    env.scan(true);
    assert_eq!(project_kind(&env.report(), &output), Some("repo"));

    fs::remove_dir(output.join(".git")).unwrap();
    assert_checkout_transition(&env, &output, &modules, false);
}

#[test]
fn incremental_folder_hint_becomes_checkout() {
    let env = Env::hint_fixture("folder-hint-becomes-checkout", false);
    let output = env.root().join("hinted");
    let modules = node_modules(&output.join("app"));
    fs::write(output.join(".poo.json"), "{}").unwrap();
    env.scan(true);
    assert_eq!(item(&env.report(), &output).unwrap()["rule"], "hint.folder");

    fs::create_dir(output.join(".git")).unwrap();
    assert_checkout_transition(&env, &output, &modules, true);
}

#[test]
fn incremental_folder_hint_stops_matching_when_package_marker_appears() {
    let env = Env::hint_fixture("folder-hint-loses-match", true);
    let output = env.root().join("hinted");
    let modules = node_modules(&output.join("app"));
    fs::write(output.join(".poo.json"), "{}").unwrap();
    env.scan(true);
    assert_eq!(item(&env.report(), &output).unwrap()["rule"], "hint.folder");
    assert!(item(&env.report(), &modules).is_none());

    fs::write(output.join("package.json"), "{}").unwrap();
    settle();
    env.scan(false);
    let updated = env.report();
    env.scan(true);
    let full = env.report();
    assert!(item(&full, &output).is_none());
    assert_eq!(item(&full, &modules).unwrap()["rule"], "node.modules");
    assert_eq!(item(&updated, &output), item(&full, &output));
    assert_eq!(item(&updated, &modules), item(&full, &modules));
}

#[test]
fn incremental_checkout_marker_reclassifies_the_hinted_items_parent() {
    let env = Env::hint_fixture("checkout-above-folder-hint", true);
    let project = env.root().join("project");
    let output = project.join("hinted");
    write_mb(&output.join("blob"), 1);
    fs::write(output.join(".poo.json"), "{}").unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    env.scan(true);
    assert_eq!(project_kind(&env.report(), &project), Some("folder"));
    assert_eq!(item(&env.report(), &output).unwrap()["rule"], "hint.folder");

    fs::write(project.join(".git"), "gitdir: absent\n").unwrap();
    settle();
    env.scan(false);
    let updated = env.report();
    env.scan(true);
    let full = env.report();
    assert_eq!(project_kind(&full, &project), Some("orphan"));
    assert_eq!(project_kind(&updated, &project), project_kind(&full, &project));
    assert_eq!(item(&updated, &output), item(&full, &output));
}

#[test]
fn incremental_dropped_checkout_output_reveals_descendants() {
    let env = Env::hint_fixture("dropped-checkout-output", true);
    let repo = env.root().join("repo");
    init_repo(&repo);
    let output = repo.join("declared");
    write_mb(&output.join("blob"), 1);
    fs::write(repo.join(".git/poo.json"), r#"{"outputs":["declared"]}"#).unwrap();
    env.scan(true);
    assert_eq!(item(&env.report(), &output).unwrap()["rule"], "hint.declared");

    let modules = node_modules(&output.join("app"));
    git(&repo, &["add", "declared/blob"]);
    settle();
    env.scan(false);
    let updated = env.report();
    env.scan(true);
    let full = env.report();
    assert!(item(&full, &output).is_none());
    assert_eq!(item(&full, &modules).unwrap()["rule"], "node.modules");
    assert_eq!(item(&updated, &output), item(&full, &output));
    assert_eq!(item(&updated, &modules), item(&full, &modules));
}

#[test]
fn incremental_folder_hint_changes_match_a_full_scan() {
    for enabled in [false, true] {
        let env = Env::hint_fixture(&format!("indexed-folder-hint-{enabled}"), enabled);
        check_incremental_folder_hint_changes(&env, enabled);
    }
}

fn check_incremental_folder_hint_changes(env: &Env, enabled: bool) {
    let output = env.root().join("output");
    let modules = node_modules(&output.join("app"));
    env.scan(true);
    assert!(item(&env.report(), &modules).is_some());

    let hint = output.join(".poo.json");
    fs::write(&hint, "{}").unwrap();
    settle();
    env.scan(false);
    let added = env.report();
    env.scan(true);
    assert!(item(&added, &modules).is_none(), "{added}");
    assert_eq!(item(&added, &output).unwrap()["report_only"] == true, !enabled);
    assert_eq!(item(&added, &output), item(&env.report(), &output));

    fs::remove_file(hint).unwrap();
    settle();
    env.scan(false);
    let removed = env.report();
    env.scan(true);
    assert!(item(&removed, &output).is_none(), "{removed}");
    assert_eq!(item(&removed, &modules).unwrap()["rule"], "node.modules");
    assert_eq!(item(&removed, &modules), item(&env.report(), &modules));
}

#[test]
fn incremental_walk_skips_changed_folders_inside_existing_hints() {
    let env = Env::hint_fixture("inside-folder-hint", false);
    let output = env.root().join("output");
    let hidden_project = output.join("app");
    let visible_project = env.root().join("app");
    for dir in [&hidden_project, &visible_project] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(output.join(".poo.json"), "{}").unwrap();
    env.scan(true);

    let hidden = node_modules(&hidden_project);
    let visible = node_modules(&visible_project);
    settle();
    assert_incremental(&env.scan(false));
    let report = env.report();
    assert!(item(&report, &visible).is_some());
    assert!(item(&report, &hidden).is_none(), "replay entered a hinted folder");
    assert_eq!(item(&report, &output).unwrap()["report_only"], true);
}

#[test]
fn adding_a_hint_forces_a_full_walk_with_normal_rule_order() {
    let env = Env::hint_fixture("shallow-hint", false);
    let mods = env.dir.join("poo/config/mods");
    fs::create_dir_all(&mods).unwrap();
    fs::write(mods.join("fallback.toml"), r#"
[[rule]]
id = "test.output"
name = "Fallback output"
kind = "artifact"
bucket = "build"
names = ["hidden", "visible"]
tags = ["fallback"]
cost = "rebuild"
"#).unwrap();
    env.scan(true);

    let hidden = env.root().join("hidden");
    let visible = env.root().join("visible");
    for dir in [&hidden, &visible] {
        write_mb(&dir.join("blob"), 1);
    }
    fs::write(hidden.join(".poo.json"), "{}").unwrap();
    settle();
    let trace = env.scan(false);
    assert!(trace.contains("full walk:"), "{trace}");
    let report = env.report();
    assert_eq!(item(&report, &visible).unwrap()["rule"], "test.output");
    assert_eq!(item(&report, &hidden).unwrap()["rule"], "hint.folder");
    assert_eq!(item(&report, &hidden).unwrap()["report_only"], true);
}

fn init_repo(repo: &Path) {
    fs::create_dir_all(repo).unwrap();
    git(repo, &["init", "-q", "-b", "main"]);
    git(repo, &["-c", "commit.gpgsign=false", "commit", "-qm", "init", "--allow-empty"]);
}

fn add_worktree(repo: &Path, worktree: &Path) {
    git(repo, &["worktree", "add", "-q", "--detach", worktree.to_str().unwrap()]);
}

#[test]
fn extra_worktree_walk_keeps_hints_on_discovery() {
    let env = Env::hint_fixture("extra-worktree-hint", false);
    let repo = env.root().join("repo");
    init_repo(&repo);
    let output = env.dir.join("home/output");
    fs::create_dir(&output).unwrap();
    fs::write(output.join(".poo.json"), "{}").unwrap();
    let hidden = output.join("worktree");
    let visible = env.dir.join("home/worktree");
    for wt in [&hidden, &visible] {
        add_worktree(&repo, wt);
        node_modules(wt);
    }
    env.scan(true);
    let report = env.report();
    assert!(item(&report, &visible.join("node_modules")).is_some());
    assert_eq!(item(&report, &hidden.join("node_modules")).unwrap()["rule"], "node.modules");
}

#[test]
fn new_registry_child_makes_a_cache_container_report_only() {
    let env = Env::hint_fixture("cache-candidates", false);
    let cache = env.dir.join("home/.cache/tool");
    let output = cache.join("registered");
    let visible = env.dir.join("home/.cache/other");
    for dir in [&output, &visible] {
        write_mb(&dir.join("blob"), 1);
    }
    write_mb(&cache.join("own-blob"), 1);
    env.scan(true);
    assert!(item(&env.report(), &cache).is_some());

    env.register(&output);
    let trace = env.scan(false);
    assert!(trace.contains("full walk:"), "{trace}");
    let report = env.report();
    assert!(item(&report, &visible).is_some());
    assert_eq!(item(&report, &cache).unwrap()["report_only"], true);
    assert_eq!(item(&report, &output).unwrap()["report_only"], true);
}

#[test]
fn incremental_path_candidates_do_not_split_registered_output() {
    let env = Env::hint_fixture("registered-cache-child", true);
    let cache = env.dir.join("home/.cache/registered");
    write_mb(&cache.join("blob"), 1);
    env.register(&cache);
    env.scan(true);
    assert_eq!(item(&env.report(), &cache).unwrap()["rule"], "hint.declared");

    let modules = node_modules(&cache.join("app"));
    settle();
    assert_incremental(&env.scan(false));
    let report = env.report();
    assert_eq!(item(&report, &cache).unwrap()["rule"], "hint.declared");
    assert!(item(&report, &modules).is_none(), "path rule split a registered output");
}

#[test]
fn hook_keeps_the_report_from_a_different_hints_setting() {
    let env = Env::hint_fixture("hook-current-report", true);
    let repo = env.root().join("repo");
    let worktree = env.dir.join("home/worktree");
    init_repo(&repo);
    add_worktree(&repo, &worktree);
    let modules = node_modules(&worktree);
    env.scan(true);
    assert!(item(&env.report(), &modules).is_some());
    let old = fs::read(env.report_path()).unwrap();

    let config = fs::read_to_string(env.config()).unwrap().replace("enabled = true", "enabled = false");
    fs::write(env.config(), config).unwrap();
    env.poo(&["hook", "agent-done", "--agent", "claude", "--cwd", worktree.to_str().unwrap(), "--detached"]);
    let log = fs::read_to_string(env.dir.join("poo/state/hooks.log")).unwrap_or_default();
    assert!(!modules.exists(), "hook did not clean the fixture: {log}");
    assert!(fs::read(env.report_path()).unwrap() == old, "hook rewrote a report from the previous hints setting");
}

#[test]
fn force_hook_keeps_declared_output_and_cleans_ordinary_output() {
    let env = Env::hint_fixture("hook-declared-output", false);
    let repo = env.root().join("repo");
    let worktree = env.dir.join("home/worktree");
    init_repo(&repo);
    add_worktree(&repo, &worktree);
    let declared = node_modules(&worktree.join("declared"));
    let ordinary = node_modules(&worktree.join("ordinary"));
    fs::write(repo.join(".git/worktrees/worktree/poo.json"), r#"{"outputs":["declared/node_modules"]}"#).unwrap();
    env.poo(&["hook", "agent-done", "--agent", "claude", "--cwd", worktree.to_str().unwrap(), "--detached"]);
    let log = fs::read_to_string(env.dir.join("poo/state/hooks.log")).unwrap_or_default();
    assert!(!ordinary.exists(), "hook did not clean ordinary output: {log}");
    assert!(declared.exists(), "hook deleted declared output: {log}");
}

#[test]
fn tui_reloads_a_report_after_the_hints_setting_changes() {
    let env = Env::hint_fixture("tui-hints-toggle", true);
    let output = env.root().join("output");
    write_mb(&output.join("blob"), 1);
    fs::write(output.join(".poo.json"), "{}").unwrap();
    env.scan(true);
    assert!(item(&env.report(), &output).is_some());

    let tty_log = env.dir.join("tui.log");
    let cli = env.command();
    let mut command = Command::new("/usr/bin/script");
    for (key, value) in cli.get_envs() {
        match value {
            Some(value) => { command.env(key, value); }
            None => { command.env_remove(key); }
        }
    }
    let mut tui = command.args(["-Fq", tty_log.to_str().unwrap(), env!("CARGO_BIN_EXE_poo"), "ui"])
        .env("TERM", "xterm-256color")
        .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().unwrap();
    let mut send = |keys| tui.stdin.as_mut().unwrap().write_all(keys);
    let wait_until = |ready: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !ready() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(25));
        }
        ready()
    };
    let opened = wait_until(&|| fs::read_to_string(&tty_log).is_ok_and(|s| s.contains("\u{1b}[?1049h")));
    let config = fs::read_to_string(env.config()).unwrap().replace("enabled = true", "enabled = false");
    fs::write(env.config(), config).unwrap();
    let reloaded = opened && send(b"r").is_ok() && wait_until(&|| env.report()["hints_enabled"] == false);
    let _ = send(b"q");
    let start = Instant::now();
    while tui.try_wait().unwrap().is_none() && start.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = tui.kill();
    let _ = tui.wait();
    assert!(opened, "TUI did not start: {:?}", fs::read_to_string(tty_log));
    assert!(reloaded, "TUI reused the old report");
    assert_eq!(item(&env.report(), &output).unwrap()["report_only"], true);
}

#[test]
fn hints_off_worktree_status_done_does_not_shorten_waits() {
    let env = Env::hint_fixture("checkout-done", false);
    let repo = env.root().join("repo");
    let worktree = env.root().join("worktree");
    init_repo(&repo);
    add_worktree(&repo, &worktree);
    let modules = node_modules(&worktree);
    env.scan(true);
    let before = env.report();
    let checkout = repo.join(".git/worktrees/worktree/poo.json");
    fs::write(&checkout, r#"{"status":"done","outputs":["declared"]}"#).unwrap();
    env.scan(true);
    let after = env.report();
    assert_eq!(item(&after, &modules).unwrap()["tier"], item(&before, &modules).unwrap()["tier"]);
    let explained = env.poo(&["rules", "explain", worktree.to_str().unwrap(), "--json"]).0;
    assert!(explained["hints"]["checkout"]["status"].is_null());
    assert_eq!(explained["hints"]["checkout"]["outputs"][0]["path"], json!(worktree.join("declared")));

    // Turning hints on gives the same checkout a shorter wait.
    let config = fs::read_to_string(env.config()).unwrap().replace("enabled = false", "enabled = true");
    fs::write(env.config(), config).unwrap();
    env.scan(true);
    let report = env.report();
    let with_done = item(&report, &modules).unwrap();
    assert_ne!(with_done["tier"], item(&before, &modules).unwrap()["tier"]);
    assert!(with_done["reasons"].as_array().unwrap().iter()
        .any(|r| r.as_str().unwrap().contains("marked the task done")));
}

struct Watch {
    child: Child,
    events: mpsc::Receiver<Value>,
}

impl Watch {
    fn start(env: &Env) -> Self {
        let mut child = env.command().args(["watch", "--debounce", "0.2", "--every", "1800", "--json"])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, events) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let event = serde_json::from_str(&line.unwrap()).unwrap();
                if tx.send(event).is_err() {
                    break;
                }
            }
        });
        Self { child, events }
    }

    fn wait_for(&self, kind: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let event = self.events.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|e| panic!("watch did not emit {kind}: {e}"));
            if event["event"] == kind {
                return event;
            }
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn watch_reloads_a_same_size_same_mtime_config() {
    let env = Env::hint_fixture("watch-config-content", true);
    let output = env.root().join("output");
    write_mb(&output.join("blob"), 1);
    fs::write(output.join(".poo.json"), "{}").unwrap();
    let config = env.config();
    let before = fs::read_to_string(&config).unwrap().replace("enabled = true\n", "enabled = true \n");
    fs::write(&config, &before).unwrap();
    let watch = Watch::start(&env);
    watch.wait_for("report");
    assert!(item(&env.report(), &output).is_some());

    let modified = fs::metadata(&config).unwrap().modified().unwrap();
    let replacement = config.with_extension("next");
    fs::write(&replacement, before.replace("enabled = true ", "enabled = false")).unwrap();
    fs::File::options().write(true).open(&replacement).unwrap().set_modified(modified).unwrap();
    fs::rename(&replacement, &config).unwrap();
    let after = fs::metadata(&config).unwrap();
    assert_eq!(after.len(), before.len() as u64);
    assert_eq!(after.modified().unwrap(), modified);
    watch.wait_for("report");
    let report = env.report();
    assert_eq!(report["hints_enabled"], false);
    assert_eq!(item(&report, &output).unwrap()["report_only"], true);
}

#[test]
fn watch_keeps_scanning_with_the_last_valid_config() {
    let env = Env::hint_fixture("watch-invalid-config", true);
    let project = env.root().join("app");
    fs::create_dir_all(&project).unwrap();
    let watch = Watch::start(&env);
    watch.wait_for("report");
    fs::write(env.config(), "[hints\nenabled = false").unwrap();
    let error = watch.wait_for("error");
    assert!(error["message"].as_str().unwrap().contains("config.toml"), "{error}");

    let modules = node_modules(&project);
    watch.wait_for("report");
    let report = env.report();
    assert_eq!(report["hints_enabled"], true);
    assert!(item(&report, &modules).is_some(), "watch missed output while the config was invalid");
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn write_mb(p: &Path, mb: usize) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let data: Vec<u8> = (0..mb * 1_000_000).map(|i| (i * 7 + 3) as u8).collect();
    std::fs::write(p, data).unwrap();
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(["-c", "user.email=t@t", "-c", "user.name=t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {:?}", args);
}

/// Lets the file-change journal record the last change before poo replays it.
fn settle() {
    std::thread::sleep(std::time::Duration::from_millis(1200));
}

#[test]
fn incremental_scans_match_full_scans() {
    let env = Env::new("match");
    let root = env.root();
    let p1 = root.join("app");
    std::fs::create_dir_all(&p1).unwrap();
    std::fs::write(p1.join("Cargo.toml"), "[package]\nname = \"app\"\n").unwrap();
    std::fs::write(p1.join("main.rs"), "fn main() {}\n").unwrap();
    git(&p1, &["init", "-q"]);
    git(&p1, &["add", "."]);
    git(&p1, &["commit", "-qm", "init"]);
    write_mb(&p1.join("target/debug/a.bin"), 3);
    std::fs::write(p1.join("package.json"), "{}").unwrap();
    write_mb(&p1.join("node_modules/x/b.bin"), 2);

    let (full, _) = env.items(true);
    assert_eq!(full.get("/app/target delete"), Some(&3), "{:?}", full);

    // Nothing changed.
    let (inc, was_inc) = env.items(false);
    assert!(was_inc, "expected an incremental scan");
    assert_eq!(inc, full);

    // Growth deep inside a build folder, a new project, a deleted folder, a new worktree.
    write_mb(&p1.join("target/debug/deps/c.bin"), 4);
    let p2 = root.join("other");
    std::fs::create_dir_all(&p2).unwrap();
    std::fs::write(p2.join("Cargo.toml"), "[package]\n").unwrap();
    git(&p2, &["init", "-q"]);
    write_mb(&p2.join("target/release/x.bin"), 5);
    std::fs::remove_dir_all(p1.join("node_modules")).unwrap();
    git(&p1, &["worktree", "add", "-q", root.join("app-wt").to_str().unwrap(), "-b", "feat"]);
    write_mb(&root.join("app-wt/target/debug/w.bin"), 6);
    settle();
    let (inc, was_inc) = env.items(false);
    assert!(was_inc, "expected an incremental scan");
    assert_eq!(inc.get("/app/target delete"), Some(&7), "{:?}", inc);
    assert_eq!(inc.get("/other/target delete"), Some(&5), "{:?}", inc);
    assert_eq!(inc.get("/app-wt/target delete"), Some(&6), "{:?}", inc);
    assert!(!inc.keys().any(|k| k.contains("node_modules")), "{:?}", inc);

    // Shrink and remove the worktree.
    std::fs::remove_file(p1.join("target/debug/deps/c.bin")).unwrap();
    git(&p1, &["worktree", "remove", "--force", root.join("app-wt").to_str().unwrap()]);
    settle();
    let (inc, _) = env.items(false);
    let (full, _) = env.items(true);
    assert_eq!(inc, full);
    assert_eq!(full.get("/app/target delete"), Some(&3), "{:?}", full);
}

#[test]
fn removing_a_subfolder_is_not_use() {
    let env = Env::new("age");
    let p = env.root().join("lib");
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(p.join("Cargo.toml"), "[package]\n").unwrap();
    git(&p, &["init", "-q"]);
    let f = p.join("target/debug/old.bin");
    write_mb(&f, 3);
    let month_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(30 * 86400);
    std::fs::File::options().write(true).open(&f).unwrap().set_modified(month_ago).unwrap();

    let age = |env: &Env, full: bool| -> i64 {
        let _ = env.items(full);
        let (v, _) = env.poo(&["ls", "-n", "0", "--json"]);
        let item = v["items"].as_array().unwrap().iter().find(|i| i["path"].as_str().unwrap().ends_with("/lib/target")).cloned().expect("target item");
        poo::util::now() - item["last_used"].as_i64().unwrap_or(0)
    };
    assert!(age(&env, true) > 29 * 86400);
    // Something adds and removes a folder inside, without touching any file.
    std::fs::create_dir_all(p.join("target/debug/tmp-x")).unwrap();
    std::fs::remove_dir(p.join("target/debug/tmp-x")).unwrap();
    settle();
    assert!(age(&env, false) > 29 * 86400, "a removed folder must not count as use");
    assert!(age(&env, true) > 29 * 86400, "full scans agree");
}

/// Slow providers (here two exec rules that take a second each) run at the same time, in
/// full walks and in incremental refreshes, and their items land in the report.
#[test]
fn slow_providers_run_at_once() {
    let env = Env::new("slow");
    let log = env.dir.join("slow.log");
    let mut mod_toml = String::new();
    for name in ["a", "b"] {
        let item = env.dir.join(format!("home/slow-{name}"));
        write_mb(&item.join("f.bin"), 2);
        mod_toml.push_str(&format!(
            "[[rule]]\nid = \"slow.{name}\"\nname = \"Slow {name}\"\nbucket = \"caches\"\nkind = \"provider\"\nprovider = \"exec\"\ncost = \"none\"\nparams.command = [\"/bin/sh\", \"-c\", '''echo start {name} >> {log:?}; sleep 1; echo end {name} >> {log:?}; printf '{{\"items\":[{{\"path\":\"{item}\"}}]}}' ''']\n\n",
            log = log.to_string_lossy(),
            item = item.to_string_lossy(),
        ));
    }
    std::fs::create_dir_all(env.dir.join("poo/config/mods")).unwrap();
    std::fs::write(env.dir.join("poo/config/mods/slow.toml"), mod_toml).unwrap();
    // Both started before either ended.
    let overlapped = || {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        std::fs::remove_file(&log).ok();
        lines.len() == 4 && lines[0].starts_with("start") && lines[1].starts_with("start")
    };
    let items = |env: &Env| -> Vec<String> {
        let (v, _) = env.poo(&["ls", "-n", "0", "--json"]);
        v["items"].as_array().unwrap().iter().filter(|i| i["rule"].as_str().unwrap_or("").starts_with("slow.")).map(|i| i["rule"].as_str().unwrap().to_string()).collect()
    };

    let _ = env.items(true);
    assert!(overlapped(), "full walk ran slow providers one after another");
    assert_eq!(items(&env).len(), 2);

    // Due for a refresh: the incremental scan asks them again, at once.
    let index = env.dir.join("poo/state/index.json");
    let mut idx: serde_json::Value = serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
    idx["slow_at"] = 0.into();
    std::fs::write(&index, idx.to_string()).unwrap();
    let (_, stderr) = env.poo(&["scan", "--json"]);
    assert!(stderr.contains("slow: slow.a answered") && stderr.contains("slow: slow.b answered"), "{}", stderr);
    assert!(overlapped(), "incremental refresh ran slow providers one after another");
    assert_eq!(items(&env).len(), 2);
}

/// `brew cleanup -n` is the slowest provider. Its answer only changes with what is installed,
/// so a refresh skips it while Cellar and Caskroom look the same.
#[test]
fn homebrew_is_asked_again_only_when_installs_change() {
    use std::os::unix::fs::PermissionsExt;
    let env = Env::new("brew");
    let prefix = env.dir.join("brew");
    let calls = env.dir.join("brew-calls");
    for d in ["bin", "Cellar/wget/1.0", "Caskroom"] {
        std::fs::create_dir_all(prefix.join(d)).unwrap();
    }
    let brew = prefix.join("bin/brew");
    std::fs::write(&brew, format!("#!/bin/sh\necho x >> {:?}\necho 'Would remove: {}/Cellar/wget/0.9 (3 files, 5MB)'\n", calls.to_string_lossy(), prefix.to_string_lossy())).unwrap();
    std::fs::set_permissions(&brew, std::fs::Permissions::from_mode(0o755)).unwrap();
    // Turn the Homebrew rule back on (the sandbox turns providers off).
    let cfg = env.dir.join("poo/config/config.toml");
    let text = std::fs::read_to_string(&cfg).unwrap().replace("\"system.homebrew-old\", ", "").replace(", \"system.homebrew-old\"", "");
    std::fs::write(&cfg, text).unwrap();
    let path = vec![("PATH", format!("{}:{}", prefix.join("bin").display(), std::env::var("PATH").unwrap_or_default()))];
    let n = || std::fs::read_to_string(&calls).map_or(0, |s| s.lines().count());
    let refresh = || {
        let index = env.dir.join("poo/state/index.json");
        let mut idx: serde_json::Value = serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
        idx["slow_at"] = 0.into();
        std::fs::write(&index, idx.to_string()).unwrap();
        let (_, stderr) = env.poo_with(&["scan", "--json"], &path);
        assert!(stderr.contains("ms  replay"), "{}", stderr);
    };
    let has_item = || {
        let (v, _) = env.poo_with(&["ls", "-n", "0", "--json"], &path);
        v["items"].as_array().unwrap().iter().any(|i| i["rule"] == "system.homebrew-old")
    };

    env.poo_with(&["scan", "--full", "--json"], &path);
    assert_eq!(n(), 1);
    assert!(has_item());
    refresh();
    assert_eq!(n(), 1, "nothing installed changed, yet brew was asked");
    assert!(has_item(), "the last answer stands");
    std::fs::create_dir_all(prefix.join("Cellar/wget/1.1")).unwrap();
    refresh();
    assert_eq!(n(), 2, "a new version is installed: brew must be asked");
}

/// Two scans at once (the app and `poo watch`, a schedule tick) take turns: the second waits
/// for the first and serves its report instead of racing it on index.json.
#[test]
fn concurrent_scans_take_turns() {
    let env = Env::new("turns");
    write_mb(&env.root().join("lib/target/debug/a.bin"), 2);
    std::fs::write(env.root().join("lib/Cargo.toml"), "[package]\n").unwrap();
    // A slow provider keeps the first scan busy for a second.
    std::fs::create_dir_all(env.dir.join("poo/config/mods")).unwrap();
    std::fs::write(
        env.dir.join("poo/config/mods/slow.toml"),
        "[[rule]]\nid = \"slow.x\"\nname = \"Slow\"\nbucket = \"caches\"\nkind = \"provider\"\nprovider = \"exec\"\ncost = \"none\"\nparams.command = [\"/bin/sh\", \"-c\", \"sleep 1.5; echo '{\\\"items\\\":[]}'\"]\n",
    )
    .unwrap();
    let dir = env.dir.clone();
    let first = std::thread::spawn(move || {
        let env = Env { dir };
        let out = env.poo(&["scan", "--json"]);
        std::mem::forget(env);
        out
    });
    std::thread::sleep(std::time::Duration::from_millis(400));
    let (second, stderr) = env.poo(&["scan", "--json"]);
    let (first, first_err) = first.join().unwrap();
    assert!(stderr.contains("waited for another scan") && stderr.contains("reused the report"), "{}\n---\n{}", stderr, first_err);
    assert!(!stderr.contains("path candidates"), "the second scan walked anyway: {}", stderr);
    assert_eq!(first["scanned_at"], second["scanned_at"]);
}

/// Scans run from the app, a terminal and launchd differ in Full Disk Access. That flips the
/// rules gated on it, which must not throw away the index each time.
#[test]
fn full_disk_access_flapping_keeps_the_index() {
    let env = Env::new("fda");
    let p = env.root().join("lib");
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(p.join("Cargo.toml"), "[package]\n").unwrap();
    write_mb(&p.join("target/debug/a.bin"), 2);
    let (full, _) = env.items(true);
    let index = || -> serde_json::Value { serde_json::from_slice(&std::fs::read(env.dir.join("poo/state/index.json")).unwrap()).unwrap() };
    assert_eq!(index()["full_reason"], "full scan asked for");
    assert!(index()["parts"].as_object().is_some_and(|m| m.contains_key("enabled")));

    // A readable Safari folder is what Full Disk Access looks like to poo.
    let safari = env.dir.join("home/Library/Safari");
    std::fs::create_dir_all(&safari).unwrap();
    settle();
    let (inc, was_inc) = env.items(false);
    assert!(was_inc, "gaining Full Disk Access forced a full walk");
    assert_eq!(inc, full);
    std::fs::remove_dir_all(&safari).unwrap();
    settle();
    let (_, was_inc) = env.items(false);
    assert!(was_inc, "losing Full Disk Access forced a full walk");

    // A real settings change still walks, and says which part changed.
    let cfg = env.dir.join("poo/config/config.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, text.replace("[scan]\n", "[scan]\nexclude = [\"/nowhere\"]\n")).unwrap();
    let (_, stderr) = env.poo(&["scan", "--json"]);
    assert!(stderr.contains("full walk: settings changed: exclude"), "{}", stderr);
    assert_eq!(index()["full_reason"], "settings changed: exclude");
}
