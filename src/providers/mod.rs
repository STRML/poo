//! Providers turn tools and well-known layouts into items. Rules pick which
//! provider runs, with which parameters, and in which bucket results land.

pub mod git;
pub mod prs;
pub mod snapshots;

use crate::catalog::Rule;
use crate::fsutil::Sized;
use crate::model::{ActionKind, Child, Cost, Tier};
use crate::util::{expand, home, run_capture, which};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

/// An item before classification. Saved in the scan index for incremental rescans.
// Empty fields are left out of index.json (a third of it on a big disk) and read back as defaults.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Raw {
    pub path: PathBuf,
    pub name: String,
    pub rule: String,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "sized_with_top_children")]
    pub sized: Option<(Sized, Vec<Child>)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier: Option<Tier>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub orphan: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<ActionKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, Value>,
    /// Not a filesystem path (docker://, simruntime://).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_virtual: bool,
    /// Bytes counted elsewhere but freed together with this item.
    #[serde(skip_serializing_if = "is_zero")]
    pub nested_bytes: u64,
    #[serde(skip)]
    pub exclude: HashSet<PathBuf>,
    /// Where it came from: walk, ignored, global, provider, slow, worktree.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub origin: String,
    /// What a hint left by its maker says (`hints`), read fresh for every report.
    #[serde(skip)]
    pub hint: Option<crate::hints::ArtifactHint>,
    /// Sized without its claimed descendants, so nested items are not double counted.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub disjoint: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub risks: Vec<crate::model::Risk>,
    /// Shown and sized, never cleaned by poo (its owner manages it).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub report_only: bool,
}

/// Reports show an item's 16 biggest children (they come sorted), so the index keeps only those.
pub const SHOWN_CHILDREN: usize = 16;

fn sized_with_top_children<S: serde::Serializer>(v: &Option<(Sized, Vec<Child>)>, s: S) -> Result<S::Ok, S::Error> {
    match v {
        Some((sized, children)) => s.serialize_some(&(sized, &children[..children.len().min(SHOWN_CHILDREN)])),
        None => s.serialize_none(),
    }
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

pub fn parse_iso(s: &str) -> Option<i64> {
    // 2026-11-15T13:55:13Z or with fractional seconds / offset (treated as UTC).
    let s = s.trim();
    if s.len() < 19 {
        return None;
    }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let mo: i64 = s.get(5..7)?.parse().ok()?;
    let d: i64 = s.get(8..10)?.parse().ok()?;
    let h: i64 = s.get(11..13)?.parse().ok()?;
    let mi: i64 = s.get(14..16)?.parse().ok()?;
    let se: i64 = s.get(17..19)?.parse().ok()?;
    let (y2, m2) = if mo <= 2 { (y - 1, mo + 9) } else { (y, mo - 3) };
    let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
    let yoe = y2 - era * 400;
    let doy = (153 * m2 + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + h * 3600 + mi * 60 + se)
}

/// Parses docker-style sizes: `1.2GB`, `512MB`, `13.5kB`, `0B`.
pub fn parse_docker_size(s: &str) -> u64 {
    let s = s.split_whitespace().next().unwrap_or("").trim();
    let idx = s.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(s.len());
    let n: f64 = s[..idx].parse().unwrap_or(0.0);
    let mult = match s[idx..].to_ascii_uppercase().as_str() {
        "B" | "" => 1.0,
        "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        "KIB" => 1024.0,
        "MIB" => 1024.0 * 1024.0,
        "GIB" => 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };
    (n * mult) as u64
}

// ---------------------------------------------------------------------------
// Xcode DerivedData
// ---------------------------------------------------------------------------

pub fn xcode_derived_data(rule: &Rule) -> Vec<Raw> {
    let root = expand(&rule.param_str("path").unwrap_or_else(|| "~/Library/Developer/Xcode/DerivedData".into()));
    let skip: Vec<String> = rule.param_list("skip");
    let Ok(rd) = std::fs::read_dir(&root) else { return vec![] };
    let mut out = vec![];
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if skip.iter().any(|s| s == &name) || name.starts_with('.') || !e.path().is_dir() {
            continue;
        }
        let mut raw = Raw {
            path: e.path(),
            rule: rule.id.clone(),
            name: name.split('-').next().unwrap_or(&name).to_string(),
            ..Default::default()
        };
        let info = e.path().join("info.plist");
        let plist = plist::Value::from_file(&info).ok();
        if plist.is_none() {
            raw.meta.insert("stub".into(), Value::Bool(true));
        }
        if let Some(d) = plist.as_ref().and_then(|v| v.as_dictionary()).and_then(|d| d.get("LastAccessedDate")).and_then(|v| v.as_date()) {
            let t: std::time::SystemTime = d.into();
            raw.last_used = Some(crate::util::system_time_secs(t));
        }
        if let Some(ws_path) = xcode_workspace(&e.path()) {
            note_workspace(&mut raw, &ws_path);
            raw.project = Some(ws_path.parent().map(|p| p.to_path_buf()).unwrap_or(ws_path.clone()));
            let file = ws_path.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
            raw.name = format!("{} · {}", file, crate::util::tilde(ws_path.parent().unwrap_or(&ws_path)));
        }
        out.push(raw);
    }
    out
}

/// The Xcode project or workspace a DerivedData folder was built from. Xcode and
/// `xcodebuild -derivedDataPath` write it to `info.plist` (`WorkspacePath`); without one, the
/// build system's PIF cache names the workspace it last loaded. None when neither says.
pub fn xcode_workspace(dir: &Path) -> Option<PathBuf> {
    let from_plist = plist::Value::from_file(dir.join("info.plist")).ok().and_then(|v| {
        v.as_dictionary()?.get("WorkspacePath")?.as_string().filter(|s| s.starts_with('/')).map(PathBuf::from)
    });
    from_plist.or_else(|| pif_workspace(dir))
}

/// `Build/Intermediates.noindex/XCBuildData/PIFCache/workspace/*`: JSON with the workspace's
/// `path`. The newest one wins. An .xcodeproj's own workspace means that project.
fn pif_workspace(dir: &Path) -> Option<PathBuf> {
    let pif = dir.join("Build/Intermediates.noindex/XCBuildData/PIFCache/workspace");
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&pif)
        .ok()?
        .flatten()
        .filter_map(|e| Some((e.metadata().ok().filter(|m| m.is_file() && m.len() < 8_000_000)?.modified().ok()?, e.path())))
        .collect();
    files.sort();
    files.into_iter().rev().find_map(|(_, f)| {
        let v: Value = serde_json::from_slice(&std::fs::read(f).ok()?).ok()?;
        let p = PathBuf::from(v.get("path")?.as_str().filter(|s| s.starts_with('/'))?);
        match p.parent() {
            Some(proj) if p.file_name().map_or(false, |n| n == "project.xcworkspace") && proj.extension().map_or(false, |x| x == "xcodeproj") => Some(proj.to_path_buf()),
            _ => Some(p),
        }
    })
}

/// Records where a DerivedData folder came from, and marks it orphaned when that is gone.
pub fn note_workspace(raw: &mut Raw, ws: &Path) {
    raw.meta.insert("workspace".into(), Value::String(ws.to_string_lossy().to_string()));
    if gone(ws) {
        raw.orphan = true;
        raw.reasons.push(format!("its Xcode project {} no longer exists", crate::util::tilde(ws)));
    }
}

/// Whether a path is really gone: not found, and not on a volume that is unmounted right now.
pub fn gone(p: &Path) -> bool {
    let missing = matches!(std::fs::symlink_metadata(p), Err(e) if e.kind() == std::io::ErrorKind::NotFound);
    let unmounted = p.strip_prefix("/Volumes").ok().and_then(|r| r.components().next()).map_or(false, |v| !Path::new("/Volumes").join(v).exists());
    missing && !unmounted
}

// ---------------------------------------------------------------------------
// Versioned installs: keep the active one and the newest N
// ---------------------------------------------------------------------------

/// Old versions in one or more folders. `params.path` is a folder or a list of folders (globs
/// allowed); each folder keeps its own newest `keep` entries plus any version an `active`
/// symlink or `active_command` points into. `params.sort` orders entries: `mtime` (default)
/// or `version`, which compares the numbers in the name ("17.5.1 (21F90)", "1.82.0") and
/// keeps everything in a folder where any name has no number.
pub fn versions(rule: &Rule) -> Vec<Raw> {
    let mut dirs: Vec<String> = rule.param_list("path");
    if let Some(p) = rule.param_str("path") {
        dirs.push(p);
    }
    let mut out = vec![];
    for d in dirs {
        let pattern = expand(&d);
        let matched = if crate::fsutil::has_glob(&d) { crate::fsutil::expand_glob(&pattern) } else { vec![pattern] };
        for dir in matched {
            out.extend(versions_in(rule, &dir));
        }
    }
    out
}

/// Numbers in a version-like name, for ordering: "iPhone15,2 17.5.1 (21F90)" sorts by
/// 17.5.1 and then the build 21F90; "1.82.0-aarch64" by 1.82.0.
pub fn version_key(name: &str) -> Option<(Vec<u64>, String)> {
    // Skip a leading device model ("iPhone15,2 ") so the OS version decides.
    let rest = match name.split_once(' ') {
        Some((first, r)) if first.contains(',') => r,
        _ => name,
    };
    let start = rest.find(|c: char| c.is_ascii_digit())?;
    let tail = &rest[start..];
    let end = tail.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(tail.len());
    let nums: Vec<u64> = tail[..end].split('.').filter(|p| !p.is_empty()).filter_map(|p| p.parse().ok()).collect();
    if nums.is_empty() {
        return None;
    }
    let build = rest.split_once('(').and_then(|(_, b)| b.split(')').next()).unwrap_or("").to_string();
    Some((nums, build))
}

fn versions_in(rule: &Rule, dir: &Path) -> Vec<Raw> {
    let keep = rule.param_u64("keep").unwrap_or(1) as usize;
    let by_version = rule.param_str("sort").as_deref() == Some("version");
    let pattern = rule.param_str("pattern").and_then(|p| globset::Glob::new(&p).ok()).map(|g| g.compile_matcher());
    // The active version: entries any `active` symlink points into, or the path printed by
    // `active_command` (for example `xcode-select -p`).
    let mut targets: Vec<PathBuf> = rule
        .param_list("active")
        .iter()
        .filter_map(|l| std::fs::canonicalize(expand(l)).ok())
        .collect();
    let cmd = rule.param_list("active_command");
    if !cmd.is_empty() {
        let refs: Vec<&str> = cmd.iter().map(|s| s.as_str()).collect();
        if let Some(out) = run_capture(&refs, 10) {
            if let Ok(p) = std::fs::canonicalize(out.trim()) {
                targets.push(p);
            }
        }
    }
    let wants_active = !rule.param_list("active").is_empty() || !cmd.is_empty();
    let mut entries: Vec<(PathBuf, i64)> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
                .filter(|e| pattern.as_ref().map_or(true, |m| m.is_match(e.file_name().to_string_lossy().as_ref())))
                .map(|e| (e.path(), crate::fsutil::mtime(&e.path()).unwrap_or(0)))
                .collect()
        })
        .unwrap_or_default();
    let active: HashSet<PathBuf> = entries
        .iter()
        .filter(|(p, _)| {
            let c = std::fs::canonicalize(p).unwrap_or_else(|_| p.clone());
            targets.iter().any(|t| t.starts_with(&c))
        })
        .map(|(p, _)| p.clone())
        .collect();
    if wants_active && active.is_empty() {
        // Could not tell which version is in use: keep everything.
        return vec![];
    }
    if by_version {
        let name = |p: &PathBuf| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if entries.iter().any(|(p, _)| version_key(&name(p)).is_none()) {
            // A name we cannot order: keep the whole folder.
            return vec![];
        }
        entries.sort_by(|a, b| version_key(&name(&b.0)).cmp(&version_key(&name(&a.0))).then(b.1.cmp(&a.1)));
    } else {
        entries.sort_by(|a, b| b.1.cmp(&a.1));
    }
    let mut kept = 0;
    let mut out = vec![];
    for (p, t) in entries {
        if active.contains(&p) {
            continue;
        }
        if kept < keep {
            kept += 1;
            continue;
        }
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let mut raw = Raw { path: p, name, rule: rule.id.clone(), last_used: Some(t), ..Default::default() };
        raw.reasons.push(if by_version { "older version, newer ones kept".into() } else { "superseded version".into() });
        out.push(raw);
    }
    out
}

// ---------------------------------------------------------------------------
// Leftovers of uninstalled apps
// ---------------------------------------------------------------------------

/// Bundle ids of installed apps, including helpers and extensions inside them.
pub fn installed_bundle_ids() -> HashSet<String> {
    let mut ids = HashSet::new();
    let roots = [
        PathBuf::from("/Applications"),
        PathBuf::from("/Applications/Utilities"),
        PathBuf::from("/System/Applications"),
        PathBuf::from("/System/Applications/Utilities"),
        PathBuf::from("/Applications/Setapp"),
        home().join("Applications"),
        home().join("Applications/Chrome Apps.localized"),
    ];
    fn add_app(app: &Path, ids: &mut HashSet<String>, depth: usize) {
        if let Ok(v) = plist::Value::from_file(app.join("Contents/Info.plist")) {
            if let Some(id) = v.as_dictionary().and_then(|d| d.get("CFBundleIdentifier")).and_then(|v| v.as_string()) {
                ids.insert(id.to_lowercase());
            }
        }
        if depth == 0 {
            return;
        }
        for sub in ["Contents/Library/LoginItems", "Contents/Library/LaunchServices", "Contents/PlugIns", "Contents/Frameworks", "Contents/Helpers", "Contents/Library/SystemExtensions", "Contents/XPCServices"] {
            if let Ok(rd) = std::fs::read_dir(app.join(sub)) {
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().to_string();
                    if n.ends_with(".app") || n.ends_with(".appex") || n.ends_with(".xpc") || n.ends_with(".systemextension") {
                        add_app(&e.path(), ids, depth - 1);
                    }
                }
            }
        }
    }
    for r in roots {
        if let Ok(rd) = std::fs::read_dir(&r) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                if n.ends_with(".app") {
                    add_app(&e.path(), &mut ids, 2);
                    // iPad and iPhone apps on Apple silicon wrap the real bundle.
                    if let Ok(w) = std::fs::read_dir(e.path().join("Wrapper")) {
                        for inner in w.flatten() {
                            if inner.file_name().to_string_lossy().ends_with(".app") {
                                if let Ok(v) = plist::Value::from_file(inner.path().join("Info.plist")) {
                                    if let Some(id) = v.as_dictionary().and_then(|d| d.get("CFBundleIdentifier")).and_then(|v| v.as_string()) {
                                        ids.insert(id.to_lowercase());
                                    }
                                }
                            }
                        }
                    }
                } else if e.path().is_dir() && !n.starts_with('.') {
                    // Vendor folders (/Applications/Adobe ..., Setapp) hold apps one level down.
                    if let Ok(sub) = std::fs::read_dir(e.path()) {
                        for s in sub.flatten() {
                            if s.file_name().to_string_lossy().ends_with(".app") {
                                add_app(&s.path(), &mut ids, 2);
                            }
                        }
                    }
                }
            }
        }
    }
    // Homebrew cask apps sometimes live elsewhere; their caches use the cask token.
    if let Ok(rd) = std::fs::read_dir("/opt/homebrew/Caskroom") {
        for e in rd.flatten() {
            ids.insert(e.file_name().to_string_lossy().to_lowercase());
        }
    }
    ids
}

fn looks_like_bundle_id(name: &str) -> bool {
    let n = name.to_lowercase();
    let prefixes = ["com.", "org.", "net.", "io.", "app.", "dev.", "co.", "me.", "ai.", "so.", "us.", "tv.", "de.", "fr.", "jp.", "cn."];
    n.matches('.').count() >= 2 && prefixes.iter().any(|p| n.starts_with(p)) && !n.starts_with("com.apple.")
}

pub fn app_leftovers(rule: &Rule, installed: &HashSet<String>) -> Vec<Raw> {
    let mut out = vec![];
    let running: Vec<String> = crate::procs::list().into_iter().map(|p| p.name.to_lowercase()).collect();
    for loc in rule.param_list("locations") {
        let dir = expand(&loc);
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let raw_name = e.file_name().to_string_lossy().to_string();
            let name = raw_name.trim_end_matches(".savedState").trim_end_matches(".plist").to_string();
            if !looks_like_bundle_id(&name) || rule.exclude.matches(&raw_name) {
                continue;
            }
            let lname = name.to_lowercase();
            // Installed if any installed id equals it, extends it, or it extends an installed id,
            // or another app from the same vendor (com.vendor.*) is installed: vendors share
            // helper and cache ids between their apps.
            let vendor: String = lname.splitn(3, '.').take(2).collect::<Vec<_>>().join(".");
            let present = installed.iter().any(|id| {
                lname == *id
                    || lname.starts_with(&format!("{}.", id))
                    || id.starts_with(&format!("{}.", lname))
                    || id.starts_with(&format!("{}.", vendor))
            });
            if present {
                continue;
            }
            // Last check: Spotlight knows apps anywhere (including ones you build in Xcode).
            if let Some(out) = run_capture(&["mdfind", &format!("kMDItemCFBundleIdentifier == '{}'", name)], 5) {
                if !out.trim().is_empty() {
                    continue;
                }
            }
            // A process whose name matches the id's last part means the app is around.
            let last = lname.rsplit('.').next().unwrap_or("");
            if last.len() > 3 && running.iter().any(|r| r == last) {
                continue;
            }
            let mut raw = Raw {
                path: e.path(),
                name: format!("{} ({})", name, dir.file_name().map(|d| d.to_string_lossy().to_string()).unwrap_or_default()),
                rule: rule.id.clone(),
                ..Default::default()
            };
            raw.reasons.push("no installed app has this bundle id".into());
            out.push(raw);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Simulators
// ---------------------------------------------------------------------------

fn runtime_label(key: &str) -> String {
    let tail = key.rsplit('.').next().unwrap_or(key);
    let mut parts = tail.splitn(2, '-');
    let os = parts.next().unwrap_or("");
    let ver = parts.next().unwrap_or("").replace('-', ".");
    format!("{} {}", os, ver).trim().to_string()
}

pub fn simctl_devices() -> Option<Value> {
    if which("xcrun").is_none() {
        return None;
    }
    let out = run_capture(&["xcrun", "simctl", "list", "devices", "-j"], 30)?;
    serde_json::from_str(&out).ok()
}

pub fn simulator_devices(rule: &Rule, devices: Option<&Value>) -> Vec<Raw> {
    let Some(map) = devices.and_then(|v| v.get("devices")).and_then(|v| v.as_object()) else { return vec![] };
    let mut out = vec![];
    for (runtime, list) in map {
        let Some(list) = list.as_array() else { continue };
        for d in list {
            let udid = d.get("udid").and_then(|v| v.as_str()).unwrap_or_default().to_string();
            let data = d.get("dataPath").and_then(|v| v.as_str()).unwrap_or_default();
            if udid.is_empty() || data.is_empty() {
                continue;
            }
            let dir = PathBuf::from(data).parent().map(|p| p.to_path_buf()).unwrap_or_default();
            let name = d.get("name").and_then(|v| v.as_str()).unwrap_or("Simulator");
            let available = d.get("isAvailable").and_then(|v| v.as_bool()).unwrap_or(true);
            let state = d.get("state").and_then(|v| v.as_str()).unwrap_or("Shutdown");
            let last = d.get("lastUsedAt").or_else(|| d.get("lastBootedAt")).and_then(|v| v.as_str()).and_then(parse_iso);
            let mut raw = Raw {
                path: dir.clone(),
                name: format!("{} ({})", name, runtime_label(runtime)),
                rule: rule.id.clone(),
                last_used: last,
                command: Some(vec!["xcrun".into(), "simctl".into(), "delete".into(), udid.clone()]),
                action: Some(ActionKind::Command),
                ..Default::default()
            };
            if let Some(size) = d.get("dataPathSize").and_then(|v| v.as_u64()) {
                let logs = d.get("logPathSize").and_then(|v| v.as_u64()).unwrap_or(0);
                raw.sized = Some((Sized::of(size + logs, 0, last.unwrap_or(0)), vec![]));
            }
            raw.meta.insert("udid".into(), Value::String(udid));
            raw.meta.insert("runtime".into(), Value::String(runtime.clone()));
            raw.meta.insert("state".into(), Value::String(state.into()));
            if !available {
                raw.tier = Some(Tier::Junk);
                raw.cost = Some(Cost::None);
                raw.reasons.push("its runtime is no longer installed".into());
            } else if state == "Booted" {
                raw.tier = Some(Tier::Hot);
                raw.reasons.push("simulator is running".into());
            } else if last.is_none() {
                raw.reasons.push("never booted".into());
                raw.orphan = true;
            }
            out.push(raw);
        }
    }
    out
}

/// A runtime simctl still lists can already be gone: one being deleted stays in the list
/// (with its size) until macOS finishes, and its disk image may no longer exist. Offering
/// it again would fail with "does not exist".
fn runtime_present(r: &Value) -> bool {
    let state = r.get("state").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
    if state.contains("delet") {
        return false;
    }
    match r.get("path").and_then(|v| v.as_str()) {
        Some(p) if !p.is_empty() => std::path::Path::new(p).exists(),
        _ => true,
    }
}

/// Whether simctl still has runtime `id` on disk, asked now. `None` when simctl does not
/// answer.
pub fn simulator_runtime_exists(id: &str) -> Option<bool> {
    let out = run_capture(&["xcrun", "simctl", "runtime", "list", "-j"], 30)?;
    let v = serde_json::from_str::<Value>(&out).ok()?;
    Some(v.get(id).is_some_and(runtime_present))
}

pub fn simulator_runtimes(rule: &Rule, devices: Option<&Value>) -> Vec<Raw> {
    if which("xcrun").is_none() {
        return vec![];
    }
    let Some(out) = run_capture(&["xcrun", "simctl", "runtime", "list", "-j"], 30) else { return vec![] };
    let Ok(v) = serde_json::from_str::<Value>(&out) else { return vec![] };
    let used: HashSet<String> = devices
        .and_then(|v| v.get("devices"))
        .and_then(|v| v.as_object())
        .map(|m| {
            m.iter()
                .filter(|(_, l)| l.as_array().map_or(false, |a| !a.is_empty()))
                .map(|(k, _)| k.clone())
                .collect()
        })
        .unwrap_or_default();
    let mut list = vec![];
    for (id, r) in v.as_object().into_iter().flatten() {
        if !runtime_present(r) {
            continue;
        }
        let rid = r.get("runtimeIdentifier").and_then(|v| v.as_str()).unwrap_or_default();
        let version = r.get("version").and_then(|v| v.as_str()).unwrap_or_default();
        let bytes = r.get("sizeBytes").and_then(|v| v.as_u64()).unwrap_or(0);
        let deletable = r.get("deletable").and_then(|v| v.as_bool()).unwrap_or(false);
        let platform = r.get("platformIdentifier").and_then(|v| v.as_str()).unwrap_or_default();
        let os = if platform.contains("iphone") {
            "iOS"
        } else if platform.contains("watch") {
            "watchOS"
        } else if platform.contains("appletv") {
            "tvOS"
        } else if platform.contains("xr") {
            "visionOS"
        } else {
            "Simulator"
        };
        let mut raw = Raw {
            path: PathBuf::from(format!("simruntime://{}", id)),
            name: format!("{} {} runtime ({})", os, version, r.get("build").and_then(|v| v.as_str()).unwrap_or("")),
            rule: rule.id.clone(),
            is_virtual: true,
            last_used: r.get("lastUsedAt").and_then(|v| v.as_str()).and_then(parse_iso),
            sized: Some((Sized::of(bytes, 0, 0), vec![])),
            command: Some(vec!["xcrun".into(), "simctl".into(), "runtime".into(), "delete".into(), id.clone()]),
            action: Some(ActionKind::Command),
            ..Default::default()
        };
        raw.meta.insert("runtime".into(), Value::String(rid.to_string()));
        if !deletable {
            raw.tier = Some(Tier::Protected);
            raw.reasons.push("macOS reports this runtime as not deletable".into());
        } else if !used.contains(rid) {
            raw.orphan = true;
            raw.reasons.push("no simulator uses this runtime".into());
        }
        list.push(raw);
    }
    list
}

// ---------------------------------------------------------------------------
// Docker
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct DockerTarget {
    context: String,
    endpoint: String,
}

impl DockerTarget {
    fn from_inspect(out: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(out).ok()?;
        let context = value.get("Name")?.as_str()?;
        let endpoint = value.pointer("/Endpoints/docker/Host")?.as_str()?;
        let (scheme, address) = endpoint.split_once("://")?;
        let authority = address.split('/').next()?;
        // An SSH login is useful to Docker. Other URL user info can contain credentials.
        if context.is_empty() || context.chars().any(char::is_control)
            || scheme.is_empty() || address.is_empty() || endpoint.chars().any(char::is_control)
            || address.contains(['?', '#'])
            || authority.rsplit_once('@').is_some_and(|(login, _)| scheme != "ssh" || login.contains([':', '%', '@']))
        {
            return None;
        }
        Some(Self { context: context.into(), endpoint: endpoint.into() })
    }

    /// Picks this daemon whatever context is current when the command starts. A named context
    /// keeps its own TLS settings. The built-in `default` context cannot be rewritten: it is the
    /// standard socket or DOCKER_HOST, and poo's environment does not change while it runs. So
    /// `--context default` stays on the endpoint that was checked, and commands shown in
    /// previews carry no socket path.
    pub(crate) fn selector(&self) -> [&str; 2] {
        ["--context", &self.context]
    }

    fn key(&self) -> String {
        crate::util::short_hash(&format!("{}\0{}", self.context, self.endpoint))
    }

    /// Where the daemon runs, for item names: None for a socket on this Mac, the endpoint
    /// (without an SSH login) for anything else.
    fn remote_label(&self) -> Option<String> {
        if self.endpoint.starts_with("unix://") {
            return None;
        }
        if let Some(address) = self.endpoint.strip_prefix("ssh://") {
            if let Some((login, _)) = address.split('/').next().and_then(|authority| authority.rsplit_once('@')) {
                return Some(format!("ssh://{}", &address[login.len() + 1..]));
            }
        }
        Some(self.endpoint.clone())
    }

    /// The docker command pinned to this target: `docker --context <name> ...`.
    pub(crate) fn command(&self, args: &[&str]) -> Vec<String> {
        ["docker"].into_iter().chain(self.selector()).chain(args.iter().copied()).map(String::from).collect()
    }
}

fn docker_target() -> Option<DockerTarget> {
    // With no name specified, inspect follows the CLI's effective context and host overrides.
    DockerTarget::from_inspect(&run_capture(&["docker", "context", "inspect", "--format", "{{json .}}"], 5)?)
}

pub(crate) fn saved_docker_target(item: &crate::model::Item) -> Result<DockerTarget, String> {
    item.meta.get("docker_target").and_then(|v| serde_json::from_value(v.clone()).ok())
        .ok_or_else(|| "Docker target missing from this scan. Run a full scan and review the new preview.".into())
}

fn check_docker_target(reviewed: DockerTarget, current: Option<DockerTarget>) -> Result<DockerTarget, String> {
    match current {
        Some(current) if current == reviewed => Ok(reviewed),
        Some(_) => Err("Docker target changed. Run a full scan and review the new preview.".into()),
        None => Err("Could not confirm the Docker target. Run a full scan and review the new preview.".into()),
    }
}

pub(crate) fn checked_docker_target(item: &crate::model::Item) -> Result<DockerTarget, String> {
    check_docker_target(saved_docker_target(item)?, docker_target())
}

pub fn docker(rule: &Rule) -> Vec<Raw> {
    // The daemon the docker CLI points at now. Items record it, their commands are pinned to it,
    // and clean checks it again before the probe and the prune.
    let Some(target) = docker_target() else { return vec![] };
    let [selector, value] = target.selector();
    let Some(out) = run_capture(&["docker", selector, value, "system", "df", "--format", "{{json .}}"], 15) else { return vec![] };
    let target_key = target.key();
    let on = target.remote_label().map(|l| format!(" on {}", l)).unwrap_or_default();
    let mut list = vec![];
    for line in out.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let ty = v.get("Type").and_then(|v| v.as_str()).unwrap_or_default();
        let reclaim = parse_docker_size(v.get("Reclaimable").and_then(|v| v.as_str()).unwrap_or("0B"));
        let total = parse_docker_size(v.get("Size").and_then(|v| v.as_str()).unwrap_or("0B"));
        let (name, tier, cost, cmd): (&str, Tier, Cost, Vec<&str>) = match ty {
            "Build Cache" => ("Docker build cache", Tier::Cold, Cost::Rebuild, vec!["builder", "prune", "-f", "--filter", "until=168h"]),
            "Images" => ("Unused Docker images", Tier::Warm, Cost::Redownload, vec!["image", "prune", "-a", "-f"]),
            "Containers" => ("Stopped Docker containers", Tier::Review, Cost::Data, vec!["container", "prune", "-f"]),
            "Local Volumes" => ("Unused Docker volumes", Tier::Protected, Cost::Data, vec![]),
            _ => continue,
        };
        if reclaim == 0 {
            continue;
        }
        let mut raw = Raw {
            path: PathBuf::from(format!("docker://{}/{}", ty.to_lowercase().replace(' ', "-"), target_key)),
            name: format!("{}{}", name, on),
            rule: rule.id.clone(),
            is_virtual: true,
            sized: Some((Sized::of(reclaim, 0, 0), vec![])),
            tier: Some(tier),
            cost: Some(cost),
            ..Default::default()
        };
        raw.meta.insert("docker_total".into(), Value::from(total));
        if ty == "Build Cache" {
            raw.reasons.push("keeps build cache used in the last week".into());
        }
        if cmd.is_empty() {
            raw.action = Some(ActionKind::None);
            raw.reasons.push("volumes hold data; remove them yourself with docker volume rm".into());
        } else {
            raw.action = Some(ActionKind::Command);
            raw.command = Some(target.command(&cmd));
            raw.meta.insert("docker_target".into(), serde_json::json!(target));
        }
        list.push(raw);
    }
    list
}

#[cfg(test)]
mod docker_tests {
    use super::*;

    fn inspected_target(context: &str, endpoint: &str) -> Option<DockerTarget> {
        DockerTarget::from_inspect(&serde_json::json!({
            "Name": context, "Endpoints": { "docker": { "Host": endpoint } },
        }).to_string())
    }

    #[test]
    fn docker_commands_pin_the_context() {
        let local = inspected_target("default", "unix:///var/run/docker.sock").unwrap();
        assert_eq!(local.command(&["image", "prune"]), ["docker", "--context", "default", "image", "prune"]);
        let remote = inspected_target("other", "ssh://docker@build.example").unwrap();
        assert_eq!(remote.command(&["builder", "prune"]), ["docker", "--context", "other", "builder", "prune"]);
        assert!(inspected_target("other", "ssh://u:p@build.example").is_none());
        assert!(inspected_target("other", "tcp://u:p@build.example:2376").is_none());
    }

    #[test]
    fn docker_names_show_only_daemons_off_this_mac() {
        // Sockets on this Mac (the default one, Docker Desktop, OrbStack, colima) add nothing.
        assert_eq!(inspected_target("default", "unix:///var/run/docker.sock").unwrap().remote_label(), None);
        assert_eq!(inspected_target("orbstack", "unix:///Users/me/.orbstack/run/docker.sock").unwrap().remote_label(), None);
        // Anything else is named, without the SSH login.
        assert_eq!(inspected_target("other", "ssh://docker@build.example").unwrap().remote_label().as_deref(), Some("ssh://build.example"));
        assert_eq!(inspected_target("default", "tcp://10.0.0.5:2376").unwrap().remote_label().as_deref(), Some("tcp://10.0.0.5:2376"));
    }

    #[test]
    fn docker_items_without_a_recorded_target_are_refused() {
        let mut item: crate::model::Item = serde_json::from_value(serde_json::json!({
            "id": "x", "path": "docker://images", "name": "Unused Docker images", "rule": "docker.engine",
            "bucket": "containers", "group": "G", "bytes": 1, "total_bytes": 1, "files": 0, "tier": "warm",
            "cost": "redownload", "reasons": [], "action": {"kind": "command", "command": ["docker", "image", "prune", "-a", "-f"]},
        }))
        .unwrap();
        let cat = crate::catalog::Catalog::default();
        let e = crate::clean::admit_static(&item, &cat, crate::model::RiskLevel::Danger, None, &[]).unwrap_err();
        assert!(e.contains("Docker target missing"), "{}", e);
        let target = inspected_target("default", "unix:///var/run/docker.sock").unwrap();
        item.meta.insert("docker_target".into(), serde_json::json!(target));
        assert_eq!(saved_docker_target(&item).unwrap(), target);
    }

    #[test]
    fn docker_rejects_changed_or_unknown_targets() {
        let original = || inspected_target("work", "tcp://first.example:2376").unwrap();
        let moved = inspected_target("work", "tcp://other.example:2376").unwrap();
        assert_ne!(original().key(), moved.key());
        assert_eq!(check_docker_target(original(), Some(original())).unwrap(), original());
        assert!(check_docker_target(original(), Some(moved)).unwrap_err().contains("target changed"));
        assert!(check_docker_target(original(), None).unwrap_err().contains("Could not confirm"));
    }
}

// ---------------------------------------------------------------------------
// Homebrew
// ---------------------------------------------------------------------------

pub fn homebrew(rule: &Rule) -> Vec<Raw> {
    if which("brew").is_none() {
        return vec![];
    }
    let Some(out) = run_capture(&["brew", "cleanup", "-n", "--prune=all"], 90) else { return vec![] };
    let cache = home().join("Library/Caches/Homebrew");
    let mut bytes = 0u64;
    let mut count = 0;
    for line in out.lines() {
        let Some(rest) = line.strip_prefix("Would remove: ") else { continue };
        let path = rest.split(" (").next().unwrap_or_default();
        if Path::new(path).starts_with(&cache) {
            continue;
        }
        if let Some(sz) = rest.rsplit(", ").next().map(|s| s.trim_end_matches(')')) {
            bytes += parse_docker_size(sz);
            count += 1;
        }
    }
    if bytes == 0 {
        return vec![];
    }
    let mut raw = Raw {
        path: PathBuf::from("brew://cleanup"),
        name: format!("Old Homebrew versions ({} entries)", count),
        rule: rule.id.clone(),
        is_virtual: true,
        sized: Some((Sized::of(bytes, count, 0), vec![])),
        action: Some(ActionKind::Command),
        command: Some(vec!["brew".into(), "cleanup".into(), "--prune=all".into()]),
        ..Default::default()
    };
    raw.reasons.push("superseded formula and cask versions".into());
    vec![raw]
}

// ---------------------------------------------------------------------------
// Exec providers written by mods
// ---------------------------------------------------------------------------

pub fn exec(rule: &Rule) -> Result<Vec<Raw>, String> {
    let cmd = rule.param_list("command");
    if cmd.is_empty() {
        return Err("exec provider needs params.command".into());
    }
    let mut argv: Vec<String> = cmd.clone();
    if let Some(dir) = &rule.mod_dir {
        let first = dir.join(&argv[0]);
        if first.exists() {
            argv[0] = first.to_string_lossy().to_string();
        }
    }
    let timeout = rule.param_u64("timeout").unwrap_or(60);
    let refs: Vec<&str> = argv.iter().map(|s| s.as_str()).collect();
    let out = run_capture(&refs, timeout).ok_or_else(|| format!("`{}` failed or timed out", argv.join(" ")))?;
    let v: Value = serde_json::from_str(&out).map_err(|e| format!("invalid JSON from `{}`: {}", argv[0], e))?;
    let mut list = vec![];
    for it in v.get("items").and_then(|v| v.as_array()).into_iter().flatten() {
        let Some(path) = it.get("path").and_then(|v| v.as_str()) else { continue };
        let mut raw = Raw {
            path: expand(path),
            name: it.get("name").and_then(|v| v.as_str()).unwrap_or(path).to_string(),
            rule: rule.id.clone(),
            last_used: it.get("last_used").and_then(|v| v.as_i64()),
            project: it.get("project").and_then(|v| v.as_str()).map(expand),
            ..Default::default()
        };
        if let Some(b) = it.get("bytes").and_then(|v| v.as_u64()) {
            raw.sized = Some((Sized::of(b, 0, raw.last_used.unwrap_or(0)), vec![]));
        }
        if let Some(c) = it.get("cost").and_then(|v| v.as_str()) {
            raw.cost = serde_json::from_value(Value::String(c.into())).ok();
        }
        if let Some(t) = it.get("tier").and_then(|v| v.as_str()) {
            raw.tier = Tier::parse(t);
        }
        if let Some(r) = it.get("reasons").and_then(|v| v.as_array()) {
            raw.reasons = r.iter().filter_map(|x| x.as_str().map(String::from)).collect();
        }
        if let Some(c) = it.get("command").and_then(|v| v.as_array()) {
            raw.command = Some(c.iter().filter_map(|x| x.as_str().map(String::from)).collect());
            raw.action = Some(ActionKind::Command);
        }
        raw.is_virtual = path.contains("://");
        list.push(raw);
    }
    Ok(list)
}
