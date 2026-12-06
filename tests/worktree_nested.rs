//! A worktree's folders can hold other checkouts: an agent's worktree under an ignored
//! .claude/worktrees/, a clone in an ignored vendor/, a submodule. Removing the worktree
//! removes them too, so their uncommitted work and local commits must stop the clean, and
//! the scan must say so. Everything runs in a throwaway HOME and POO_HOME. One test: env
//! vars are process-wide.
#![cfg(unix)]

use poo::catalog;
use poo::clean::{self, CleanOptions};
use poo::config::Config;
use poo::model::*;
use poo::scan::{self, ScanOptions};
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "protocol.file.allow=always", "-c", "init.defaultBranch=main", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit(dir: &Path, file: &str, text: &str) {
    std::fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-qm", file]);
}

fn worktree_item(report: &Report, wt: &Path) -> Item {
    let p = wt.to_string_lossy();
    report.items.iter().find(|i| i.path == p).unwrap_or_else(|| panic!("no item for {}", p)).clone()
}

#[test]
fn nested_checkouts_and_submodules_stop_a_worktree_clean() {
    let base = std::env::temp_dir().join(format!("poo-nested-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let base = std::fs::canonicalize(&base).unwrap();
    let home = base.join("home");
    let dev = home.join("dev");
    for d in [&dev, &base.join("poo/config")] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(base.join("poo/config/config.toml"), "[scan]\nmin_item_bytes = 1\n").unwrap();
    std::env::set_var("HOME", &home);
    std::env::set_var("POO_HOME", base.join("poo"));
    std::env::set_var("POO_CLEAN_ONLY_UNDER", &home);
    std::env::set_var("POO_NO_TELEMETRY", "1");
    std::env::remove_var("POO_STATE_DIR");
    std::env::remove_var("POO_READ_ONLY");
    let cfg = Config::load().unwrap();
    let cat = catalog::load(&cfg);
    assert!(cat.errors.is_empty(), "{:?}", cat.errors);

    // An upstream library, published through a bare remote.
    git(&base, &["init", "-q", "--bare", "lib.git"]);
    git(&base, &["clone", "-q", "lib.git", "lib"]);
    let lib = base.join("lib");
    commit(&lib, "lib.rs", "pub fn f() {}\n");
    git(&lib, &["push", "-q", "-u", "origin", "main"]);
    let lib_url = base.join("lib.git").to_string_lossy().to_string();

    // The repo ignores .claude/worktrees/ and vendor/, and has lib as a submodule.
    let repo = dev.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join(".gitignore"), ".claude/worktrees/\nvendor/\n").unwrap();
    commit(&repo, "main.rs", "fn main() {}\n");
    git(&repo, &["submodule", "add", "-q", &lib_url, "sub"]);
    git(&repo, &["commit", "-qm", "sub"]);

    let wt = dev.join("repo-w");
    git(&repo, &["worktree", "add", "-q", "--detach", &wt.to_string_lossy(), "main"]);
    git(&wt, &["submodule", "update", "-q", "--init"]);
    // N: another worktree of the same repo, inside W's ignored .claude/worktrees/, with edits.
    let n = wt.join(".claude/worktrees/n");
    git(&repo, &["worktree", "add", "-q", "--detach", &n.to_string_lossy(), "main"]);
    std::fs::write(n.join("main.rs"), "fn main() { edited() }\n").unwrap();
    // A clone in vendor/ with a commit that exists nowhere else.
    git(&wt, &["clone", "-q", &lib_url, "vendor/lib"]);
    let vendored = wt.join("vendor/lib");
    commit(&vendored, "local.rs", "// only here\n");

    // The scan says so on W, and W is not offered as an easy clean.
    let opts = ScanOptions { roots: Some(vec![dev.clone()]), no_providers: true, ..Default::default() };
    let report = scan::scan(&cfg, &cat, &opts);
    let item = worktree_item(&report, &wt);
    let nested: Vec<&Risk> = item.risks.iter().filter(|r| r.tag == "nested-checkout").collect();
    assert!(nested.iter().any(|r| r.message.contains(".claude/worktrees/n")), "{:?}", item.risks);
    assert!(nested.iter().any(|r| r.message.contains("vendor/lib") && r.message.contains("1 commit")), "{:?}", item.risks);
    assert!(nested.iter().all(|r| r.level == RiskLevel::Danger));
    assert!(item.tier.rank() >= Tier::Review.rank(), "{:?}", item.tier);

    // A clean by id, even with --include-in-use and a report that missed it, keeps both.
    let mut stale = item.clone();
    stale.risks.retain(|r| r.tag != "nested-checkout");
    stale.tier = Tier::Cold;
    let force = CleanOptions { mode: RiskLevel::Force, ..Default::default() };
    let res = clean::clean(&[stale.clone()], &cat, &force);
    assert_eq!(res.results[0].status, "skipped", "{:?}", res.results[0]);
    let why = res.results[0].reason.clone().unwrap();
    assert!(why.contains("another") && why.contains("--dangerously-include-protected"), "{}", why);
    assert!(n.join("main.rs").exists() && vendored.join("local.rs").exists(), "nested work survived");
    assert!(wt.join("main.rs").exists());

    // A clean linked worktree of the same repo still stops it: removing it here would leave
    // git's worktree records pointing at nothing.
    git(&n, &["checkout", "-q", "--", "main.rs"]);
    git(&vendored, &["push", "-q", "origin", "main"]);
    let res = clean::clean(&[stale.clone()], &cat, &force);
    assert_eq!(res.results[0].status, "skipped", "{:?}", res.results[0]);
    assert!(res.results[0].reason.as_deref().unwrap().contains(".claude/worktrees/n"), "{:?}", res.results[0]);
    git(&repo, &["worktree", "remove", &n.to_string_lossy()]);

    // Submodule edits, and submodule branches on no remote, live in W's git dir: refused.
    let sub = wt.join("sub");
    std::fs::write(sub.join("lib.rs"), "pub fn g() {}\n").unwrap();
    let res = clean::clean(&[stale.clone()], &cat, &force);
    assert_eq!(res.results[0].status, "skipped", "{:?}", res.results[0]);
    assert!(res.results[0].reason.as_deref().unwrap().contains("submodule"), "{:?}", res.results[0]);
    git(&sub, &["checkout", "-q", "-b", "wip"]);
    git(&sub, &["commit", "-qam", "wip"]);
    git(&sub, &["checkout", "-q", "--detach", "origin/main"]);
    let res = clean::clean(&[stale.clone()], &cat, &force);
    assert_eq!(res.results[0].status, "skipped", "{:?}", res.results[0]);
    assert!(res.results[0].reason.as_deref().unwrap().contains("commit"), "{:?}", res.results[0]);
    git(&sub, &["branch", "-qD", "wip"]);

    // Nothing left that lives only here: the worktree goes, nested clone and submodule too.
    let res = clean::clean(&[stale.clone()], &cat, &force);
    assert_eq!(res.results[0].status, "cleaned", "{:?}", res.results[0]);
    assert!(!wt.exists());

    // Danger mode removes work in a nested checkout, and says what it erased.
    let wt2 = dev.join("repo-w2");
    git(&repo, &["worktree", "add", "-q", "--detach", &wt2.to_string_lossy(), "main"]);
    git(&wt2, &["clone", "-q", &lib_url, "vendor/lib"]);
    commit(&wt2.join("vendor/lib"), "local2.rs", "// only here\n");
    let mut item2 = stale.clone();
    item2.path = wt2.to_string_lossy().to_string();
    item2.id = "w2".into();
    let danger = CleanOptions { mode: RiskLevel::Danger, ..Default::default() };
    let res = clean::clean(&[item2], &cat, &danger);
    assert_eq!(res.results[0].status, "cleaned", "{:?}", res.results[0]);
    assert!(res.results[0].warnings.iter().any(|w| w.contains("vendor/lib")), "{:?}", res.results[0]);

    let _ = Command::new("chmod").args(["-R", "u+rwx", &base.to_string_lossy()]).status();
    let _ = std::fs::remove_dir_all(&base);
}
