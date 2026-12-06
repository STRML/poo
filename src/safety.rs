//! The user's own word on what is safe to delete (`[safety]` in config.toml): what poo
//! keeps, cleans only when someone picks it, or treats as disposable. Entries name a folder
//! (and everything inside it), a glob, `bucket:<id>`, `rule:<id>` (globs allowed) or `tag:<tag>`.
//!
//! The scan turns a match into a tier; `clean` checks `keep` and `check_first` again so a
//! report made before you changed the lists cannot remove what you just kept.

use crate::catalog::Catalog;
use crate::config::{Config, SafetyConfig};
use crate::model::Item;
use crate::util::expand;
use anyhow::{bail, Result};
use globset::{Glob, GlobMatcher};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pin {
    Keep,
    CheckFirst,
    Disposable,
}

impl Pin {
    pub fn key(&self) -> &'static str {
        match self {
            Pin::Keep => "safety.keep",
            Pin::CheckFirst => "safety.check_first",
            Pin::Disposable => "safety.disposable",
        }
    }
}

#[derive(Debug, Clone)]
enum Sel {
    /// A folder and everything inside it.
    Path(PathBuf),
    /// A glob matched against the item's path and every folder above it.
    Glob(GlobMatcher),
    Bucket(String),
    Rule(GlobMatcher),
    Tag(String),
}

/// What an item is, for matching.
pub struct Subject<'a> {
    pub path: &'a str,
    pub rule: &'a str,
    pub bucket: &'a str,
    pub tags: &'a [String],
}

impl<'a> Subject<'a> {
    pub fn of(item: &'a Item, tags: &'a [String]) -> Self {
        Subject { path: &item.path, rule: &item.rule, bucket: &item.bucket, tags }
    }
}

fn is_glob(s: &str) -> bool {
    s.contains(['*', '?', '[', '{'])
}

/// Parses one entry. Unknown forms are errors; `validate` also checks ids exist.
fn parse(entry: &str) -> Result<Sel> {
    let e = entry.trim();
    if e.is_empty() {
        bail!("empty entry");
    }
    if let Some(b) = e.strip_prefix("bucket:") {
        return Ok(Sel::Bucket(b.trim().to_string()));
    }
    if let Some(r) = e.strip_prefix("rule:") {
        return Ok(Sel::Rule(Glob::new(r.trim())?.compile_matcher()));
    }
    if let Some(t) = e.strip_prefix("tag:") {
        return Ok(Sel::Tag(t.trim().to_string()));
    }
    if !(e.starts_with('/') || e.starts_with('~') || e.starts_with("**")) {
        bail!("`{}` is not a folder (/… or ~/…), a glob, bucket:<id>, rule:<id> or tag:<tag>", e);
    }
    if is_glob(e) {
        let pat = if let Some(rest) = e.strip_prefix("~/") { format!("{}/{}", crate::util::home().display(), rest) } else { e.to_string() };
        return Ok(Sel::Glob(Glob::new(pat.trim_end_matches('/'))?.compile_matcher()));
    }
    let p = expand(e.trim_end_matches('/'));
    // Match the folder as written and as it resolves (/var is /private/var).
    Ok(Sel::Path(std::fs::canonicalize(&p).unwrap_or(p)))
}

impl Sel {
    fn matches(&self, s: &Subject) -> bool {
        let virt = s.path.contains("://");
        match self {
            Sel::Path(p) => !virt && Path::new(s.path).starts_with(p),
            Sel::Glob(g) => !virt && Path::new(s.path).ancestors().any(|a| g.is_match(a)),
            Sel::Bucket(b) => s.bucket == b,
            Sel::Rule(g) => g.is_match(s.rule),
            Sel::Tag(t) => s.tags.iter().any(|x| x == t),
        }
    }

    /// A folder entry strictly inside `path`: removing `path` would remove it too.
    fn inside(&self, path: &str) -> bool {
        match self {
            Sel::Path(p) => !path.contains("://") && p != Path::new(path) && p.starts_with(path),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct List {
    sels: Vec<(String, Sel)>,
}

impl List {
    fn new(entries: &[String]) -> Self {
        // Bad entries are refused by `poo config add`; one typed by hand is skipped here
        // (and reported by `poo doctor`) rather than stopping every scan.
        List { sels: entries.iter().filter_map(|e| parse(e).ok().map(|s| (e.clone(), s))).collect() }
    }
    fn find(&self, s: &Subject) -> Option<&str> {
        self.sels.iter().find(|(_, sel)| sel.matches(s)).map(|(e, _)| e.as_str())
    }
    fn inside(&self, path: &str) -> Option<&str> {
        self.sels.iter().find(|(_, sel)| sel.inside(path)).map(|(e, _)| e.as_str())
    }
}

/// The compiled `[safety]` lists.
#[derive(Debug, Clone, Default)]
pub struct Safety {
    keep: List,
    check_first: List,
    disposable: List,
}

impl Safety {
    pub fn new(cfg: &SafetyConfig) -> Self {
        Safety { keep: List::new(&cfg.keep), check_first: List::new(&cfg.check_first), disposable: List::new(&cfg.disposable) }
    }

    pub fn is_empty(&self) -> bool {
        self.keep.sels.is_empty() && self.check_first.sels.is_empty() && self.disposable.sels.is_empty()
    }

    /// The entry that keeps this item: it matches, or removing it would remove a kept folder.
    pub fn kept(&self, s: &Subject) -> Option<String> {
        if let Some(e) = self.keep.find(s) {
            return Some(format!("you keep {}", e));
        }
        self.keep.inside(s.path).map(|e| format!("holds {}, which you keep", e))
    }

    pub fn check_first(&self, s: &Subject) -> Option<String> {
        if let Some(e) = self.check_first.find(s) {
            return Some(format!("you check {} first", e));
        }
        self.check_first.inside(s.path).map(|e| format!("holds {}, which you check first", e))
    }

    pub fn disposable(&self, s: &Subject) -> Option<String> {
        self.disposable.find(s).map(|e| format!("you marked {} disposable", e))
    }
}

/// Refuses entries that are malformed or name a bucket, rule or tag poo does not know.
pub fn validate(entry: &str, cat: &Catalog) -> Result<()> {
    match parse(entry)? {
        Sel::Bucket(b) if !cat.buckets.iter().any(|x| x.id == b) => bail!("unknown bucket `{}` (see `poo buckets`)", b),
        Sel::Tag(t) if !cat.rules.iter().any(|r| r.tags.contains(&t)) => bail!("no rule is tagged `{}` (see `poo rules`)", t),
        Sel::Rule(g) if !cat.rules.iter().any(|r| g.is_match(&r.id)) => bail!("no rule matches `{}` (see `poo rules`)", entry.trim()),
        _ => Ok(()),
    }
}

/// Entries in a config that would be skipped, for `poo doctor`.
pub fn invalid(cfg: &SafetyConfig, cat: &Catalog) -> Vec<String> {
    let lists = [("safety.keep", &cfg.keep), ("safety.check_first", &cfg.check_first), ("safety.disposable", &cfg.disposable)];
    lists
        .iter()
        .flat_map(|(k, l)| l.iter().filter_map(move |e| validate(e, cat).err().map(|err| format!("{}: {}", k, err))))
        .collect()
}

/// Changes from `old` to `new` that let poo clean more on its own or earlier. Agents need
/// the user's approval for these; tightening is always allowed.
pub fn loosens(old: &Config, new: &Config) -> Vec<String> {
    let mut out = vec![];
    let tier = |what: &str, a: crate::model::Tier, b: crate::model::Tier, out: &mut Vec<String>| {
        if b.rank() > a.rank() {
            out.push(format!("raises {} from {} to {}", what, a.as_str(), b.as_str()));
        }
    };
    tier("safety.auto_max_tier", old.safety.auto_tier(), new.safety.auto_tier(), &mut out);
    tier("agents.auto_clean_max_tier", old.agents.auto_clean_max_tier, new.agents.auto_clean_max_tier, &mut out);
    for (key, a, b) in [("safety.keep", &old.safety.keep, &new.safety.keep), ("safety.check_first", &old.safety.check_first, &new.safety.check_first)] {
        for e in a.iter().filter(|e| !b.contains(e)) {
            out.push(format!("removes {} from {}", e, key));
        }
    }
    for e in new.safety.disposable.iter().filter(|e| !old.safety.disposable.contains(e)) {
        out.push(format!("adds {} to safety.disposable", e));
    }
    let (o, n) = (&old.scan, &new.scan);
    for (key, a, b) in [
        ("scan.hot_minutes", o.hot_minutes, n.hot_minutes),
        ("scan.warm_days", o.warm_days, n.warm_days),
        ("scan.idle_days", o.idle_days, n.idle_days),
        ("scan.idle_hours", o.idle_hours, n.idle_hours),
        ("scan.landed_idle_hours", o.landed_idle_hours, n.landed_idle_hours),
        ("scan.worktree_idle_hours", o.worktree_idle_hours, n.worktree_idle_hours),
        ("scan.keep_recent_checkouts", o.keep_recent_checkouts as u32, n.keep_recent_checkouts as u32),
    ] {
        if b < a {
            out.push(format!("lowers {} from {} to {}", key, a, b));
        }
    }
    use crate::config::Pace;
    let eagerness = |p: Pace| match p {
        Pace::Relaxed => 0,
        Pace::Default => 1,
        Pace::Eager => 2,
    };
    if eagerness(n.pace) > eagerness(o.pace) {
        out.push(format!("makes scan.pace {}", serde_json::to_value(n.pace).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subj<'a>(path: &'a str, rule: &'a str, bucket: &'a str, tags: &'a [String]) -> Subject<'a> {
        Subject { path, rule, bucket, tags }
    }

    #[test]
    fn folders_cover_what_is_inside() {
        let s = Safety::new(&SafetyConfig { keep: vec!["/nonexistent/dev/app".into()], ..Default::default() });
        assert!(s.kept(&subj("/nonexistent/dev/app/node_modules", "x", "b", &[])).is_some());
        assert!(s.kept(&subj("/nonexistent/dev/application", "x", "b", &[])).is_none());
        // Removing a parent would remove the kept folder.
        assert!(s.kept(&subj("/nonexistent/dev", "x", "b", &[])).unwrap().contains("holds"));
    }

    #[test]
    fn globs_buckets_rules_and_tags() {
        let tags = vec!["ai".to_string()];
        let s = Safety::new(&SafetyConfig {
            check_first: vec!["/nonexistent/**/fixtures".into(), "bucket:models".into(), "rule:xcode.*".into(), "tag:ai".into()],
            ..Default::default()
        });
        assert!(s.check_first(&subj("/nonexistent/dev/a/fixtures/node_modules", "x", "b", &[])).is_some());
        assert!(s.check_first(&subj("/elsewhere", "x", "models", &[])).is_some());
        assert!(s.check_first(&subj("/elsewhere", "xcode.derived-data", "b", &[])).is_some());
        assert!(s.check_first(&subj("/elsewhere", "x", "b", &tags)).is_some());
        assert!(s.check_first(&subj("/elsewhere", "swift.build", "b", &[])).is_none());
        // Virtual items match by rule, bucket and tag only.
        assert!(s.check_first(&subj("docker://images", "x", "b", &[])).is_none());
    }

    #[test]
    fn bad_entries_are_skipped_not_fatal() {
        let s = Safety::new(&SafetyConfig { keep: vec!["relative/path".into(), "".into()], ..Default::default() });
        assert!(s.is_empty());
    }

    #[test]
    fn loosening_is_detected() {
        let old = Config::default();
        let mut new = old.clone();
        assert!(loosens(&old, &new).is_empty());
        new.safety.keep.push("~/x".into());
        new.safety.auto_max_tier = crate::model::Tier::Idle;
        new.scan.warm_days = 14;
        assert!(loosens(&old, &new).is_empty(), "tightening needs no approval");
        assert!(!loosens(&new, &old).is_empty());
        let mut d = old.clone();
        d.safety.disposable.push("~/scratch".into());
        d.scan.hot_minutes = 10;
        assert_eq!(loosens(&old, &d).len(), 2);
    }
}
