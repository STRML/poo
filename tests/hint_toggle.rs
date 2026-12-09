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

#[test]
fn disabling_folder_hints_keeps_nested_artifacts_hidden() {
    check_nested_artifacts(false);
}

#[test]
fn disabling_registry_hints_keeps_nested_artifacts_hidden() {
    check_nested_artifacts(true);
}

fn check_nested_artifacts(registered: bool) {
    let base = std::env::temp_dir().join(format!(
        "poo-hints-nested-{}-{registered}",
        std::process::id()
    ));
    let home = base.join("home");
    let config_dir = base.join("poo/config");
    let hinted = home.join("dev/output");
    let nested = hinted.join("app/node_modules");
    let cache = home.join(".cache/tool");
    let hinted_cache = cache.join("output");
    let nested_cache = hinted_cache.join("app/node_modules");
    let sibling = home.join("dev/sibling/node_modules");
    for artifact in [&nested, &nested_cache, &sibling] {
        write(&artifact.join("blob"), 300_000);
        json(&artifact.parent().unwrap().join("package.json"), serde_json::json!({}));
    }
    write(&cache.join("log"), 300_000);
    let hint = |path: &Path| serde_json::json!({"path": path, "keep": true, "cost": "data"});
    if registered {
        json(
            &config_dir.join("hints/fixture.json"),
            serde_json::json!([hint(&hinted), hint(&hinted_cache)]),
        );
    } else {
        for path in [&hinted, &hinted_cache] {
            json(&path.join(".poo.json"), hint(path));
        }
    }
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::create_dir_all(base.join("tmp")).unwrap();

    let cli = |args: &[&str]| -> serde_json::Value {
        let out = Command::new(env!("CARGO_BIN_EXE_poo"))
            .args(args)
            .arg("--json")
            .env("HOME", &home)
            .env("POO_HOME", base.join("poo"))
            .env("TMPDIR", base.join("tmp"))
            .env("POO_NO_UPDATE_CHECK", "1")
            .env("POO_NO_TELEMETRY", "1")
            .env_remove("POO_ISOLATED")
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let rules = cli(&["rules", "ls"]);
    let path_rules: Vec<_> = rules["rules"].as_array().unwrap().iter()
        .filter(|r| r["kind"] == "path" && r["id"] != "system.xdg-cache")
        .map(|r| r["id"].as_str().unwrap()).collect();
    for enabled in [true, false] {
        std::fs::write(
            config_dir.join("config.toml"),
            format!("roots = [\"~/dev\"]\ndisabled_rules = {path_rules:?}\n[scan]\nmin_item_bytes = 1\n[hints]\nenabled = {enabled}\n"),
        )
        .unwrap();
        cli(&["scan", "--no-providers"]);
        let report = cli(&["ls", "-n", "0"]);
        let items = report["items"].as_array().unwrap();
        let at = |path| items.iter().find(|i| i["path"] == serde_json::json!(path));
        assert_eq!(at(&sibling).unwrap()["rule"], "node.modules");
        for (container, child) in [(&hinted, &nested), (&hinted_cache, &nested_cache)] {
            assert!(at(child).is_none(), "hints enabled={enabled}: {report}");
            if enabled {
                assert_eq!(at(container).unwrap()["cost"], "data");
            } else {
                assert!(at(container).is_none(), "{report}");
            }
        }
        assert_eq!(at(&cache).is_some(), enabled, "hints enabled={enabled}: {report}");
    }
    std::fs::remove_dir_all(base).unwrap();
}
