//! `poo mcp` over a real stdio session: the handshake, the tool list agents see, and
//! calls that need no scan. Runs against an empty home.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

mod audit_support;
use audit_support::Sandbox;

struct Session {
    child: std::process::Child,
    out: BufReader<std::process::ChildStdout>,
    next: u64,
}

impl Session {
    fn start(mut cmd: Command) -> Session {
        let mut child = cmd
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Session { child, out, next: 0 }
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
    }
}

#[test]
fn mcp_forget_previews_then_removes_only_the_approved_index_record() {
    let sandbox = Sandbox::new("mcp-backups-forget");
    let dir = sandbox.state.join("backups");
    let path = dir.join("saved");
    std::fs::create_dir_all(&path).unwrap();
    let file = path.join("config");
    std::fs::write(&file, "saved work").unwrap();
    let index = dir.join("index.jsonl");
    let record = json!({"id":"saved", "at":0, "kind":"files", "label":"saved", "source":sandbox.dev, "path":path});
    std::fs::write(&index, format!("{record}\n")).unwrap();
    let mut s = Session::start(sandbox.cmd());
    let preview = s.call("backups", json!({"action":"forget", "id":"saved"}));
    assert_eq!(preview["structuredContent"]["would_forget"], "saved", "{preview}");
    let gated = s.call("backups", json!({"action":"forget", "id":"saved", "dry_run":false}));
    assert_eq!(gated["structuredContent"]["status"], "needs_approval", "{gated}");
    assert!(!std::fs::read(&index).unwrap().is_empty());
    let forgot = s.call("backups", json!({
        "action":"forget", "id":"saved", "dry_run":false, "approved_by_user":true
    }));
    assert_eq!(forgot["structuredContent"]["forgotten"], "saved", "{forgot}");
    assert!(std::fs::read(index).unwrap().is_empty());
    assert_eq!(std::fs::read_to_string(file).unwrap(), "saved work");
}

#[test]
fn handshake_tools_and_cheap_calls() {
    let sandbox = Sandbox::new("mcp-handshake");
    let mut s = Session::start(sandbox.cmd());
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
    let sandbox = Sandbox::new(key);
    let mut s = Session::start(sandbox.cmd());
    let set = |value| json!({"action": "set", "key": key, "value": value});
    let disabled = s.call("configure", set("false"));
    assert_eq!(disabled["structuredContent"]["ok"], true, "{disabled}");
    let refused = s.call("configure", set("true"));
    assert_eq!(refused["structuredContent"]["status"], "needs_approval", "{refused}");
    assert!(refused["structuredContent"]["message"].as_str().unwrap().contains(key), "{refused}");
    let config = sandbox.root.join("poo/config/config.toml");
    let value = || {
        let out = sandbox.cmd()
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
    let sandbox = Sandbox::new("hint-protections");
    let mut s = Session::start(sandbox.cmd());
    let root = &sandbox.dev;
    let config = sandbox.root.join("poo/config/config.toml");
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
    let out = sandbox.cmd()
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
}

#[test]
fn setup_brief_and_skill_explain_guard_and_hint_switches() {
    let sandbox = Sandbox::new("setup-switches");
    let mut s = Session::start(sandbox.cmd());
    let config = sandbox.root.join("poo/config/config.toml");
    std::fs::write(&config, "[safety]\nguard_escalate = false\n[hints]\nenabled = false\n").unwrap();
    let result = s.call("setup_brief", json!({}));
    assert_eq!(result["isError"], false, "{result}");
    let brief = result["structuredContent"]["brief"].as_str().unwrap();

    let out = sandbox.cmd().arg("--skill").output().unwrap();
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
fn older_schema_report_is_rejected_even_when_hints_match() {
    check_cached_hint_transition("legacy-hints", false, true);
}

fn check_cached_hint_transition(name: &str, before: bool, legacy: bool) {
    let sandbox = Sandbox::new(name);
    let mut s = Session::start(sandbox.cmd());
    let config_dir = sandbox.root.join("poo/config");
    let report_path = sandbox.state.join("report.json");
    let repo = &sandbox.repo;
    let registered = repo.join("node_modules");
    let declared = repo.join("packages/deep/node_modules");
    let owned = repo.join(".next");
    for path in [&registered, &declared, &owned] {
        std::fs::create_dir_all(path).unwrap();
        std::fs::write(path.join("blob"), vec![7u8; 300_000]).unwrap();
        std::fs::write(path.parent().unwrap().join("package.json"), "{}").unwrap();
    }
    let init = Command::new("git").args(["init", "-q"]).env("HOME", &sandbox.home).current_dir(repo).output().unwrap();
    assert!(init.status.success(), "{}", String::from_utf8_lossy(&init.stderr));
    std::fs::write(repo.join(".git/poo.json"), r#"{"outputs":["packages/deep/node_modules",".next"]}"#).unwrap();
    std::fs::create_dir_all(config_dir.join("hints")).unwrap();
    std::fs::write(config_dir.join("hints/test.json"), json!({"path": registered, "kind": "registered dependency"}).to_string()).unwrap();

    let run = |args: &[&str]| {
        sandbox.cmd().env_remove("POO_ISOLATED").args(args).arg("--json").output().unwrap()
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
            let out = sandbox.cmd().args(args).arg("--text").output().unwrap();
            let error = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(3), "{args:?}: {error}");
            assert!(error.contains("run `poo scan` first"), "{args:?}: {error}");
        }
    };
    let assert_scan = |s: &mut Session, hints_enabled: bool| {
        assert!(cli(&["doctor"])["report_age_seconds"].is_i64());
        let nearby = explain(s, &registered);
        let deep = explain(s, &declared);
        let listed = cli(&["ls", "-n", "0"]);
        let owned = listed["items"].as_array().unwrap().iter()
            .find(|i| i["path"] == json!(owned)).unwrap();
        assert_eq!(owned["rule"], "node.next", "{owned}");
        assert_eq!(owned["meta"]["hint"]["owner"], json!(repo), "{owned}");
        assert_eq!(nearby["in_report_as"]["rule"], "node.modules", "{nearby}");
        assert_eq!(deep["in_report_as"]["rule"], "node.modules", "{deep}");
        assert_ne!(nearby["in_report_as"]["report_only"], true, "{nearby}");
        assert_eq!(deep["in_report_as"]["report_only"] == true, !hints_enabled, "{deep}");
        assert_eq!(owned["report_only"] == true, !hints_enabled, "{owned}");
        let bytes = |answer: Value| answer["in_report_as"]["bytes"].as_u64().unwrap_or(0);
        assert_eq!(cli(&["buckets", "ls"])["sizes"]["deps"], bytes(nearby) + bytes(deep));
    };

    set_hints(!before);
    no_scan(&mut s);
    set_hints(before);
    cli(&["scan", "--no-providers"]);
    if legacy {
        let mut report: Value = serde_json::from_slice(&std::fs::read(&report_path).unwrap()).unwrap();
        report["schema"] = json!(2);
        std::fs::write(&report_path, report.to_string()).unwrap();
        no_scan(&mut s);
        cli(&["scan", "--no-providers"]);
        let current: Value = serde_json::from_slice(&std::fs::read(&report_path).unwrap()).unwrap();
        assert_ne!(current["schema"], 2);
        assert_scan(&mut s, before);
        return;
    }
    assert_scan(&mut s, before);
    set_hints(!before);
    no_scan(&mut s);
    cli(&["scan", "--no-providers"]);
    assert_scan(&mut s, !before);
}

#[test]
fn mcp_clean_writes_finished_snapshot() {
    let s = Sandbox::new("mcp-clean");
    let build = s.build(&s.dev.join("app"));
    s.scan();
    let mut mcp = Session::start(s.cmd());
    let result = mcp.call("clean", json!({"ids": [s.item(&build)["id"]], "dry_run": false}));
    assert_eq!(result["isError"], false, "{result}");
    assert_eq!(result["structuredContent"]["cleaned"], 1, "{result}");
    assert!(!build.exists());
    let (name, run) = &s.snapshots()[0];
    assert_eq!(run["actor"], "mcp");
    assert_eq!(run["items"][0]["outcome"], "cleaned");
    assert!(run["finished_at"].is_i64());
    assert_eq!(s.history()[0]["run"], *name);
}

#[test]
fn mcp_audit_defaults_to_summary_and_accepts_all() {
    let s = Sandbox::new("mcp-audit");
    let build = s.build(&s.dev.join("app"));
    s.scan();
    assert_eq!(s.clean(&s.item(&build), false)["cleaned"], 1);
    let mut mcp = Session::start(s.cmd());
    let listed = mcp.send("tools/list", json!({}));
    let summary = mcp.call("audit", json!({}));
    let report = &summary["structuredContent"];
    assert_eq!(summary["isError"], false, "{summary}");
    assert_eq!(report["summary"]["counts"]["ok"], 1);
    assert_eq!(report["items"], json!([]));
    assert_eq!(report["runs"], json!([]));
    let full = mcp.call("audit", json!({"all": true}));
    assert_eq!(full["structuredContent"]["summary"], report["summary"]);
    assert_eq!(full["structuredContent"]["items"][0]["verdict"], "ok");
    assert_eq!(full["structuredContent"]["runs"].as_array().unwrap().len(), 1);
    let tool = listed["result"]["tools"].as_array().unwrap().iter()
        .find(|tool| tool["name"] == "audit").unwrap();
    assert_eq!(tool["inputSchema"]["properties"]["all"]["type"], "boolean");
}
