#![cfg(unix)]

mod audit_support;

use audit_support::Sandbox;
use serde_json::{json, Value};
use std::fmt::Write as _;

#[test]
fn default_history_keeps_thirty_clean_rows_even_after_refusals() {
    let s = Sandbox::new("history");
    let mut history = String::new();
    let now = poo::util::now();
    for i in 0..30 {
        let row = json!({"at": now, "id": format!("clean-{i}"), "bytes": 100});
        writeln!(history, "{row}").unwrap();
    }
    for i in 0..30 {
        let row = json!({"at": now, "id": format!("refused-{i}"), "bytes": 0, "status": "refused", "reason": "in use"});
        writeln!(history, "{row}").unwrap();
    }
    std::fs::write(s.state.join("history.jsonl"), history).unwrap();
    let default = s.json(&["history"]);
    let rows = default["history"].as_array().unwrap();
    assert_eq!(rows.len(), 30);
    assert_eq!(rows.iter().map(|row| row["bytes"].as_u64().unwrap()).sum::<u64>(), 3000);
    assert_eq!(rows[0]["id"], "clean-29");
    let all = s.json(&["history", "--all", "-n", "60"]);
    assert_eq!(all["history"].as_array().unwrap().len(), 60);
    let refused = s.json(&["history", "--status", "refused"]);
    let rows = refused["history"].as_array().unwrap();
    assert_eq!(rows.len(), 30);
    assert!(rows.iter().all(|row: &Value| row["status"] == "refused"));
}
