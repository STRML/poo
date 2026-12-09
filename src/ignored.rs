//! What a worktree's ignored content holds that no rule explains: run output, notes, saves,
//! scratch data. `git worktree remove` erases everything git ignores, and only build output
//! comes back on its own, so poo backs this up first (backup.ignored_data) or refuses.
//!
//! The scan and the clean count it with the same functions here, so what `poo show` says and
//! what the clean does cannot drift apart.

use crate::catalog::{Catalog, Rule};
use crate::config::BackupConfig;
use crate::fsutil::{names, read_entries_lite};
use crate::model::RuleKind;
use crate::providers::git;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Files counted before poo stops and treats the rest as too much to back up.
const MAX_FILES: usize = 20_000;

#[derive(Debug, Default, Clone)]
pub struct IgnoredData {
    /// Regular files to copy, relative to the checkout.
    pub files: Vec<PathBuf>,
    /// Their total size (up to where counting stopped).
    pub bytes: u64,
    /// The ignored folders and files they sit in, relative ("runs/", "game.sav"). After
    /// counting stopped, the rest are still named, without being walked.
    pub roots: Vec<String>,
    /// Counting stopped early: more than the limit, more than MAX_FILES files, or something
    /// poo could not read (which it cannot back up either).
    pub over: bool,
    /// Roots holding something poo could not read (a folder, a file's metadata, a checkout's
    /// listing). What cannot be read cannot be backed up, so these count as over.
    pub unreadable: Vec<String>,
    /// Whether folders were walked and files counted; false: only the roots are named.
    pub measured: bool,
    /// Read errors so far (each sets `over`).
    misses: usize,
}

impl IgnoredData {
    pub fn is_empty(&self) -> bool {
        self.roots.is_empty() && self.files.is_empty() && !self.over
    }

    /// "runs/, notes/ and game.sav" (at most three, then "and N more").
    pub fn describe(&self) -> String {
        describe_roots(&self.roots)
    }

    /// "5.03 MB" or "over 50 MB".
    pub fn size(&self, limit: u64) -> String {
        if self.over {
            format!("over {}", crate::util::bytes(limit))
        } else {
            crate::util::bytes(self.bytes)
        }
    }

    /// Why this keeps the worktree: backup.ignored_data is on and it does not all fit in the
    /// backup, or poo could not read all of it. Off, nothing keeps it: removal erases it, as
    /// `git worktree remove` does. Starts with "holds".
    pub fn refusal(&self, b: &BackupConfig) -> Option<String> {
        if !b.ignored_data || !self.over {
            return None;
        }
        if !self.unreadable.is_empty() {
            return Some(format!(
                "holds ignored files poo cannot read, so cannot back up ({})",
                describe_roots(&self.unreadable)
            ));
        }
        Some(format!(
            "holds {} of ignored files no rule explains ({}), more than backup.max_total_bytes ({}) lets poo back up",
            self.size(b.max_total_bytes),
            self.describe(),
            crate::util::bytes(b.max_total_bytes)
        ))
    }
}

/// "runs/, notes/ and game.sav" (at most three, then "and N more").
pub fn describe_roots(roots: &[String]) -> String {
    let shown: Vec<&str> = roots.iter().take(3).map(|s| s.as_str()).collect();
    let rest = roots.len().saturating_sub(shown.len());
    match (shown.len(), rest) {
        (0, _) => String::new(),
        (_, r) if r > 0 => format!("{} and {} more", shown.join(", "), r),
        (1, _) => shown[0].to_string(),
        (n, _) => format!("{} and {}", shown[..n - 1].join(", "), shown[n - 1]),
    }
}

/// The enabled artifact rules, gathered once per scan or clean, that say a folder is build
/// output or a cache.
pub struct Explainer<'a> {
    rules: Vec<&'a Rule>,
}

impl<'a> Explainer<'a> {
    pub fn new(cat: &'a Catalog) -> Self {
        Self { rules: cat.enabled_rules().filter(|r| r.kind == RuleKind::Artifact).collect() }
    }

    /// Whether a rule says this folder is build output. The folder and its parent are only
    /// read when a rule's name pattern matches it.
    pub fn explains(&self, dir: &Path) -> bool {
        let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let candidates: Vec<&&Rule> = self.rules.iter().filter(|r| r.artifact_name_matches(&name)).collect();
        if candidates.is_empty() {
            return false;
        }
        let parent = dir.parent().map(|p| names(&read_entries_lite(p))).unwrap_or_default();
        let children = names(&read_entries_lite(dir));
        candidates.iter().any(|r| r.matches_artifact(&name, dir, &parent, &children))
    }
}

/// Top-level ignored files at most this big are the config backup's; None when
/// backup.config_files is off, so every ignored file counts as data. The scan and the clean
/// both pass this, so they count the same files.
pub fn config_file_bytes(b: &BackupConfig) -> Option<u64> {
    b.config_files.then_some(b.max_file_bytes)
}

/// A worktree's ignored content worth keeping, the same for the scan and the clean: the
/// small files the config backup copies (backup.config_files), and the data no rule explains,
/// counted up to what is left of backup.max_total_bytes. `walk` false only names the data's
/// roots (what removal erases when backup.ignored_data is off), which needs no walk.
pub fn worktree(wt: &Path, listing: &[u8], b: &BackupConfig, walk: bool, explained: &dyn Fn(&Path) -> bool) -> Result<(Vec<PathBuf>, IgnoredData), String> {
    let small = if b.config_files { git::small_ignored_files_in(wt, listing, b.max_file_bytes)? } else { vec![] };
    let small_bytes: u64 = small.iter().filter_map(|f| std::fs::symlink_metadata(wt.join(f)).ok()).map(|m| m.len()).sum();
    let count = Count {
        small_file_bytes: config_file_bytes(b),
        limit: b.max_total_bytes.saturating_sub(small_bytes),
        walk,
        explained,
    };
    Ok((small, unexplained(wt, listing, &count)))
}

/// How `unexplained` counts.
pub struct Count<'a> {
    /// Top-level ignored files at most this big are left to the config backup (None: none are).
    pub small_file_bytes: Option<u64>,
    /// Stop counting past this many bytes.
    pub limit: u64,
    /// Walk folders and count their files; false only names the roots.
    pub walk: bool,
    /// Whether a rule calls a folder build output.
    pub explained: &'a dyn Fn(&Path) -> bool,
}

/// The ignored content of `checkout` that is neither build output nor a small file the config
/// backup takes. `listing` is git's `ls-files --others --ignored --directory -z`. Symlinks and
/// empty folders are not data. A checkout inside an ignored folder is counted by its own
/// ignored listing (its tracked files are in git; a checkout holding work is the
/// nested-checkout check's). Stops once the files pass the limit, or at anything it cannot
/// read; the remaining roots are still named.
pub fn unexplained(checkout: &Path, listing: &[u8], c: &Count) -> IgnoredData {
    let mut out = IgnoredData { measured: c.walk, ..Default::default() };
    // git lists a folder and, at times, ignored folders inside it too ("packages/" and
    // "packages/a/node_modules/"): a folder already counted counts once.
    let mut seen: Vec<PathBuf> = vec![];
    for (rel, is_dir) in entries(listing) {
        if seen.iter().any(|d| rel.starts_with(d)) {
            continue;
        }
        if is_dir {
            seen.push(rel.clone());
        }
        let mut label = rel.to_string_lossy().to_string();
        if is_dir {
            label.push('/');
        }
        if out.over || !c.walk {
            // Not counted (any more): still named, so messages list everything that goes.
            if worth_naming(&checkout.join(&rel), c) {
                out.roots.push(label);
            }
            continue;
        }
        let (files, misses) = (out.files.len(), out.misses);
        count_path(&mut out, checkout, &rel, c.small_file_bytes, c);
        if out.misses > misses {
            out.unreadable.push(label.clone());
        }
        if out.files.len() > files || out.over {
            out.roots.push(label);
        }
    }
    out
}

/// The entries of a NUL-separated `ls-files` listing: path (without the trailing slash) and
/// whether git listed it as a folder.
fn entries(listing: &[u8]) -> impl Iterator<Item = (PathBuf, bool)> + '_ {
    listing.split(|&b| b == 0).filter(|s| !s.is_empty()).map(|entry| {
        let is_dir = entry.ends_with(b"/");
        (PathBuf::from(OsStr::from_bytes(if is_dir { &entry[..entry.len() - 1] } else { entry })), is_dir)
    })
}

/// Whether an entry not walked holds something to name: a file the config backup does not
/// take, or a non-empty folder no rule explains. Unreadable counts.
fn worth_naming(abs: &Path, c: &Count) -> bool {
    let md = match std::fs::symlink_metadata(abs) {
        Ok(md) => md,
        Err(e) => return e.kind() != std::io::ErrorKind::NotFound,
    };
    if md.file_type().is_symlink() {
        return false;
    }
    if md.is_file() {
        return c.small_file_bytes.map_or(true, |s| md.len() > s);
    }
    md.is_dir() && !(c.explained)(abs) && std::fs::read_dir(abs).map_or(true, |mut rd| rd.next().is_some())
}

/// Something could not be read: it cannot be backed up, so counting stops.
fn miss(out: &mut IgnoredData) {
    out.misses += 1;
    out.over = true;
}

fn add(out: &mut IgnoredData, rel: PathBuf, len: u64, limit: u64) {
    if out.bytes + len > limit || out.files.len() >= MAX_FILES {
        out.over = true;
        return;
    }
    out.bytes += len;
    out.files.push(rel);
}

/// Counts one ignored path, relative to the checkout: a file (bigger than `small`), or a
/// folder no rule explains, walked; a checkout by its own ignored listing.
fn count_path(out: &mut IgnoredData, checkout: &Path, rel: &Path, small: Option<u64>, c: &Count) {
    let abs = checkout.join(rel);
    let md = match std::fs::symlink_metadata(&abs) {
        Ok(md) => md,
        // Gone since git listed it: nothing left to lose.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(_) => return miss(out),
    };
    if md.file_type().is_symlink() {
        return;
    }
    if md.is_file() {
        if small.map_or(true, |s| md.len() > s) {
            add(out, rel.to_path_buf(), md.len(), c.limit);
        }
    } else if md.is_dir() && !(c.explained)(&abs) {
        if abs.join(".git").exists() {
            nested(out, checkout, rel, c);
        } else {
            walk(out, checkout, &abs, c);
        }
    }
}

fn walk(out: &mut IgnoredData, checkout: &Path, dir: &Path, c: &Count) {
    let Ok(rd) = std::fs::read_dir(dir) else { return miss(out) };
    let mut entries = vec![];
    for e in rd {
        match e {
            Ok(e) => entries.push(e),
            Err(_) => return miss(out),
        }
    }
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        if out.over {
            return;
        }
        let path = e.path();
        let Ok(rel) = path.strip_prefix(checkout) else { return miss(out) };
        count_path(out, checkout, rel, None, c);
    }
}

/// A checkout inside an ignored folder: removing the worktree erases it, and what its own git
/// ignores is not in any remote. Counted from its own listing, every file (its config files
/// are not in the config backup).
fn nested(out: &mut IgnoredData, checkout: &Path, rel: &Path, c: &Count) {
    let Some(listing) = git::ignored_listing(&checkout.join(rel)) else { return miss(out) };
    let mut seen: Vec<PathBuf> = vec![];
    for (inner, is_dir) in entries(&listing) {
        if out.over {
            return;
        }
        if seen.iter().any(|d| inner.starts_with(d)) {
            continue;
        }
        if is_dir {
            seen.push(inner.clone());
        }
        count_path(out, checkout, &rel.join(inner), None, c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn sandbox(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("poo-ignored-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn count<'a>(small: Option<u64>, limit: u64, explained: &'a dyn Fn(&Path) -> bool) -> Count<'a> {
        Count { small_file_bytes: small, limit, walk: true, explained }
    }

    #[test]
    fn finds_data_and_skips_build_output_links_and_checkouts() {
        let d = sandbox("data");
        std::fs::create_dir_all(d.join("runs/deep")).unwrap();
        std::fs::write(d.join("runs/deep/trace.bin"), vec![0u8; 3000]).unwrap();
        std::fs::create_dir_all(d.join("scratch/node_modules/x")).unwrap();
        std::fs::write(d.join("scratch/node_modules/x/index.js"), b"x").unwrap();
        std::fs::write(d.join("scratch/notes.md"), b"todo").unwrap();
        std::os::unix::fs::symlink("/etc", d.join("scratch/link")).unwrap();
        std::fs::create_dir_all(d.join("target/debug")).unwrap();
        std::fs::write(d.join("target/debug/bin"), vec![0u8; 9000]).unwrap();
        std::fs::create_dir_all(d.join("empty")).unwrap();
        std::fs::write(d.join("game.sav"), vec![0u8; 2000]).unwrap();
        std::fs::write(d.join(".env"), b"K=V").unwrap();
        let listing = b"runs/\0runs/deep/\0scratch/\0scratch/node_modules/\0target/\0empty/\0game.sav\0.env\0";
        let explained = |p: &Path| p.ends_with("target") || p.ends_with("node_modules");
        let data = unexplained(&d, listing, &count(Some(1000), 1_000_000, &explained));
        let mut files: Vec<String> = data.files.iter().map(|f| f.to_string_lossy().to_string()).collect();
        files.sort();
        assert_eq!(files, ["game.sav", "runs/deep/trace.bin", "scratch/notes.md"]);
        assert_eq!(data.bytes, 3000 + 4 + 2000);
        assert_eq!(data.roots, ["runs/", "scratch/", "game.sav"]);
        assert!(!data.over);
        assert!(data.unreadable.is_empty());
        assert_eq!(data.describe(), "runs/, scratch/ and game.sav");

        // Over the limit: counting stops, but every root that goes is still named.
        let small = unexplained(&d, listing, &count(Some(1000), 2500, &explained));
        assert!(small.over);
        assert!(!small.is_empty());
        assert_eq!(small.roots, ["runs/", "scratch/", "game.sav"]);

        // Not walked: the same roots, named only.
        let named = unexplained(&d, listing, &Count { walk: false, ..count(Some(1000), 1_000_000, &explained) });
        assert_eq!(named.roots, ["runs/", "scratch/", "game.sav"]);
        assert!(named.files.is_empty() && !named.over && !named.measured && !named.is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn small_files_count_when_the_config_backup_is_off() {
        let d = sandbox("small");
        std::fs::write(d.join("game.sav"), vec![0u8; 500]).unwrap();
        let listing = b"game.sav\0";
        let none = |_: &Path| false;
        // On: a small file is the config backup's.
        let on = unexplained(&d, listing, &count(Some(1000), 1_000_000, &none));
        assert!(on.is_empty(), "{:?}", on);
        // Off: nothing else saves it, so it is data.
        let off = unexplained(&d, listing, &count(None, 1_000_000, &none));
        assert_eq!(off.files, [PathBuf::from("game.sav")]);
        let b = BackupConfig { config_files: false, ..Default::default() };
        assert_eq!(config_file_bytes(&b), None);
        assert_eq!(config_file_bytes(&BackupConfig::default()), Some(1_000_000));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn unreadable_folders_count_as_over() {
        // Root ignores permissions: the folder reads fine there, nothing to check.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let d = sandbox("locked");
        std::fs::create_dir_all(d.join("locked/inner")).unwrap();
        std::fs::write(d.join("locked/inner/secret.bin"), b"secret").unwrap();
        std::fs::create_dir_all(d.join("runs")).unwrap();
        std::fs::write(d.join("runs/r.bin"), b"r").unwrap();
        std::fs::set_permissions(d.join("locked/inner"), std::fs::Permissions::from_mode(0o300)).unwrap();
        let none = |_: &Path| false;
        let data = unexplained(&d, b"locked/\0runs/\0", &count(None, 1_000_000, &none));
        std::fs::set_permissions(d.join("locked/inner"), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(data.over, "{:?}", data);
        assert_eq!(data.unreadable, ["locked/"]);
        assert_eq!(data.roots, ["locked/", "runs/"]);
        let on = BackupConfig { ignored_data: true, ..Default::default() };
        let why = data.refusal(&on).unwrap();
        assert!(why.contains("cannot read") && why.contains("locked/"), "{}", why);
        assert!(data.refusal(&BackupConfig::default()).is_none(), "off: nothing refuses");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn describe_caps_the_list() {
        let d = IgnoredData { roots: vec!["a/".into(), "b/".into(), "c/".into(), "d".into(), "e".into()], ..Default::default() };
        assert_eq!(d.describe(), "a/, b/, c/ and 2 more");
    }
}
