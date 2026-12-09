//! The CLI rechecks cached hints when hints are switched off.
#![cfg(unix)]

use std::path::Path;
use std::process::Command;

fn write(p: &Path, bytes: usize) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, vec![7u8; bytes]).unwrap();
}

fn json(p: &Path, v: serde_json::Value) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, v.to_string()).unwrap();
}

#[test]
fn disabling_folder_hints_invalidates_a_cached_item_and_refuses_writes() {
    let base = std::env::temp_dir().join(format!("poo-hints-toggle-{}", std::process::id()));
    let home = base.join("home");
    let root = home.join("dev");
    let hinted = root.join("custom-output");
    let unhinted = root.join("new-output");
    let config = base.join("poo/config/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::create_dir_all(base.join("tmp")).unwrap();
    write(&hinted.join("blob"), 300_000);
    json(
        &hinted.join(".poo.json"),
        serde_json::json!({"kind": "custom-output"}),
    );
    write(&unhinted.join("blob"), 300_000);

    let poo = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_poo"))
            .args(args)
            .env("HOME", &home)
            .env("POO_HOME", base.join("poo"))
            .env("TMPDIR", base.join("tmp"))
            .env("POO_AGENT", "0")
            .env("POO_NO_UPDATE_CHECK", "1")
            .env("POO_NO_TELEMETRY", "1")
            .env("POO_ISOLATED", "1")
            .env("POO_CLEAN_ONLY_UNDER", &home)
            .output()
            .unwrap()
    };
    let ok = |args: &[&str]| -> serde_json::Value {
        let out = poo(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let scan = || {
        ok(&["scan", "--root", root.to_str().unwrap(), "--json"]);
        ok(&["ls", "-n", "0", "--json"])
    };
    let base_config = "roots = [\"~/dev\"]\n[scan]\nmin_item_bytes = 1\n";
    std::fs::write(&config, base_config).unwrap();
    let enabled = scan();
    let item = enabled["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["rule"] == "hint.folder")
        .expect("folder hint is on by default");
    assert!(item["path"]
        .as_str()
        .unwrap()
        .ends_with("/dev/custom-output"));
    let id = item["id"].as_str().unwrap();

    std::fs::write(
        &config,
        format!("{base_config}\n[hints]\nenabled = false\n"),
    )
    .unwrap();
    let out = poo(&[
        "clean",
        id,
        "--dry-run",
        "--dangerously-include-protected",
        "--json",
    ]);
    assert_eq!(
        out.status.code(),
        Some(3),
        "the cached hint item must be gone: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(hinted.is_dir());
    assert!(scan()["items"].as_array().unwrap().is_empty());

    let out = poo(&[
        "hint",
        unhinted.to_str().unwrap(),
        "--kind",
        "output",
        "--text",
    ]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("hints.enabled"));
    assert!(!unhinted.join(".poo.json").exists());

    std::fs::write(&config, format!("{base_config}\n[hints]\nenabled = true\n")).unwrap();
    assert_eq!(scan()["items"][0]["id"], id);
    std::fs::remove_dir_all(base).unwrap();
}
