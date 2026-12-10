//! Hints-off discovery and cleanup through the CLI.
#![cfg(unix)]

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Fixture {
    base: PathBuf,
    home: PathBuf,
    root: PathBuf,
    config: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let base = std::env::temp_dir().join(format!("poo-hints-{}-{name}", std::process::id()));
        let home = base.join("home");
        let root = home.join("dev");
        let config = base.join("poo/config/config.toml");
        for path in [&root, config.parent().unwrap(), &base.join("tmp")] {
            fs::create_dir_all(path).unwrap();
        }
        let base = base.canonicalize().unwrap();
        let fixture = Self {
            home: base.join("home"),
            root: base.join("home/dev"),
            config: base.join("poo/config/config.toml"),
            base,
        };
        fixture.configure(false, "");
        fixture
    }

    fn configure(&self, enabled: bool, scan: &str) {
        // Run the Git providers and hint discovery, with only the fixture's path rule.
        let rules = self.cli(&["rules", "ls"]);
        let off: Vec<_> = rules["rules"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["kind"] == "path" && r["id"] != "system.xdg-cache")
            .map(|r| r["id"].as_str().unwrap())
            .collect();
        fs::write(
            &self.config,
            format!(
                "roots = [\"~/dev\"]\ndisabled_rules = {off:?}\n[scan]\nmin_item_bytes = 1\nhot_minutes = 0\npr_lookup = false\n{scan}\n[hints]\nenabled = {enabled}\n"
            ),
        )
        .unwrap();
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_poo"));
        cmd.env("HOME", &self.home)
            .env("POO_HOME", self.base.join("poo"))
            .env("TMPDIR", self.base.join("tmp"))
            .env("POO_AGENT", "0")
            .env("POO_NO_UPDATE_CHECK", "1")
            .env("POO_NO_TELEMETRY", "1")
            .env("POO_CLEAN_ONLY_UNDER", &self.home)
            .env_remove("POO_ISOLATED");
        cmd
    }

    fn cli(&self, args: &[&str]) -> Value {
        let out = self.command().args(args).arg("--json").output().unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn scan(&self) -> Value {
        self.cli(&["scan", "--no-providers"]);
        self.cli(&["ls", "-n", "0"])
    }

    fn register(&self, hints: Value) {
        write_json(
            &self.config.parent().unwrap().join("hints/test.json"),
            hints,
        );
    }

    fn list_small_ignored_folders(&self) {
        let mods = self.config.parent().unwrap().join("mods");
        fs::create_dir_all(&mods).unwrap();
        fs::write(
            mods.join("ignored.toml"),
            "[[rule]]\nid = \"git.ignored\"\nparams.min_bytes = 1\n",
        )
        .unwrap();
    }

    fn checkout(&self, hint: Value) -> PathBuf {
        let repo = self.root.join("repo");
        fs::create_dir(&repo).unwrap();
        let status = Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap();
        assert!(status.success());
        write_json(&repo.join(".git/poo.json"), hint);
        repo
    }

    fn assert_report_only(&self, report: &Value, path: &Path, rule: &str) {
        let i = at(report, path).unwrap_or_else(|| panic!("missing {}: {report}", path.display()));
        assert_eq!(i["rule"], rule, "{i}");
        assert_eq!(i["report_only"], true, "{i}");
        assert!(i["bytes"].as_u64().unwrap() > 0, "{i}");
        assert!(
            i["recommend"].as_str().unwrap().contains("hints.enabled"),
            "{i}"
        );
        let plan = self.cli(&["plan", "deep", "--dangerously-include-protected"]);
        assert!(at(&plan, path).is_none(), "{plan}");
        let clean = self
            .command()
            .args([
                "clean",
                i["id"].as_str().unwrap(),
                "--dry-run",
                "--dangerously-include-protected",
                "--json",
            ])
            .output()
            .unwrap();
        assert_eq!(clean.status.code(), Some(2), "{clean:?}");
        let clean: Value = serde_json::from_slice(&clean.stderr).unwrap();
        assert_eq!(clean["error"]["kind"], "report_only", "{clean}");
        assert!(
            clean["error"]["message"]
                .as_str()
                .unwrap()
                .contains("hints.enabled"),
            "{clean}"
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn write_json(path: &Path, value: Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, value.to_string()).unwrap();
}

fn output(path: &Path) {
    fs::create_dir_all(path).unwrap();
    fs::write(path.join("blob"), vec![7u8; 300_000]).unwrap();
}

fn modules(parent: &Path) -> PathBuf {
    let path = parent.join("node_modules");
    output(&path);
    write_json(&parent.join("package.json"), json!({}));
    path
}

fn at<'a>(report: &'a Value, path: &Path) -> Option<&'a Value> {
    report["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["path"] == json!(path))
}

#[test]
fn kept_folder_hint_is_listed_without_exposing_nested_artifacts() {
    let f = Fixture::new("folder");
    let hinted = f.root.join("output");
    let nested = modules(&hinted.join("app"));
    write_json(&hinted.join(".poo.json"), json!({"keep": true}));
    let report = f.scan();
    f.assert_report_only(&report, &hinted, "hint.folder");
    assert!(at(&report, &nested).is_none(), "{report}");
    assert!(f.cli(&["plan", "deep"])["items"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[test]
fn registered_modules_in_walk_reach_use_the_ordinary_tier() {
    let f = Fixture::new("ordinary-registry");
    let path = modules(&f.root.join("app"));
    let repo = f.checkout(json!({}));
    let ignored = repo.join("ignored");
    output(&ignored);
    let ignored_modules = modules(&ignored);
    fs::write(repo.join(".gitignore"), "ignored/\n").unwrap();
    f.list_small_ignored_folders();
    let fallback = f.root.join("extra/node_modules");
    output(&fallback);
    let ordinary = f.scan();
    assert_eq!(at(&ordinary, &ignored).unwrap()["rule"], "git.ignored");
    f.register(json!([
        {"path": path, "expires": "2020-01-01", "idle_hours": 0},
        {"path": ignored_modules, "expires": "2020-01-01"},
        {"path": fallback}
    ]));
    let report = f.scan();
    let plan = f.cli(&["plan", "deep"]);
    for path in [&path, &ignored_modules] {
        let item = at(&report, path).unwrap_or_else(|| panic!("missing ordinary modules: {report}"));
        assert_eq!(item["rule"], "node.modules");
        assert_eq!(item["tier"], at(&ordinary, path).unwrap()["tier"], "{item}");
        assert!(item["report_only"].is_null(), "{item}");
        assert!(at(&plan, path).is_some(), "{plan}");
    }
    f.assert_report_only(&report, &fallback, "hint.declared");
}

#[test]
fn declared_modules_below_max_depth_are_report_only() {
    let f = Fixture::new("deep-output");
    f.configure(false, "max_depth = 1");
    let repo = f.checkout(json!({"outputs": ["packages/deep/node_modules"]}));
    let path = modules(&repo.join("packages/deep"));
    f.assert_report_only(&f.scan(), &path, "node.modules");
}

#[test]
fn registered_modules_outside_walk_reach_are_report_only() {
    let f = Fixture::new("registry-boundaries");
    f.configure(false, "max_depth = 2\nexclude = [\"~/dev/excluded\"]");
    let paths = [
        modules(&f.home.join("outside")),
        modules(&f.home.join("Library/dev")),
        modules(&f.root.join("excluded/child")),
        modules(&f.root.join("past/max/depth")),
    ];
    f.register(json!(paths
        .iter()
        .map(|path| json!({"path": path}))
        .collect::<Vec<_>>()));
    let report = f.scan();
    for path in paths {
        f.assert_report_only(&report, &path, "node.modules");
    }
}

#[test]
fn registered_each_child_is_report_only() {
    let f = Fixture::new("each-child");
    let child = f.home.join(".cache/fixture");
    output(&child);
    f.register(json!({"path": child}));
    f.assert_report_only(&f.scan(), &child, "hint.declared");
}

#[test]
fn each_containers_with_hint_only_children_are_report_only() {
    let f = Fixture::new("containers");
    let folder_cache = f.home.join(".cache/folder-cache");
    let registry_cache = f.home.join(".cache/registry-cache");
    let folder = folder_cache.join("output");
    let registered = registry_cache.join("output");
    for cache in [&folder_cache, &registry_cache] {
        output(cache);
    }
    for child in [&folder, &registered] {
        output(child);
    }
    write_json(&folder.join(".poo.json"), json!({}));
    f.register(json!({"path": registered}));
    let report = f.scan();
    for (cache, child, rule) in [
        (&folder_cache, &folder, "hint.folder"),
        (&registry_cache, &registered, "hint.declared"),
    ] {
        f.assert_report_only(&report, cache, "system.xdg-cache");
        f.assert_report_only(&report, child, rule);
    }
}

#[test]
fn declaration_replacing_git_ignored_output_is_report_only() {
    let f = Fixture::new("ignored-output");
    let repo = f.checkout(json!({}));
    let path = repo.join("custom-output");
    output(&path);
    fs::write(repo.join(".gitignore"), "custom-output/\n").unwrap();
    f.list_small_ignored_folders();
    assert_eq!(at(&f.scan(), &path).unwrap()["rule"], "git.ignored");
    write_json(
        &repo.join(".git/poo.json"),
        json!({"outputs": ["custom-output"]}),
    );
    f.assert_report_only(&f.scan(), &path, "hint.declared");
}

#[test]
fn declared_output_with_an_independent_rule_is_report_only() {
    let f = Fixture::new("independent-output");
    let repo = f.checkout(json!({"outputs": [{"path": "node_modules", "cost": "data"}]}));
    let path = modules(&repo);
    let report = f.scan();
    f.assert_report_only(&report, &path, "node.modules");
    assert_eq!(at(&report, &path).unwrap()["cost"], "data");
}

#[test]
fn hints_off_preserves_a_verified_xcode_workspace_link() {
    let f = Fixture::new("xcode-workspace");
    let project = f.root.join("real");
    let workspace = project.join("Project.xcodeproj");
    let owner = f.root.join("hint-owner");
    for dir in [&workspace, &owner] {
        fs::create_dir_all(dir).unwrap();
    }
    let cache = f.root.join("custom-derived-data");
    output(&cache);
    for dir in ["Build", "Logs"] {
        fs::create_dir(cache.join(dir)).unwrap();
    }
    plist::Value::Dictionary(
        [(
            "WorkspacePath",
            plist::Value::String(workspace.to_str().unwrap().into()),
        )]
        .into_iter()
        .collect(),
    )
    .to_file_xml(cache.join("info.plist"))
    .unwrap();
    write_json(&cache.join(".poo.json"), json!({"owner": owner}));
    let report = f.scan();
    let item = at(&report, &cache).unwrap();
    assert_eq!(item["rule"], "xcode.custom-derived-data");
    assert_eq!(item["project"], json!(project), "{item}");
}

#[test]
fn hints_off_applies_owner_policy_and_presence_to_an_assigned_item() {
    let f = Fixture::new("assigned-owner");
    let owner = f.checkout(json!({}));
    let assigned = f.root.join("app");
    let path = modules(&assigned);
    let config = fs::read_to_string(&f.config).unwrap();
    let with_assigned = format!("{config}\n[projects.{:?}]\npolicy = \"stale\"\n", assigned.to_str().unwrap());
    fs::write(&f.config, &with_assigned).unwrap();
    let baseline = f.scan();
    assert_eq!(at(&baseline, &path).unwrap()["tier"], "cold");

    write_json(&path.join(".poo.json"), json!({"owner": owner}));
    fs::write(
        &f.config,
        format!("{with_assigned}\n[projects.{:?}]\npolicy = \"protected\"\n", owner.to_str().unwrap()),
    )
    .unwrap();
    let protected = f.scan();
    let item = at(&protected, &path).unwrap();
    assert_eq!(item["project"], json!(assigned));
    assert_eq!(item["tier"], "protected", "{item}");

    fs::write(&f.config, &with_assigned).unwrap();
    write_json(&owner.join(".git/poo.json"), json!({"status": "active", "by": "fixture agent"}));
    let active = f.scan();
    let item = at(&active, &path).unwrap();
    assert_eq!(item["tier"], "warm", "{item}");
    assert!(item["risks"].as_array().unwrap().iter().any(|risk| risk["tag"] == "agent-active"), "{item}");
}

fn assert_cached_report_rejected(name: &str, edit: impl FnOnce(&mut Value)) {
    let f = Fixture::new(name);
    f.configure(true, "");
    f.scan();
    assert!(f.cli(&["doctor"])["report_age_seconds"].is_number());
    let path = f.base.join("poo/state/report.json");
    let mut report: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    edit(&mut report);
    write_json(&path, report);
    assert_eq!(f.cli(&["doctor"])["report_age_seconds"], Value::Null);
}

#[test]
fn cached_report_from_the_earlier_schema_three_build_is_rejected() {
    assert_cached_report_rejected("old-schema", |report| {
        report["schema"] = json!(3);
        report["version"] = json!("0.1.0");
    });
}

#[test]
fn cached_report_without_a_hints_setting_is_rejected() {
    assert_cached_report_rejected("missing-hints-setting", |report| {
        report.as_object_mut().unwrap().remove("hints_enabled");
    });
}

#[test]
fn hints_on_keeps_discovery_and_normal_cleanup_tiers() {
    let f = Fixture::new("hints-on");
    f.configure(true, "");
    let repo = f.checkout(json!({"outputs": ["declared"]}));
    let declared = repo.join("declared");
    let folder = f.root.join("folder");
    let registered = f.home.join(".cache/registered");
    for path in [&declared, &folder, &registered] {
        output(path);
    }
    write_json(&folder.join(".poo.json"), json!({}));
    f.register(json!({"path": registered}));
    let on = f.scan();
    f.configure(false, "");
    let off = f.scan();
    for (path, rule) in [
        (&declared, "hint.declared"),
        (&folder, "hint.folder"),
        (&registered, "hint.declared"),
    ] {
        let enabled = at(&on, path).unwrap();
        let disabled =
            at(&off, path).unwrap_or_else(|| panic!("missing {}: {off}", path.display()));
        assert_eq!(enabled["rule"], rule, "{enabled}");
        assert!(enabled["report_only"].is_null(), "{enabled}");
        for key in ["id", "rule", "bytes"] {
            assert_eq!(enabled[key], disabled[key], "{key}: {}", path.display());
        }
    }
}

#[test]
fn cli_turns_off_hints_without_approval_then_requires_approval_to_reenable() {
    let f = Fixture::new("approval");
    f.configure(true, "");
    let hinted = f.root.join("output");
    output(&hinted);
    write_json(&hinted.join(".poo.json"), json!({}));
    let old = f.scan();
    let id = at(&old, &hinted).unwrap()["id"].as_str().unwrap();
    let set = |value| {
        f.command()
            .env("POO_AGENT", "claude")
            .args(["config", "set", "hints.enabled", value, "--json"])
            .output()
            .unwrap()
    };
    let disabled = set("false");
    assert!(disabled.status.success(), "{disabled:?}");
    let refused = set("true");
    assert_eq!(refused.status.code(), Some(5), "{refused:?}");
    assert_eq!(f.cli(&["config", "get", "hints.enabled"]), false);

    let rebuilt = f.cli(&["ls", "-n", "0"]);
    assert_eq!(at(&rebuilt, &hinted).unwrap()["id"], id);
    f.assert_report_only(&rebuilt, &hinted, "hint.folder");
    let out = f
        .command()
        .args(["hint", hinted.to_str().unwrap(), "--kind", "fixture"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("hints.enabled"),
        "{out:?}"
    );
    assert_eq!(fs::read_to_string(hinted.join(".poo.json")).unwrap(), "{}");
}
