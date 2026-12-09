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

    // A person can tighten the config from outside an already-running MCP session.
    let (table, field) = key.split_once('.').unwrap();
    let edited = config.with_extension("edited");
    std::fs::write(&edited, format!("[{table}]\n{field} = false\n")).unwrap();
    std::fs::rename(edited, &config).unwrap();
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
