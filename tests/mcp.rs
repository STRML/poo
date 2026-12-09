//! `poo mcp` over a real stdio session: the handshake, the tool list agents see, and
//! calls that need no scan. Runs against an empty home.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct Session {
    child: std::process::Child,
    out: BufReader<std::process::ChildStdout>,
    next: u64,
    home: PathBuf,
}

fn poo(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_poo"));
    cmd.env("HOME", home)
        .env("POO_HOME", home.join(".poo"))
        .env("TMPDIR", home.join("tmp"))
        .env("POO_NO_TELEMETRY", "1")
        .env("POO_NO_UPDATE_CHECK", "1");
    cmd
}

impl Session {
    fn start(name: &str) -> Session {
        let home = std::env::temp_dir().join(format!("poo-mcp-test-{}-{}", name, std::process::id()));
        std::fs::create_dir_all(home.join("tmp")).unwrap();
        let mut child = poo(&home)
            .env("POO_ISOLATED", "1")
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Session { child, out, next: 0, home }
    }

    fn send(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let msg = json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params});
        writeln!(self.child.stdin.as_mut().unwrap(), "{}", msg).unwrap();
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["id"], json!(self.next), "response id");
        v
    }

    fn notify(&mut self, method: &str) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{}", json!({"jsonrpc": "2.0", "method": method})).unwrap();
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        self.send("tools/call", json!({"name": name, "arguments": args}))["result"].clone()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

#[test]
fn handshake_tools_and_cheap_calls() {
    let mut s = Session::start("handshake");
    let init = s.send("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}));
    assert_eq!(init["result"]["serverInfo"]["name"], "poo");
    assert!(init["result"]["instructions"].as_str().unwrap().contains("overview"));
    s.notify("notifications/initialized");

    let tools = s.send("tools/list", json!({}))["result"]["tools"].as_array().unwrap().clone();
    assert!(tools.len() >= 10);
    let listed = serde_json::to_string(&tools).unwrap();
    assert!(listed.len() < 16_000, "tools/list grew to {} bytes; every byte is in each agent's context", listed.len());
    for t in &tools {
        let name = t["name"].as_str().unwrap();
        let desc = t["description"].as_str().unwrap_or("");
        assert!(desc.len() >= 30 && desc.len() <= 600, "{}: description of {} chars", name, desc.len());
        assert_eq!(t["inputSchema"]["type"], "object", "{}", name);
        let ann = &t["annotations"];
        assert!(ann["readOnlyHint"].as_bool().unwrap_or(false) || ann["destructiveHint"].as_bool().unwrap_or(false), "{} says neither read-only nor destructive", name);
    }

    let h = s.call("history", json!({}));
    assert_eq!(h["isError"], false);
    assert_eq!(h["structuredContent"]["history"], json!([]));

    let c = s.call("catalog", json!({}));
    assert_eq!(c["isError"], false);
    let text = c["content"][0]["text"].as_str().unwrap();
    assert!(text.len() < 24_000, "catalog summary is {} bytes", text.len());

    let bad = s.call("no_such_tool", json!({}));
    assert_eq!(bad["isError"], true);
    let msg = bad["structuredContent"]["error"]["message"].as_str().unwrap();
    assert!(msg.contains("list_items"), "unknown tool error should list the tools: {}", msg);

    assert_eq!(s.send("ping", json!({}))["result"], json!({}));
}

fn requires_approval_to_turn_back_on(key: &str) {
    let mut s = Session::start(key);
    let set = |value| json!({"action": "set", "key": key, "value": value});
    let disabled = s.call("configure", set("false"));
    assert_eq!(disabled["structuredContent"]["ok"], true, "{disabled}");
    let refused = s.call("configure", set("true"));
    assert_eq!(refused["structuredContent"]["status"], "needs_approval", "{refused}");
    assert!(refused["structuredContent"]["message"].as_str().unwrap().contains(key), "{refused}");
    let home = s.home.clone();
    let config = home.join(".poo/config/config.toml");
    let value = || {
        let out = poo(&home)
            .args(["config", "get", key, "--json"])
            .output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice::<bool>(&out.stdout).unwrap()
    };
    assert!(!value(), "{key} was saved despite the approval request");
    let mut args = set("true");
    args["approved_by_user"] = json!(true);
    let approved = s.call("configure", args);
    assert_eq!(approved["structuredContent"]["ok"], true, "{approved}");
    assert!(value());

    // An external editor can replace the file while preserving its size and mtime.
    let (table, field) = key.split_once('.').unwrap();
    std::fs::write(&config, format!("[{table}]\n{field} = true \n")).unwrap();
    assert_eq!(s.call("history", json!({}))["isError"], false, "{key}");
    let before = std::fs::metadata(&config).unwrap();
    let edited = config.with_extension("edited");
    std::fs::write(&edited, format!("[{table}]\n{field} = false\n")).unwrap();
    std::fs::File::open(&edited).unwrap().set_modified(before.modified().unwrap()).unwrap();
    std::fs::rename(edited, &config).unwrap();
    let after = std::fs::metadata(&config).unwrap();
    assert_eq!(after.len(), before.len());
    assert_eq!(after.modified().unwrap(), before.modified().unwrap());
    let refused = s.call("configure", set("true"));
    assert_eq!(refused["structuredContent"]["status"], "needs_approval", "{refused}");
    assert!(!value());
}

#[test]
fn mcp_requires_approval_to_reenable_guard_escalation() {
    requires_approval_to_turn_back_on("safety.guard_escalate");
}

#[test]
fn mcp_requires_approval_to_reenable_hints() {
    requires_approval_to_turn_back_on("hints.enabled");
}

#[test]
fn mcp_disabling_hints_preserves_protections_on_the_next_scan() {
    let mut s = Session::start("hint-protections");
    let home = s.home.clone();
    let root = home.join("dev");
    let config = home.join(".poo/config/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, "roots = [\"~/dev\"]\n[scan]\nhot_minutes = 0\nmin_item_bytes = 1\n").unwrap();

    let past = poo::util::now() - 60;
    let future = past + 3_600;
    let cases = [
        ("data", json!({"cost": "data"}), "protected"),
        ("keep", json!({"keep": true}), "review"),
        ("until", json!({"keep_until": future, "idle_hours": 0}), "warm"),
        ("live", json!({"pid": std::process::id(), "expires": past}), "hot"),
        ("expires", json!({"expires": past}), "warm"),
        ("idle", json!({"idle_hours": 0}), "warm"),
        ("orphan", json!({"owner": root.join("missing")}), "warm"),
    ];
    for (name, hint, _) in &cases {
        let project = root.join(name);
        let item = project.join("node_modules");
        std::fs::create_dir_all(&item).unwrap();
        std::fs::write(project.join("package.json"), "{}").unwrap();
        std::fs::write(item.join("blob"), vec![7u8; 300_000]).unwrap();
        std::fs::write(item.join(".poo.json"), hint.to_string()).unwrap();
    }
    let args = json!({"action": "set", "key": "hints.enabled", "value": "false"});
    let result = s.call("configure", args);
    assert_eq!(result["structuredContent"]["ok"], true, "{result}");
    let out = poo(&home).env("POO_ISOLATED", "1")
        .args(["scan", "--root", root.to_str().unwrap(), "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let result = s.call("list_items", json!({"bucket": "deps"}));
    assert_eq!(result["isError"], false, "{result}");
    let items = result["structuredContent"]["items"].as_array().unwrap();
    let actual: Vec<_> = cases.iter().map(|(name, _, _)| {
        let suffix = format!("/{name}/node_modules");
        items.iter().find(|i| i["path"].as_str().unwrap().ends_with(&suffix)).unwrap()["tier"]
            .as_str().unwrap()
    }).collect();
    assert_eq!(actual, cases.map(|(_, _, tier)| tier));
    let until = items.iter().find(|i| i["path"].as_str().unwrap().ends_with("/until/node_modules")).unwrap();
    assert!(until["reasons"].as_array().unwrap().iter().any(|r| r.as_str().unwrap().contains("keeps it until")), "{until}");

    let report_path = home.join(".poo/state/report.json");
    let mut stale: Value = serde_json::from_slice(&std::fs::read(&report_path).unwrap()).unwrap();
    stale["version"] = json!("outdated");
    let data = stale["items"].as_array_mut().unwrap().iter_mut()
        .find(|i| i["path"].as_str().unwrap().ends_with("/data/node_modules")).unwrap();
    data["tier"] = json!("warm");
    data["risks"] = json!([]);
    data["reasons"] = json!([]);
    data["cost"] = json!("redownload");
    std::fs::write(&report_path, stale.to_string()).unwrap();
    let result = s.call("list_items", json!({"bucket": "deps", "tier": "protected"}));
    assert_eq!(result["structuredContent"]["count"], 1, "{result}");
}

#[test]
fn setup_brief_and_skill_explain_guard_and_hint_switches() {
    let mut s = Session::start("setup-switches");
    let config = s.home.join(".poo/config/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, "[safety]\nguard_escalate = false\n[hints]\nenabled = false\n").unwrap();
    let result = s.call("setup_brief", json!({}));
    assert_eq!(result["isError"], false, "{result}");
    let brief = result["structuredContent"]["brief"].as_str().unwrap();

    let out = poo(&s.home).arg("--skill").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let skill = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        (
            brief.contains("`safety.guard_escalate = false`"),
            brief.contains("`hints.enabled = false`"),
            skill.contains("`safety.guard_escalate`"),
            skill.contains("`hints.enabled`"),
        ),
        (true, true, true, true),
        "setup should show both current values and the skill should explain both settings"
    );
}

#[test]
fn disabling_hints_invalidates_cached_cli_and_mcp_answers() {
    check_cached_hint_transition("hints-off", true, false);
}

#[test]
fn enabling_hints_invalidates_cached_cli_and_mcp_answers() {
    check_cached_hint_transition("hints-on", false, false);
}

#[test]
fn a_report_without_a_hints_setting_counts_as_hints_enabled() {
    check_cached_hint_transition("legacy-hints", true, true);
}

fn check_cached_hint_transition(name: &str, before: bool, legacy: bool) {
    let mut s = Session::start(name);
    let home = s.home.clone();
    let config_dir = home.join(".poo/config");
    let report_path = home.join(".poo/state/report.json");
    let root = home.join("dev");
    let repo = root.join("repo");
    let registered = repo.join("node_modules");
    let declared = repo.join("packages/deep/node_modules");
    let owned = repo.join(".next");
    for path in [&registered, &declared, &owned] {
        std::fs::create_dir_all(path).unwrap();
        std::fs::write(path.join("blob"), vec![7u8; 300_000]).unwrap();
        std::fs::write(path.parent().unwrap().join("package.json"), "{}").unwrap();
    }
    let init = Command::new("git").args(["init", "-q"]).env("HOME", &home).current_dir(&repo).output().unwrap();
    assert!(init.status.success(), "{}", String::from_utf8_lossy(&init.stderr));
    std::fs::write(repo.join(".git/poo.json"), r#"{"outputs":["packages/deep/node_modules",".next"]}"#).unwrap();
    std::fs::create_dir_all(config_dir.join("hints")).unwrap();
    std::fs::write(config_dir.join("hints/test.json"), json!({"path": registered, "kind": "registered dependency"}).to_string()).unwrap();

    let run = |args: &[&str]| {
        poo(&home).env_remove("POO_ISOLATED").args(args).arg("--json").output().unwrap()
    };
    let cli = |args: &[&str]| -> Value {
        let out = run(args);
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice(&out.stdout).unwrap()
    };
    // A configured-root scan enables the hints provider. Disable global paths so it measures only the fixture.
    let path_rules: Vec<_> = cli(&["rules", "ls"])["rules"].as_array().unwrap().iter()
        .filter(|r| r["kind"] == "path").map(|r| r["id"].as_str().unwrap().to_owned()).collect();
    let set_hints = |enabled| {
        std::fs::write(config_dir.join("config.toml"), format!("roots = [\"~/dev\"]\ndisabled_rules = {path_rules:?}\n[scan]\npr_lookup = false\nhot_minutes = 0\nmax_depth = 1\nmin_item_bytes = 1\n[hints]\nenabled = {enabled}\n")).unwrap();
    };
    let explain = |s: &mut Session, path: &Path| {
        let cli_answer = cli(&["rules", "explain", path.to_str().unwrap()]);
        let mcp_answer = s.call("explain_path", json!({"path": path}));
        assert_eq!(mcp_answer["isError"], false, "{mcp_answer}");
        assert_eq!(mcp_answer["structuredContent"], cli_answer, "{}", path.display());
        cli_answer
    };
    let no_scan = |s: &mut Session| {
        assert!(cli(&["buckets", "ls"])["sizes"].is_null());
        assert_eq!(cli(&["rules", "ls", "--hits"])["rules"], json!([]));
        assert!(cli(&["doctor"])["report_age_seconds"].is_null());
        for path in [&registered, &declared] {
            let answer = explain(s, path);
            assert!(answer["in_report_as"].is_null(), "{answer}");
            assert!(answer["matching_rules"].as_array().unwrap().iter().any(|r| r["rule"] == "node.modules"), "{answer}");
        }
        for args in [&["history", "--rebuilt"][..], &["suggest"][..]] {
            let out = poo(&home).args(args).arg("--text").output().unwrap();
            let error = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(3), "{args:?}: {error}");
            assert!(error.contains("run `poo scan` first"), "{args:?}: {error}");
        }
    };
    let assert_scan = |s: &mut Session, hints_enabled| {
        assert!(cli(&["doctor"])["report_age_seconds"].is_i64());
        let nearby = explain(s, &registered);
        let deep = explain(s, &declared);
        let listed = cli(&["ls", "-n", "0"]);
        let owned = listed["items"].as_array().unwrap().iter()
            .find(|i| i["path"] == json!(owned)).unwrap();
        assert_eq!(owned["rule"], "node.next", "{owned}");
        assert_eq!(owned["meta"]["hint"]["owner"], json!(repo), "{owned}");
        if hints_enabled {
            assert_eq!(nearby["in_report_as"]["rule"], "node.modules", "{nearby}");
            assert_eq!(deep["in_report_as"]["rule"], "node.modules", "{deep}");
        } else {
            assert!(nearby["in_report_as"].is_null(), "{nearby}");
            assert!(deep["in_report_as"].is_null(), "{deep}");
        }
        let bytes = |answer: Value| answer["in_report_as"]["bytes"].as_u64().unwrap_or(0);
        assert_eq!(cli(&["buckets", "ls"])["sizes"]["deps"], bytes(nearby) + bytes(deep));
    };

    set_hints(!before);
    no_scan(&mut s);
    set_hints(before);
    cli(&["scan", "--no-providers"]);
    if legacy {
        let mut report: Value = serde_json::from_slice(&std::fs::read(&report_path).unwrap()).unwrap();
        assert_eq!(report.as_object_mut().unwrap().remove("hints_enabled"), Some(json!(true)));
        std::fs::write(&report_path, report.to_string()).unwrap();
    }
    assert_scan(&mut s, before);
    set_hints(!before);
    no_scan(&mut s);
    cli(&["scan", "--no-providers"]);
    assert_scan(&mut s, !before);
}
