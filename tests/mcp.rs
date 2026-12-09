//! `poo mcp` over a real stdio session: the handshake, the tool list agents see, and
//! calls that need no scan. Runs against an empty home.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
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
