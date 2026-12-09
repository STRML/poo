//! Hints agents leave: the registry (output where poo does not look), checkout hints in the
//! git dir (status, declared outputs, paths that hold work), a live pid, and staleness: a
//! hint that work or time has overtaken is not believed. Throwaway HOME, TMPDIR and POO_HOME;
//! nothing real is scanned or cleaned. One test: env vars are process-wide.
#![cfg(unix)]

use poo::catalog;
use poo::config::Config;
use poo::model::*;
use poo::providers::git::git;
use poo::scan::{self, ScanOptions};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime};

/// Sets the mtime of a path and everything inside it to `days` ago.
fn age(p: &Path, days: u64) {
    let t = SystemTime::now() - Duration::from_secs(days * 86400);
    let md = std::fs::symlink_metadata(p).unwrap();
    if md.is_dir() {
        for e in std::fs::read_dir(p).unwrap().flatten() {
            age(&e.path(), days);
        }
    }
    if !md.file_type().is_symlink() {
        std::fs::File::open(p).unwrap().set_modified(t).unwrap();
    }
}

fn write(p: &Path, bytes: usize) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, vec![7u8; bytes]).unwrap();
}

fn json(p: &Path, v: serde_json::Value) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, v.to_string()).unwrap();
}

#[test]
fn hints_inform_but_never_decide_alone() {
    let base = std::env::temp_dir().join(format!("poo-hints-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let base = std::fs::canonicalize(&base).unwrap();
    let home = base.join("home");
    let dev = home.join("dev");
    let repo = dev.join("app");
    let poo_home = base.join("poo");
    for d in [&repo, &base.join("tmp"), &poo_home.join("config")] {
        std::fs::create_dir_all(d).unwrap();
    }
    let run = |args: &[&str]| assert!(git(&repo, args, 20).is_some(), "git {:?}", args);
    run(&["init", "--quiet", "-b", "main"]);
    write(&repo.join("src/main.rs"), 10);
    run(&["add", "."]);
    run(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--quiet", "-m", "init"]);
    let admin = |name: &str| repo.join(".git/worktrees").join(name).join("poo.json");
    let wt = |name: &str| {
        run(&["worktree", "add", "--quiet", "-b", name, &format!("../{}", name)]);
        dev.join(name)
    };

    // Done, with its build output declared: the output is an item, the checkout is clean.
    let done = wt("wt-done");
    write(&done.join("out/bin"), 300_000);
    // Active, written today: an agent is there.
    let active = wt("wt-active");
    // "Active" from four days ago: a crashed agent.
    let stale = wt("wt-stale");
    // "Done", but work continued after the hint.
    let redo = wt("wt-redo");
    // Untracked notes its agent says hold work.
    let keep = wt("wt-keep");
    write(&keep.join("notes/plan.md"), 100);
    for p in [&done, &active, &stale, &redo, &keep] {
        age(p, 3);
    }
    age(&repo.join(".git"), 3);
    write(&redo.join("src/more.rs"), 10);
    age(&redo.join("src/more.rs"), 1);
    run(&["-C", &redo.to_string_lossy(), "add", "."]);
    run(&["-C", &redo.to_string_lossy(), "-c", "user.name=t", "-c", "user.email=t@t", "commit", "--quiet", "-m", "more"]);
    age(&repo.join(".git/worktrees/wt-redo"), 1);

    json(&admin("wt-done"), serde_json::json!({"by": "claude", "status": "done", "task": "fix login", "outputs": ["out", "src"]}));
    json(&admin("wt-active"), serde_json::json!({"by": "codex", "status": "active"}));
    json(&admin("wt-stale"), serde_json::json!({"by": "codex", "status": "active"}));
    age(&admin("wt-stale"), 4);
    json(&admin("wt-redo"), serde_json::json!({"by": "claude", "status": "done"}));
    age(&admin("wt-redo"), 2);
    json(&admin("wt-keep"), serde_json::json!({"by": "claude", "status": "keep", "keep_paths": ["notes"]}));

    // The registry: output where poo does not look, and output a live process uses.
    let scratch = home.join("scratch");
    let dd = scratch.join("agent-dd");
    for d in ["Build/Products", "Logs/Build", "ModuleCache.noindex"] {
        std::fs::create_dir_all(dd.join(d)).unwrap();
    }
    write(&dd.join("Build/Products/App"), 300_000);
    write(&scratch.join("expired/blob"), 300_000);
    write(&scratch.join("busy/blob"), 300_000);
    write(&scratch.join("fresh/blob"), 300_000);
    age(&scratch, 2);
    let me = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_string();
    json(
        &poo_home.join("config/hints/agent.json"),
        serde_json::json!([
            {"path": dd, "owner": dev.join("wt-removed"), "by": "claude", "kind": "xcode-derived-data", "rebuild": "xcodebuild -derivedDataPath ..."},
            {"path": scratch.join("expired"), "expires": "2020-01-01"},
            {"path": scratch.join("busy"), "pid": std::process::id(), "process": me, "expires": "2020-01-01"},
            {"path": scratch.join("fresh"), "idle_hours": 72},
            {"path": repo, "kind": "a checkout is never taken"},
        ]),
    );

    std::fs::write(poo_home.join("config/config.toml"), "[scan]\nmin_item_bytes = 1\nlanded_idle_hours = 720\nworktree_idle_hours = 720\n").unwrap();
    std::env::set_var("HOME", &home);
    std::env::set_var("TMPDIR", base.join("tmp"));
    std::env::set_var("POO_HOME", &poo_home);

    let cfg = Config::load().unwrap();
    let cat = catalog::load(&cfg);
    assert!(cat.errors.is_empty(), "{:?}", cat.errors);
    let opts = ScanOptions { roots: Some(vec![dev.clone()]), no_providers: true, ..Default::default() };
    let report = scan::scan(&cfg, &cat, &opts);
    let dump = || report.items.iter().map(|i| format!("{} {} {:?} {:?}", i.rule, i.path, i.tier, i.reasons)).collect::<Vec<_>>().join("\n");
    let at = |p: &Path| report.items.iter().find(|i| Path::new(&i.path) == p).cloned().unwrap_or_else(|| panic!("no item for {}:\n{}", p.display(), dump()));
    let none_at = |p: &Path| assert!(!report.items.iter().any(|i| Path::new(&i.path) == p), "unexpected item {}:\n{}", p.display(), dump());

    // Declared output: its own item, owned by the checkout; tracked paths are never taken.
    let out = at(&done.join("out"));
    assert_eq!(out.rule, "hint.declared");
    assert_eq!(out.project.as_deref(), done.to_str());
    assert_eq!(out.meta["hint"]["by"], "claude");
    none_at(&done.join("src"));
    // Done and landed: cold now, without the 720h wait. Its output goes too.
    let w = at(&done);
    assert_eq!(w.meta.get("dirty").and_then(|v| v.as_bool()), Some(false), "declared output is not uncommitted work");
    assert_eq!(w.tier, Tier::Cold, "{:?}", w.reasons);
    assert!(w.reasons.iter().any(|r| r.contains("claude marked the task done")), "{:?}", w.reasons);
    assert_eq!(out.tier, Tier::Cold, "{:?}", out.reasons);

    // Active and fresh: someone is there.
    let a = at(&active);
    assert_ne!(a.tier, Tier::Cold);
    assert!(a.risks.iter().any(|r| r.tag == "agent-active"), "{:?}", a.risks);
    // Active but four days old: not believed, and said so.
    let s = at(&stale);
    assert!(!s.risks.iter().any(|r| r.tag == "agent-active"), "{:?}", s.risks);
    assert!(s.reasons.iter().any(|r| r.contains("says codex is active, but it was written")), "{:?}", s.reasons);
    // Done, then more commits: not believed.
    let r = at(&redo);
    assert!(r.reasons.iter().any(|x| x.contains("work continued after")), "{:?}", r.reasons);
    assert!(!r.reasons.iter().any(|x| x.contains("marked the task done")), "{:?}", r.reasons);
    // Paths that hold work: a human looks first.
    let k = at(&keep);
    assert_eq!(k.tier, Tier::Review, "{:?}", k.reasons);
    assert!(k.risks.iter().any(|r| r.tag == "kept-by-hint"), "{:?}", k.risks);

    // Registry: the specific rule wins, the owner is gone, so it is an orphan.
    let d = at(&dd);
    assert_eq!(d.rule, "xcode.custom-derived-data");
    assert_eq!(d.tier, Tier::Cold, "{:?}", d.reasons);
    assert!(d.reasons.iter().any(|r| r.contains("wt-removed")), "{:?}", d.reasons);
    assert_eq!(d.rebuild.as_deref(), Some("xcodebuild -derivedDataPath ..."));
    let e = at(&scratch.join("expired"));
    assert_eq!((e.rule.as_str(), e.tier), ("hint.declared", Tier::Cold), "{:?}", e.reasons);
    // A live process the hint names wins over its expiry.
    let b = at(&scratch.join("busy"));
    assert_eq!(b.tier, Tier::Hot, "{:?}", b.reasons);
    // Idle for 2 days of the 72 hours it asked for: not yet.
    assert_ne!(at(&scratch.join("fresh")).tier, Tier::Cold);
    assert!(!report.items.iter().any(|i| i.path == repo.to_string_lossy() && i.rule == "hint.declared"), "a checkout is never declared output");

    // Cleaning re-checks the hint: once the registry drops it, the item is refused.
    let o = poo::clean::CleanOptions::default();
    poo::clean::admit(&e, &cat, &o, &[]).expect("declared and expired");
    let procs = poo::procs::list();
    let danger = poo::clean::CleanOptions { mode: RiskLevel::Danger, ..Default::default() };
    let warned = poo::clean::admit(&b, &cat, &danger, &procs).unwrap();
    assert!(warned.iter().any(|w| w.contains("is using it, says its hint")), "the clean-time check sees the live pid: {:?}", warned);
    assert!(poo::clean::admit(&b, &cat, &o, &procs).is_err());

    let live_hint = Path::new(&d.path).join(".poo.json");
    json(&live_hint, serde_json::json!({"pid": std::process::id()}));
    let warnings = poo::clean::admit(&d, &cat, &danger, &procs).unwrap();
    assert!(warnings.iter().any(|w| w.contains("is using it, says its hint")), "{warnings:?}");

    let config_path = poo_home.join("config/config.toml");
    let enabled_config = std::fs::read_to_string(&config_path).unwrap();
    std::fs::write(&config_path, format!("{enabled_config}\n[hints]\nenabled = false\n")).unwrap();
    let disabled = Config::load().unwrap();
    let disabled_cat = catalog::load(&disabled);
    let cached_item = |p: &Path| {
        let out = Command::new(env!("CARGO_BIN_EXE_poo"))
            .args(["rules", "explain", p.to_str().unwrap(), "--json"])
            .output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["in_report_as"].clone()
    };
    scan::save_report(&report).unwrap();
    assert!(cached_item(&dd).is_null(), "cached report kept registry output");

    let mut legacy = report.clone();
    for item in &mut legacy.items {
        item.meta.remove("via_hint");
    }
    scan::save_report(&legacy).unwrap();
    assert_eq!(cached_item(&dd)["rule"], "xcode.custom-derived-data");
    assert!(cached_item(&scratch.join("expired")).is_null());

    let quiet = scan::scan(&disabled, &disabled_cat, &opts);
    for p in [dd, scratch.join("expired"), done.join("out")] {
        assert!(!quiet.items.iter().any(|i| Path::new(&i.path) == p), "hint still found {}", p.display());
    }
    let quiet_at = |p: &Path| quiet.items.iter().find(|i| Path::new(&i.path) == p).unwrap();
    let a = quiet_at(&active);
    assert!(a.risks.iter().any(|r| r.tag == "agent-active"), "{a:?}");
    let k = quiet_at(&keep);
    assert_eq!(k.tier, Tier::Review, "{k:?}");
    assert!(k.risks.iter().any(|r| r.tag == "kept-by-hint"), "{k:?}");
    assert!(k.reasons.iter().any(|r| r.contains("asks to keep this checkout")), "{k:?}");
    let quiet_done = quiet_at(&done);
    assert_ne!(quiet_done.tier, Tier::Cold, "{quiet_done:?}");
    assert!(!quiet_done.reasons.iter().any(|r| r.contains("marked the task done")), "{quiet_done:?}");
    assert!(quiet_done.meta["hint"]["outputs"].is_null(), "{quiet_done:?}");
    assert!(poo::clean::admit(&e, &disabled_cat, &danger, &procs).is_err());
    let warnings = poo::clean::admit(&d, &disabled_cat, &danger, &procs).unwrap();
    assert!(warnings.iter().any(|w| w.contains("is using it, says its hint")), "{warnings:?}");
    std::fs::remove_file(live_hint).unwrap();
    std::fs::write(&config_path, enabled_config).unwrap();

    json(&poo_home.join("config/hints/agent.json"), serde_json::json!([]));
    let err = poo::clean::admit(&e, &cat, &o, &[]).unwrap_err();
    assert!(err.contains("hint no longer holds"), "{}", err);
    // And a declared output that git starts tracking is no longer build output.
    run(&["-C", &done.to_string_lossy(), "add", "-f", "out"]);
    let err = poo::clean::admit(&out, &cat, &o, &[]).unwrap_err();
    assert!(err.contains("git tracks"), "{}", err);

    // `poo hint` writes the same files: it merges, stores outputs relative, refuses a checkout.
    let mut w = poo::hints::Write { outputs: vec![done.join("out2").to_string_lossy().into()], ..Default::default() };
    w.fields.insert("status".into(), "active".into());
    let (_, f, v) = poo::hints::write_checkout(&done.join("src"), &mut w).unwrap();
    assert_eq!(f, admin("wt-done"));
    assert_eq!((v["status"].as_str(), v["by"].as_str()), (Some("active"), Some("claude")));
    assert_eq!(v["outputs"], serde_json::json!(["out", "src", "out2"]));
    assert!(poo::hints::write_artifact(&done, &mut Default::default(), false).is_err());
    let (f, v) = poo::hints::write_artifact(&scratch.join("fresh"), &mut Default::default(), true).unwrap();
    assert!(f.starts_with(poo_home.join("config/hints")));
    assert_eq!(v["path"].as_str(), scratch.join("fresh").to_str());

    let _ = std::fs::remove_dir_all(&base);
}
