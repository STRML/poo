//! Build output inside generic locations: an `each` path rule that opts in with
//! `params.artifacts_below` reports what artifact rules recognise below its children as items
//! of their own, custom DerivedData folders know the project they were built from, and a
//! `.poo.json` hint names the owner of build output no rule knows.
//! Throwaway HOME, TMPDIR and POO_HOME; nothing real is scanned or cleaned. One test: env vars
//! are process-wide.
#![cfg(unix)]

use poo::catalog;
use poo::config::Config;
use poo::model::*;
use poo::scan::{self, ScanOptions};
use std::path::Path;

fn derived_data(dir: &Path, workspace_plist: Option<&Path>, pif_workspace: Option<&Path>) {
    for d in ["Build/Products/Debug", "Logs/Build", "Index.noindex", "ModuleCache.noindex"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    std::fs::write(dir.join("Build/Products/Debug/App"), vec![1u8; 400_000]).unwrap();
    if let Some(ws) = workspace_plist {
        std::fs::write(
            dir.join("info.plist"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>WorkspacePath</key><string>{}</string></dict></plist>"#,
                ws.display()
            ),
        )
        .unwrap();
    }
    if let Some(ws) = pif_workspace {
        let pif = dir.join("Build/Intermediates.noindex/XCBuildData/PIFCache/workspace");
        std::fs::create_dir_all(&pif).unwrap();
        let json = serde_json::json!({"guid": "x", "name": "App", "path": ws.join("project.xcworkspace"), "projects": []});
        std::fs::write(pif.join("WORKSPACE@v11_hash=abc-json"), json.to_string()).unwrap();
    }
}

fn hint(dir: &Path, v: serde_json::Value) {
    std::fs::write(dir.join(".poo.json"), v.to_string()).unwrap();
}

#[test]
fn artifacts_below_generic_locations_are_their_own_items() {
    let base = std::env::temp_dir().join(format!("poo-nested-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let base = std::fs::canonicalize(&base).unwrap();
    let home = base.join("home");
    let tmp = base.join("tmp");
    let cache = home.join(".cache/check");
    let dd = cache.join("derived-data");
    let live = home.join("work/live/App.xcodeproj");
    for d in [&home, &tmp, &dd, &live, &base.join("poo/config"), &base.join("root")] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(cache.join("history.jsonl"), vec![b'x'; 2000]).unwrap();
    // One per worktree: a live one (info.plist), one whose worktree is gone (only the PIF
    // cache says where it came from), and one that says nothing.
    derived_data(&dd.join("aaaa1111-ios"), Some(&live), None);
    derived_data(&dd.join("bbbb2222-ios"), None, Some(&home.join("work/removed/App.xcodeproj")));
    derived_data(&dd.join("cccc3333-macos"), None, None);
    // An agent's -derivedDataPath in $TMPDIR is build output, not a temp file.
    derived_data(&tmp.join("agent-dd"), Some(&home.join("work/gone2/App.xcodeproj")), None);
    // A hint names the worktree it was built for, and wins over info.plist.
    derived_data(&dd.join("dddd4444-ios"), Some(&live), None);
    hint(&dd.join("dddd4444-ios"), serde_json::json!({"owner": home.join("work/wt-gone"), "kind": "xcode-derived-data", "rebuild": "bun run check"}));
    // Build output no rule knows, found only by its hint; one says it holds data, one tries
    // to call itself junk, and one sits in a source folder.
    let lab = cache.join("lab");
    for (name, extra) in [("out-gone", serde_json::json!({})), ("out-data", serde_json::json!({"cost": "data"})), ("out-junk", serde_json::json!({"cost": "none"}))] {
        let d = lab.join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("blob"), vec![3u8; 300_000]).unwrap();
        let mut h = serde_json::json!({"owner": home.join("work/lab-gone"), "kind": "lab-build"});
        h.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        hint(&d, h);
    }
    std::fs::create_dir_all(lab.join("src")).unwrap();
    std::fs::write(lab.join("src/package.json"), "{}").unwrap();
    hint(&lab.join("src"), serde_json::json!({"owner": home.join("nowhere")}));
    // A checkout in the cache is never searched.
    std::fs::create_dir_all(cache.join("clone/.git")).unwrap();
    derived_data(&cache.join("clone/dd"), None, None);

    std::fs::write(base.join("poo/config/config.toml"), "[scan]\nmin_item_bytes = 1\n").unwrap();
    std::env::set_var("HOME", &home);
    std::env::set_var("TMPDIR", &tmp);
    std::env::set_var("POO_HOME", base.join("poo"));

    let cfg = Config::load().unwrap();
    let cat = catalog::load(&cfg);
    assert!(cat.errors.is_empty(), "{:?}", cat.errors);
    let opts = ScanOptions { roots: Some(vec![base.join("root")]), no_providers: true, ..Default::default() };
    let report = scan::scan(&cfg, &cat, &opts);
    let at = |p: &Path| report.items.iter().find(|i| Path::new(&i.path) == p).cloned();
    let dump = || report.items.iter().map(|i| format!("{} {} {}", i.rule, i.path, i.bytes)).collect::<Vec<_>>().join("\n");

    // Each DerivedData folder is an item; the cache folder keeps only the rest.
    for name in ["aaaa1111-ios", "bbbb2222-ios", "cccc3333-macos"] {
        let i = at(&dd.join(name)).unwrap_or_else(|| panic!("no item for {}:\n{}", name, dump()));
        assert_eq!(i.rule, "xcode.custom-derived-data");
        assert!(i.bytes >= 400_000);
    }
    let parent = at(&cache).unwrap_or_else(|| panic!("no item for the cache folder:\n{}", dump()));
    assert_eq!(parent.rule, "system.xdg-cache");
    // It keeps history.jsonl and the checkout's folder, not the three DerivedData folders.
    assert!(parent.bytes >= 400_000 && parent.bytes < 800_000, "children are subtracted from the parent: {}", parent.bytes);
    assert!(at(&cache.join("clone/dd")).is_none(), "nothing inside a checkout:\n{}", dump());

    // Where each came from.
    let a = at(&dd.join("aaaa1111-ios")).unwrap();
    assert_eq!(a.meta.get("workspace").and_then(|v| v.as_str()), Some(live.to_str().unwrap()));
    assert_ne!(a.tier, Tier::Cold);
    assert!(!a.reasons.iter().any(|r| r.contains("no longer exists")), "{:?}", a.reasons);
    let b = at(&dd.join("bbbb2222-ios")).unwrap();
    assert_eq!(b.meta.get("workspace").and_then(|v| v.as_str()), home.join("work/removed/App.xcodeproj").to_str());
    assert_eq!(b.tier, Tier::Cold, "{:?}", b.reasons);
    assert!(b.reasons.iter().any(|r| r.contains("no longer exists")), "{:?}", b.reasons);
    assert!(b.risks.is_empty(), "an orphan is safe: {:?}", b.risks);
    let c = at(&dd.join("cccc3333-macos")).unwrap();
    assert!(c.meta.get("workspace").is_none() && c.tier != Tier::Cold, "{:?} {:?}", c.tier, c.reasons);

    let d = at(&dd.join("dddd4444-ios")).unwrap();
    assert_eq!(d.rule, "xcode.custom-derived-data", "specific rules win over the hint rule");
    assert_eq!(d.tier, Tier::Cold, "{:?}", d.reasons);
    assert!(d.reasons.iter().any(|r| r.contains("wt-gone") && r.contains(".poo.json")), "{:?}", d.reasons);
    assert_eq!(d.rebuild.as_deref(), Some("bun run check"));
    assert_eq!(d.meta["hint"]["kind"], "xcode-derived-data");
    let g = at(&lab.join("out-gone")).unwrap_or_else(|| panic!("no item for hinted output:\n{}", dump()));
    assert_eq!((g.rule.as_str(), g.tier), ("hint.folder", Tier::Cold), "{:?}", g.reasons);
    assert_eq!(at(&lab.join("out-data")).unwrap().tier, Tier::Protected, "a hint can say it holds data");
    let j = at(&lab.join("out-junk")).unwrap();
    assert_eq!((j.cost, j.tier), (Cost::Rebuild, Tier::Cold), "a hint cannot make something junk");
    assert!(at(&lab.join("src")).is_none(), "a source folder never matches by its hint:\n{}", dump());

    let t = at(&tmp.join("agent-dd")).unwrap_or_else(|| panic!("no item for the temp DerivedData:\n{}", dump()));
    assert_eq!(t.rule, "xcode.custom-derived-data", "it takes the artifact rule instead of junk.temp");
    assert_eq!(t.tier, Tier::Cold, "{:?}", t.reasons);

    // The orphan cleans in safe mode, and clean re-checks that it still is DerivedData.
    let o = poo::clean::CleanOptions::default();
    poo::clean::admit(&b, &cat, &o, &[]).expect("orphan admitted");

    let _ = std::fs::remove_dir_all(&base);
}
