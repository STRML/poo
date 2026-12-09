//! The low-disk guard and `safety.auto_max_tier`: what nothing is using goes first, items in
//! use stay, unless the disk is still below the guard's trigger after that. Dry runs only,
//! in a throwaway HOME with POO_READ_ONLY and POO_CLEAN_ONLY_UNDER set: nothing real is
//! cleaned.
#![cfg(unix)]

use serde_json::Value;
use std::path::Path;
use std::process::Command;

/// A cache folder with one file, last used `days` ago.
fn cache(dir: &Path, days: u32) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("blob"), vec![7u8; 2_000_000]).unwrap();
    // std, not `date -v`: that flag is BSD-only and the Linux CI has GNU date.
    let when = std::time::SystemTime::now() - std::time::Duration::from_secs(days as u64 * 86_400);
    for p in [dir.join("blob"), dir.to_path_buf()] {
        std::fs::File::open(&p).unwrap().set_times(std::fs::FileTimes::new().set_accessed(when).set_modified(when)).unwrap();
    }
}

#[test]
fn guard_stops_at_the_cap_unless_the_disk_is_still_low() {
    let base = std::env::temp_dir().join(format!("poo-guard-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let base = std::fs::canonicalize(&base).unwrap();
    let home = base.join("home");
    for d in [home.join("dev"), base.join("poo/config/mods"), base.join("tmp")] {
        std::fs::create_dir_all(d).unwrap();
    }
    cache(&home.join("tools/oldcache"), 30); // unused for a month: cold
    cache(&home.join("tools/usedcache"), 1); // used yesterday: in use (warm)
    std::fs::write(
        base.join("poo/config/mods/fake.toml"),
        r#"
[[rule]]
id = "fake.old"
name = "Old cache"
bucket = "caches"
kind = "path"
paths = ["~/tools/oldcache"]
cost = "rebuild"

[[rule]]
id = "fake.used"
name = "Used cache"
bucket = "caches"
kind = "path"
paths = ["~/tools/usedcache"]
cost = "rebuild"
"#,
    )
    .unwrap();
    let mut run_number = 0;
    let mut run = |below: &str, safety: &str| -> Value {
        run_number += 1;
        let config = format!(
            "roots = [\"~/dev\"]\n[scan]\nmin_item_bytes = 1\n[safety]\n{safety}\n\
             [[schedule]]\nid = \"guard\"\nplan = \"emergency\"\nevery = \"15m\"\ntarget_free = \"100%\"\n{below}"
        );
        std::fs::write(base.join("poo/config/config.toml"), config).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_poo"))
            .args(["schedule", "run", "guard", "--dry-run", "--json"])
            .env("HOME", &home)
            .env("POO_HOME", base.join("poo"))
            .env("POO_STATE_DIR", base.join(format!("state-{run_number}")))
            .env("TMPDIR", base.join("tmp"))
            .env("POO_READ_ONLY", "1")
            .env("POO_CLEAN_ONLY_UNDER", &home)
            .env("POO_NO_TELEMETRY", "1")
            .env("POO_NO_UPDATE_CHECK", "1")
            .env("POO_ISOLATED", "1")
            .output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice(&out.stdout).unwrap()
    };

    // The default cap: the cold cache goes, the one in use stays.
    assert_eq!(run("", "")["cleaned"], 1);

    // Still below the trigger after that pass (100% of the disk is never free): the guard goes
    // on to items in use, least regret first, rather than letting the disk fill.
    let low = "when_free_below = \"100%\"";
    assert_eq!(run(low, "")["cleaned"], 2);

    // Junk only: nothing here is junk, and the emergency pass is still there when needed.
    let junk = "auto_max_tier = \"junk\"";
    assert_eq!(run("", junk)["cleaned"], 0);
    assert_eq!(run(low, junk)["cleaned"], 2);

    // Your own lists hold even in an emergency.
    assert_eq!(run(low, "check_first = [\"~/tools/usedcache\"]")["cleaned"], 1);

    let capped = run(low, "guard_escalate = false");
    assert_eq!(capped["cleaned"], 1, "{capped}");
    assert!(capped["message"].as_str().unwrap().contains("stayed at the idle cap"), "{capped}");
    let widened = run(low, "guard_escalate = true");
    assert_eq!(widened["cleaned"], 2, "{widened}");
    assert!(widened["message"].as_str().unwrap().contains("also cleaned items in use"), "{widened}");

    let _ = std::fs::remove_dir_all(&base);
}
