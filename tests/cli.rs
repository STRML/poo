//! The `poo` binary as people and scripts meet it: help, errors and exit codes.
//! Nothing here scans past a throwaway HOME (`POO_ISOLATED`).

use std::process::Command;

fn poo(args: &[&str], cols: &str) -> std::process::Output {
    // An empty, isolated home keeps the commands that scan (`ls`, `show`) quick and off real
    // files: no Homebrew, simctl or system-wide paths.
    let home = std::env::temp_dir().join(format!("poo-cli-test-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    Command::new(env!("CARGO_BIN_EXE_poo"))
        .args(args)
        .env("HOME", &home)
        .env("POO_HOME", home.join(".poo"))
        .env("POO_ISOLATED", "1")
        .env("POO_NO_UPDATE_CHECK", "1")
        .env("COLUMNS", cols)
        .env_remove("NO_COLOR")
        .output()
        .unwrap()
}

fn widest(s: &str) -> usize {
    s.lines().map(|l| l.chars().count()).max().unwrap_or(0)
}

#[test]
fn help_is_grouped_and_fits_80_columns() {
    let o = poo(&["--help"], "80");
    assert!(o.status.success());
    let h = String::from_utf8(o.stdout).unwrap();
    for heading in ["Look:", "Clean:", "Keep it tidy:", "Agents:", "Set up and extend:", "Options:"] {
        assert!(h.contains(heading), "--help has no `{}` section:\n{}", heading, h);
    }
    assert!(widest(&h) <= 80, "--help is wider than 80 columns:\n{}", h);
    assert!(!h.contains("\x1b["), "--help to a pipe has escape codes");
}

#[test]
fn piped_errors_are_json_with_hints_and_exit_codes() {
    let o = poo(&["show", "nope-not-an-id"], "80");
    assert_eq!(o.status.code(), Some(3));
    let e: serde_json::Value = serde_json::from_slice(&o.stderr).unwrap();
    assert_eq!(e["error"]["kind"], "not_found");
    assert!(e["error"]["hint"].as_str().is_some_and(|h| h.contains("poo ls")));

    let o = poo(&["ls", "no-such-bucket", "--text"], "80");
    assert_eq!(o.status.code(), Some(2));
    let err = String::from_utf8(o.stderr).unwrap();
    assert!(err.starts_with("error: unknown bucket"), "{}", err);
    assert!(err.contains("hint: buckets:"), "{}", err);
}

#[test]
fn unknown_command_suggests_the_close_one() {
    let o = poo(&["lss"], "80");
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("'ls'"));
}

fn poo_in(home: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_poo"))
        .args(args)
        .env("HOME", home)
        .env("POO_HOME", home.join(".poo"))
        .env("POO_ISOLATED", "1")
        .env("POO_NO_UPDATE_CHECK", "1")
        .env("POO_AGENT", "0")
        .env("COLUMNS", "80")
        .output()
        .unwrap()
}

fn usage_error(o: &std::process::Output) -> String {
    let err = String::from_utf8_lossy(&o.stderr).to_string();
    assert_eq!(o.status.code(), Some(2), "{}", err);
    err
}

#[test]
fn typos_in_ids_fail_with_the_close_one() {
    let err = usage_error(&poo(&["integration", "install", "claud", "--text"], "80"));
    assert!(err.contains("unknown agent `claud`; did you mean `claude`?") && err.contains("hint: agents: claude, codex"), "{}", err);
    let err = usage_error(&poo(&["hooks", "install", "codx", "--text"], "80"));
    assert!(err.contains("did you mean `codex`?"), "{}", err);
    let err = usage_error(&poo(&["mods", "enable", "nope", "--text"], "80"));
    assert!(err.contains("unknown mod `nope`") && err.contains("hint: mods: core"), "{}", err);
    let err = usage_error(&poo(&["config", "set", "foo.bar", "1", "--text"], "80"));
    assert!(err.contains("unknown setting `foo.bar`") && err.contains("poo config keys") && !err.contains("expected one of"), "{}", err);
    let err = usage_error(&poo(&["config", "get", "safety.kep", "--text"], "80"));
    assert!(err.contains("did you mean `safety.keep`?"), "{}", err);
    let err = usage_error(&poo(&["roots", "add", "/no/such/poo/dir", "--text"], "80"));
    assert!(err.contains("does not exist") && err.contains("hint: pass a folder"), "{}", err);
    let err = usage_error(&poo(&["projects", "set", "/no/such/poo/dir", "stale", "--text"], "80"));
    assert!(err.contains("does not exist"), "{}", err);
    // An unknown backup is not found, not "needs --yes".
    let o = poo(&["backups", "restore", "nope", "--text"], "80");
    assert_eq!(o.status.code(), Some(3), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn folders_turned_down_in_setup_stay_out() {
    let home = std::env::temp_dir().join(format!("poo-cli-roots-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("dev")).unwrap();
    std::fs::create_dir_all(home.join(".poo/config")).unwrap();
    let roots = |home: &std::path::Path| -> serde_json::Value { serde_json::from_slice(&poo_in(home, &["roots", "--json"]).stdout).unwrap() };
    assert!(roots(&home)["roots"].as_array().unwrap().iter().any(|r| r.as_str().unwrap().ends_with("/dev")));
    // What `poo setup` writes when ~/dev is turned down.
    std::fs::write(home.join(".poo/config/config.toml"), "[scan]\nexclude = [\"~/dev\"]\n").unwrap();
    assert_eq!(roots(&home)["roots"], serde_json::json!([]));
    // Adding it on purpose takes it back out of the exclusions.
    let o = poo_in(&home, &["roots", "add", "~/dev", "--json"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(roots(&home)["roots"].as_array().unwrap().iter().any(|r| r.as_str().unwrap().ends_with("/dev")));
    let cfg = std::fs::read_to_string(home.join(".poo/config/config.toml")).unwrap();
    assert!(!cfg.contains("exclude"), "{}", cfg);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn scan_root_walks_only_that_folder() {
    let home = std::env::temp_dir().join(format!("poo-cli-root-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let sandbox = home.join("sandbox/app");
    std::fs::create_dir_all(sandbox.join("target/debug")).unwrap();
    std::fs::write(sandbox.join("Cargo.toml"), "[package]\nname = \"app\"\n").unwrap();
    std::fs::write(sandbox.join("target/debug/big"), vec![1u8; 3_000_000]).unwrap();
    // A global cache that a default scan would list.
    std::fs::create_dir_all(home.join("Library/Caches/com.example.app")).unwrap();
    std::fs::write(home.join("Library/Caches/com.example.app/blob"), vec![1u8; 3_000_000]).unwrap();
    let o = poo_in(&home, &["scan", "--root", sandbox.parent().unwrap().to_str().unwrap(), "--json"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let o = poo_in(&home, &["ls", "-n", "0", "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let paths: Vec<&str> = v["items"].as_array().unwrap().iter().map(|i| i["path"].as_str().unwrap()).collect();
    let root = std::fs::canonicalize(home.join("sandbox")).unwrap();
    assert!(paths.iter().any(|p| p.ends_with("app/target")), "{:?}", paths);
    assert!(paths.iter().all(|p| p.starts_with(root.to_str().unwrap())), "outside the root: {:?}", paths);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn status_words_from_ls_work_as_tier_filters() {
    for t in ["unused", "in use", "in-use", "check-first", "cold"] {
        let o = poo(&["ls", "--tier", t, "--text"], "80");
        assert!(o.status.success(), "--tier {}: {}", t, String::from_utf8_lossy(&o.stderr));
    }
    let o = poo(&["ls", "--tier", "nope", "--text"], "80");
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("unused, idle, in-use, active-now, check-first, kept"));
}

#[test]
fn sizes_need_a_unit() {
    for args in [&["free", "20", "--dry-run", "--text"][..], &["ls", "--min", "500", "--text"], &["plan", "emergency", "--free", "20", "--text"]] {
        let o = poo(args, "80");
        assert_eq!(o.status.code(), Some(2), "{:?}", args);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(err.contains("`") && err.contains("needs a unit") && err.contains("hint: try 20G or 500M"), "{:?}: {}", args, err);
    }
}

#[test]
fn rules_explain_and_show_have_a_text_view() {
    let o = poo(&["rules", "explain", "/no/such/poo/path", "--text"], "80");
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "No rule matches /no/such/poo/path (it does not exist).");
    assert!(o.stderr.is_empty(), "noise on stderr: {}", String::from_utf8_lossy(&o.stderr));

    let o = poo(&["rules", "show", "rust.target", "--text"], "80");
    assert!(o.status.success());
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.starts_with("rust.target  "), "{}", out);
    assert!(out.contains("comes back with cargo build"), "{}", out);
    assert!(!out.contains('{'), "still JSON: {}", out);
}
