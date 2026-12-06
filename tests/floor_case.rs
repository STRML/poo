//! macOS disks ignore letter case: `~/Library/keychains` is `~/Library/Keychains`. The floor
//! must refuse every spelling of what it protects. Read-only: floor_check deletes nothing.
//! One test: env vars are process-wide.
#![cfg(target_os = "macos")]

use poo::clean::floor_check;
use poo::model::*;
use std::collections::BTreeMap;

fn item(path: &str) -> Item {
    Item {
        id: "x".into(), path: path.into(), name: "x".into(), rule: "fake.rule".into(), bucket: "caches".into(),
        group: "G".into(), tags: vec![], bytes: 1, total_bytes: 1, files: 1, last_used: None, tier: Tier::Cold,
        cost: Cost::None, reasons: vec![], rebuild: None, project: None, repo: None, agent: None,
        action: Action { kind: ActionKind::Delete, command: None }, risks: vec![], safeguards: vec![], children: vec![],
        meta: BTreeMap::new(), frees: 0, report_only: false, recommend: None,
    }
}

#[test]
fn the_floor_ignores_letter_case() {
    let base = std::env::temp_dir().join(format!("poo-floor-case-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let home = base.join("home");
    std::fs::create_dir_all(home.join("Library/Keychains/sub")).unwrap();
    std::fs::create_dir_all(home.join("proj/.ENV.local")).unwrap();
    std::fs::create_dir_all(home.join("proj/cache")).unwrap();
    let home = std::fs::canonicalize(&home).unwrap();
    std::env::set_var("HOME", &home);
    std::env::remove_var("POO_CLEAN_ONLY_UNDER");
    std::env::set_var("POO_NO_TELEMETRY", "1");
    let check = |p: &str| floor_check(&item(p), Some(RuleKind::Path), false, RiskLevel::Danger);
    let h = home.to_string_lossy().to_string();

    assert!(check(&format!("{}/proj/cache", h)).is_ok(), "the sandbox itself is cleanable");
    // The item itself in another case: canonicalize fixes the folders above it, not its name.
    for p in [format!("{}/Library/keychains", h), format!("{}/Library/KEYCHAINS", h), format!("{}/library/keychains/sub", h)] {
        let e = check(&p).expect_err(&p);
        assert!(e.contains("protected"), "{}: {}", p, e);
    }
    assert!(check(&format!("{}/proj/.ENV.local", h)).unwrap_err().contains("env file"));
    // Home itself, spelled another way.
    assert!(check(&h.to_uppercase()).is_err(), "home in capitals");
    // System trees danger mode never enters, in any spelling.
    for p in ["/system/Library", "/SYSTEM/Library/Caches", "/library/keychains/x", "/USR/share", "/private/ETC/hosts"] {
        assert!(check(p).unwrap_err().contains("system folder"), "{}", p);
    }

    std::env::remove_var("HOME");
    let _ = std::fs::remove_dir_all(&base);
}
