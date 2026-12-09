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
fn cached_cli_and_mcp_answers_exclude_hints_after_disabling_them() {
    let mut s = Session::start("cached-hints");
    let home = s.home.clone();
    let config = home.join(".poo/config/config.toml");
    let root = home.join("dev");
    let folder = root.join("folder-output");
    let repo = root.join("repo");
    let declared = repo.join("declared-output");
    let checkout_output = repo.join("node_modules");
    let ordinary = root.join("plain/node_modules");
    for path in [&folder, &declared, &checkout_output, &ordinary] {
        std::fs::create_dir_all(path).unwrap();
        std::fs::write(path.join("blob"), vec![7u8; 300_000]).unwrap();
    }
    let init = Command::new("git").args(["init", "-q"]).env("HOME", &home).current_dir(&repo).output().unwrap();
    assert!(init.status.success(), "{}", String::from_utf8_lossy(&init.stderr));
    for project in [repo.as_path(), ordinary.parent().unwrap()] {
        std::fs::write(project.join("package.json"), "{}").unwrap();
    }
    std::fs::write(folder.join(".poo.json"), r#"{"kind":"folder"}"#).unwrap();
    std::fs::write(repo.join(".git/poo.json"), r#"{"outputs":["declared-output","node_modules"]}"#).unwrap();
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    let config_text = "roots = [\"~/dev\"]\n[scan]\nmin_item_bytes = 1\n";
    std::fs::write(&config, config_text).unwrap();

    let cli = |args: &[&str]| -> Value {
        let out = poo(&home).env_remove("POO_ISOLATED").args(args).arg("--json").output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let cli_explain = |path: &Path| cli(&["rules", "explain", path.to_str().unwrap()]);
    let mut mcp_explain = |path: &Path| {
        let result = s.call("explain_path", json!({"path": path}));
        assert_eq!(result["isError"], false, "{result}");
        result["structuredContent"].clone()
    };
    cli(&["scan", "--root", root.to_str().unwrap()]);
    let hinted = [
        (&folder, "hint.folder", "build"),
        (&declared, "hint.declared", "build"),
        (&checkout_output, "node.modules", "deps"),
    ];
    let mut sizes = cli(&["buckets", "ls"])["sizes"].clone();
    for (path, rule, bucket) in hinted {
        let item = cli_explain(path)["in_report_as"].clone();
        assert_eq!(item["rule"], rule, "{item}");
        assert_eq!(mcp_explain(path)["in_report_as"], item);
        sizes[bucket] = json!(sizes[bucket].as_u64().unwrap() - item["bytes"].as_u64().unwrap());
    }
    let plain = cli_explain(&ordinary)["in_report_as"].clone();
    assert_eq!(plain["rule"], "node.modules");
    let history = hinted.iter().map(|(path, rule, _)| {
        json!({"at": poo::util::now() - 60, "path": path.canonicalize().unwrap(), "rule": rule, "tier": "cold", "bytes": 1})
            .to_string() + "\n"
    }).collect::<String>();
    std::fs::write(home.join(".poo/state/history.jsonl"), history).unwrap();
    assert_eq!(cli(&["history", "--rebuilt"])["rebuilt"].as_array().unwrap().len(), hinted.len());
    std::fs::write(&config, format!("{config_text}\n[hints]\nenabled = false\n")).unwrap();

    let answers: Vec<_> = hinted.iter().map(|(path, _, _)| {
        let cli = cli_explain(path);
        let mcp = mcp_explain(path);
        assert!(cli["hints"]["artifact"].is_null() && cli["hints"]["checkout"].is_null());
        (cli["in_report_as"].clone(), mcp["in_report_as"].clone())
    }).collect();
    assert_eq!(
        (answers, cli(&["buckets", "ls"])["sizes"].clone(), cli(&["history", "--rebuilt"])["rebuilt"].clone()),
        (vec![(Value::Null, Value::Null); hinted.len()], sizes, json!([]))
    );
    assert_eq!(cli_explain(&ordinary)["in_report_as"], plain);
    assert_eq!(mcp_explain(&ordinary)["in_report_as"], plain);
}
