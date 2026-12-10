//! Hints that agents, scripts and tools leave about what they create, so poo can find it and
//! tell when it is safe to remove.
//!
//! - `.poo.json` at the root of build output: who made it, for which checkout, how to bring
//!   it back, and when it may go.
//! - `~/.config/poo/hints/*.json`: the same, with a `path`, for output where poo does not look
//!   (`/tmp`, another volume, a tool's own folder).
//! - `poo.json` in a checkout's git dir (`git rev-parse --git-dir`): the agent working there,
//!   whether its task is active or done, and which untracked folders are its build output.
//!
//! Hints go stale: agents crash, folders move, tasks continue after "done". So a hint never
//! decides alone. What poo can check, it checks on every scan (the owner path, the process,
//! that an output is untracked and inside its checkout). A hint that asks for more care is
//! taken as is. A hint that allows less care only shortens a wait: running builds, recent
//! use, an open agent or editor, uncommitted or unpushed work, your safety lists and the
//! safety floor still decide.

use crate::model::Cost;
use crate::procs::Proc;
use serde::Serialize;
use serde_json::Value;
use std::path::{Component, Path, PathBuf};

pub const FOLDER_HINT: &str = ".poo.json";
pub const CHECKOUT_HINT: &str = "poo.json";
/// "active" from a hint nobody rewrote for this long is a crashed or forgotten agent.
pub const ACTIVE_STALE_SECS: i64 = 72 * 3600;
const MAX_BYTES: u64 = 64 * 1024;

/// What a hint says about one folder of build output.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ArtifactHint {
    /// The project or worktree it was built for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The agent or tool that made it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rebuild: Option<String>,
    /// rebuild, redownload or data. Never lowers a rule's cost.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
    /// A process using it now; only believed while that process runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    /// Cold once unused this long.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_hours: Option<u64>,
    /// Cold after this time (unix seconds).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires: Option<i64>,
    /// Warm until this time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_until: Option<i64>,
    /// Review before deleting.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub keep: bool,
    /// Orphaned once the owner is gone (default true).
    pub delete_with_owner: bool,
    /// folder, registry or checkout.
    pub source: String,
    /// When the hint was written (its file's mtime).
    pub written: i64,
}

impl ArtifactHint {
    fn without_cleanup(mut self) -> Self {
        self.expires = None;
        self.idle_hours = None;
        self.delete_with_owner = false;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Active,
    Done,
    Abandoned,
    Keep,
}

/// One untracked folder (or file) a checkout hint says is build output.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Output {
    pub path: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rebuild: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
}

/// What an agent says about the checkout it works in.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct CheckoutHint {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr: Option<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<Output>,
    /// Untracked paths that hold work (notes, local env files): the checkout needs a look.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keep_paths: Vec<PathBuf>,
    pub written: i64,
}

impl CheckoutHint {
    fn without_cleanup(mut self) -> Self {
        if matches!(self.status, Some(Status::Done | Status::Abandoned)) {
            self.status = None;
        }
        self
    }

    pub(crate) fn output_hint(&self, owner: &Path, output: &Output, hints_enabled: bool) -> ArtifactHint {
        ArtifactHint {
            owner: Some(owner.to_path_buf()),
            kind: output.kind.clone(),
            by: self.by.clone(),
            session: self.session.clone(),
            rebuild: output.rebuild.clone(),
            cost: output.cost,
            delete_with_owner: hints_enabled,
            source: "checkout".into(),
            written: self.written,
            ..Default::default()
        }
    }
}

fn read_json(f: &Path) -> Option<(Value, i64)> {
    let md = std::fs::symlink_metadata(f).ok().filter(|m| m.is_file() && m.len() <= MAX_BYTES)?;
    let written = md.modified().ok().map(crate::util::system_time_secs).unwrap_or(0);
    let v: Value = serde_json::from_slice(&std::fs::read(f).ok()?).ok()?;
    Some((v, written))
}

fn text(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(|x| x.as_str()).map(str::trim).filter(|x| !x.is_empty()).map(|s| s.chars().take(500).collect())
}

fn clean_path(s: &str) -> Option<PathBuf> {
    let p = PathBuf::from(crate::util::expand(s));
    (!p.components().any(|c| matches!(c, Component::ParentDir))).then_some(p)
}

fn abs_path(v: &Value, k: &str) -> Option<PathBuf> {
    text(v, k).and_then(|s| clean_path(&s)).filter(|p| p.is_absolute())
}

fn cost_of(v: &Value) -> Option<Cost> {
    match text(v, "cost").as_deref() {
        Some("rebuild") => Some(Cost::Rebuild),
        Some("redownload") => Some(Cost::Redownload),
        Some("data") => Some(Cost::Data),
        // "none" would make it junk: a hint cannot do that.
        _ => None,
    }
}

fn pid_of(v: &Value) -> Option<i32> {
    v.get("pid").and_then(|x| x.as_i64()).filter(|p| *p > 1 && *p < i32::MAX as i64).map(|p| p as i32)
}

/// Unix seconds, or an ISO 8601 date or time (`2026-12-15`, `2026-12-15T18:00:00Z`,
/// `...+01:00`). A date alone is midnight UTC.
pub fn parse_time(v: &Value) -> Option<i64> {
    if let Some(n) = v.as_i64() {
        return Some(if n > 100_000_000_000 { n / 1000 } else { n });
    }
    let s = v.as_str()?.trim();
    let num = |a: usize, b: usize| s.get(a..b).and_then(|x| x.parse::<i64>().ok());
    let (y, m, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    if s.get(4..5) != Some("-") || s.get(7..8) != Some("-") || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let mut secs = days_from_civil(y, m as u32, d as u32) * 86400;
    if s.len() > 10 {
        let rest = s.get(10..)?;
        if !rest.starts_with('T') && !rest.starts_with(' ') {
            return None;
        }
        let (hh, mm) = (num(11, 13)?, num(14, 16)?);
        let ss = if s.get(16..17) == Some(":") { num(17, 19)? } else { 0 };
        secs += hh * 3600 + mm * 60 + ss;
        let tz = &rest[rest.find(|c: char| c == 'Z' || c == '+' || (c == '-')).unwrap_or(rest.len())..];
        if tz.len() >= 6 && (tz.starts_with('+') || tz.starts_with('-')) {
            let off = tz[1..3].parse::<i64>().ok()? * 3600 + tz[4..6].parse::<i64>().ok()? * 60;
            secs += if tz.starts_with('+') { -off } else { off };
        }
    }
    Some(secs)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn parse_artifact(v: &Value, source: &str, written: i64) -> ArtifactHint {
    ArtifactHint {
        owner: abs_path(v, "owner"),
        kind: text(v, "kind"),
        by: text(v, "by"),
        session: text(v, "session"),
        rebuild: text(v, "rebuild"),
        cost: cost_of(v),
        pid: pid_of(v),
        process: text(v, "process"),
        idle_hours: v.get("idle_hours").and_then(|x| x.as_u64()).filter(|h| *h > 0),
        expires: v.get("expires").and_then(parse_time),
        keep_until: v.get("keep_until").and_then(parse_time),
        keep: v.get("keep").and_then(|x| x.as_bool()).unwrap_or(false),
        delete_with_owner: v.get("delete_with_owner").and_then(|x| x.as_bool()).unwrap_or(true),
        source: source.into(),
        written,
    }
}

/// `.poo.json` in the folder itself.
pub fn folder_hint(dir: &Path) -> Option<ArtifactHint> {
    let (v, written) = read_json(&dir.join(FOLDER_HINT))?;
    v.is_object().then(|| parse_artifact(&v, "folder", written))
}

pub fn registry_dir() -> PathBuf {
    crate::config::config_dir().join("hints")
}

pub(crate) fn is_hint_rule(id: &str, provider: Option<&str>) -> bool {
    matches!(id, "hint.folder" | "hint.declared") || provider == Some("hints")
}

pub(crate) struct RegistryEntry {
    path: PathBuf,
    fields: Value,
    written: i64,
}

/// One object with a `path` per file, or an array of them.
pub(crate) fn registry_entries() -> Vec<RegistryEntry> {
    let Ok(rd) = std::fs::read_dir(registry_dir()) else { return vec![] };
    let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().map_or(false, |x| x == "json")).collect();
    files.sort();
    let mut out = vec![];
    for f in files {
        let Some((v, written)) = read_json(&f) else { continue };
        let list = match v {
            Value::Array(a) => a,
            Value::Object(_) => vec![v],
            _ => continue,
        };
        for fields in list.into_iter().take(1000) {
            let Some(path) = abs_path(&fields, "path") else { continue };
            out.push(RegistryEntry { path, fields, written });
        }
    }
    out
}

pub(crate) fn registry_fingerprint(entries: &[RegistryEntry]) -> String {
    let declarations: Vec<_> = entries.iter().map(|entry| (&entry.path, &entry.fields)).collect();
    crate::util::short_hash(&serde_json::json!(declarations).to_string())
}

pub(crate) fn registry_hints(entries: Vec<RegistryEntry>) -> Vec<(PathBuf, ArtifactHint)> {
    let mut out: Vec<(PathBuf, ArtifactHint)> = vec![];
    for RegistryEntry { path, fields, written } in entries {
        if std::fs::symlink_metadata(&path).map_or(true, |m| m.file_type().is_symlink())
            || out.iter().any(|(p, _)| p == &path)
        {
            continue;
        }
        out.push((path, parse_artifact(&fields, "registry", written)));
    }
    out
}

/// Registry hints for existing paths.
pub fn registry() -> Vec<(PathBuf, ArtifactHint)> {
    registry_hints(registry_entries())
}

/// The hint for a folder: its own `.poo.json`, else its registry entry.
pub fn artifact_hint(dir: &Path, registry: &[(PathBuf, ArtifactHint)], hints_enabled: bool) -> Option<ArtifactHint> {
    let hint = folder_hint(dir).or_else(|| registry.iter().find(|(p, _)| p == dir).map(|(_, h)| h.clone()))?;
    Some(if hints_enabled { hint } else { hint.without_cleanup() })
}

fn parse_output(v: &Value, checkout: &Path) -> Option<Output> {
    let (raw, obj) = match v {
        Value::String(s) => (s.clone(), None),
        Value::Object(_) => (text(v, "path")?, Some(v)),
        _ => return None,
    };
    let p = clean_path(raw.trim_end_matches('/'))?;
    let p = if p.is_absolute() { p } else { checkout.join(p) };
    // Inside the checkout and not the checkout itself.
    if !p.starts_with(checkout) || p == checkout || p.components().any(|c| c.as_os_str() == ".git") {
        return None;
    }
    Some(Output { path: p, kind: obj.and_then(|o| text(o, "kind")), rebuild: obj.and_then(|o| text(o, "rebuild")), cost: obj.and_then(cost_of) })
}

pub fn parse_checkout(v: &Value, checkout: &Path, written: i64) -> CheckoutHint {
    let list = |k: &str| v.get(k).and_then(|x| x.as_array()).cloned().unwrap_or_default();
    CheckoutHint {
        by: text(v, "by"),
        session: text(v, "session"),
        task: text(v, "task"),
        status: match text(v, "status").as_deref() {
            Some("active") => Some(Status::Active),
            Some("done") => Some(Status::Done),
            Some("abandoned") => Some(Status::Abandoned),
            Some("keep") => Some(Status::Keep),
            _ => None,
        },
        pid: pid_of(v),
        process: text(v, "process"),
        pr: v.get("pr").filter(|x| x.is_u64() || x.is_string()).cloned(),
        outputs: list("outputs").iter().take(100).filter_map(|o| parse_output(o, checkout)).collect(),
        keep_paths: list("keep_paths").iter().take(100).filter_map(|o| parse_output(o, checkout)).map(|o| o.path).collect(),
        written,
    }
}

/// `poo.json` in the checkout's git dir: outside the working tree, so git status never sees
/// it, and gone with the worktree.
pub fn checkout_hint(checkout: &Path, hints_enabled: bool) -> Option<CheckoutHint> {
    let gd = crate::providers::git::git_dir(checkout)?;
    let (v, written) = read_json(&gd.join(CHECKOUT_HINT))?;
    if !v.is_object() {
        return None;
    }
    let hint = parse_checkout(&v, checkout, written);
    Some(if hints_enabled { hint } else { hint.without_cleanup() })
}

/// The running process a hint names, if it still runs under that name.
pub fn alive<'a>(procs: &'a [Proc], pid: i32, process: Option<&str>) -> Option<&'a Proc> {
    procs.iter().find(|p| {
        p.pid == pid
            && process.map_or(true, |want| {
                let w = want.to_lowercase();
                let (n, t) = (p.name.to_lowercase(), p.tool.to_lowercase());
                n == w || t == w || (n.len() >= 15 && w.starts_with(&n))
            })
    })
}

/// Whether git tracks anything at or below `path` in `checkout` (unknown counts as yes).
pub fn tracked(checkout: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(checkout) else { return true };
    let rel = rel.to_string_lossy().to_string();
    match crate::util::run_capture(&["git", "--no-optional-locks", "-C", &checkout.to_string_lossy(), "ls-files", "-z", "--", &rel], 20) {
        Some(out) => !out.trim_matches('\0').trim().is_empty(),
        None => true,
    }
}

/// Checks a declared output before poo believes it: there, not a link, no checkout inside,
/// nothing git tracks.
pub fn verify_output(checkout: &Path, o: &Output) -> Result<(), String> {
    let md = std::fs::symlink_metadata(&o.path).map_err(|_| "not there".to_string())?;
    if md.file_type().is_symlink() {
        return Err("is a symlink".into());
    }
    let mut a = o.path.parent();
    while let Some(d) = a {
        if d == checkout {
            break;
        }
        if std::fs::symlink_metadata(d).map_or(true, |m| m.file_type().is_symlink()) {
            return Err("a folder above it is a symlink".into());
        }
        a = d.parent();
    }
    if md.is_dir() && std::fs::symlink_metadata(o.path.join(".git")).is_ok() {
        return Err("holds a git checkout".into());
    }
    if tracked(checkout, &o.path) {
        return Err("git tracks files in it".into());
    }
    Ok(())
}

/// Before cleaning an item poo only knows from a hint: is it still declared, and still safe
/// to call build output?
pub fn still_declared(path: &Path, project: Option<&Path>) -> Result<(), String> {
    if registry().iter().any(|(p, _)| p == path) {
        if std::fs::symlink_metadata(path.join(".git")).is_ok() {
            return Err("holds a git checkout".into());
        }
        return Ok(());
    }
    let checkout = project.ok_or("no hint declares it any more")?;
    let h = checkout_hint(checkout, false).ok_or("its checkout's hint is gone")?;
    let o = h.outputs.iter().find(|o| o.path == path).ok_or("its checkout's hint no longer lists it")?;
    verify_output(checkout, o)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn times() {
        assert_eq!(parse_time(&json!("1970-01-02")), Some(86400));
        assert_eq!(parse_time(&json!("2026-12-08T00:00:00Z")), Some(1796688000));
        assert_eq!(parse_time(&json!("2026-12-08T01:00:00+01:00")), Some(1796688000));
        assert_eq!(parse_time(&json!("2026-12-08 00:30")), Some(1796689800));
        assert_eq!(parse_time(&json!(1796688000)), Some(1796688000));
        assert_eq!(parse_time(&json!(1796688000123i64)), Some(1796688000));
        assert_eq!(parse_time(&json!("soon")), None);
        assert_eq!(parse_time(&json!("2026-13-01")), None);
    }

    #[test]
    fn artifact_fields_and_limits() {
        let h = parse_artifact(&json!({"owner": "/w/a", "cost": "none", "pid": 1, "idle_hours": 0, "expires": "2026-12-09", "keep": true}), "folder", 5);
        assert_eq!(h.owner.as_deref(), Some(Path::new("/w/a")));
        assert_eq!((h.cost, h.pid, h.idle_hours), (None, None, None), "no junk, no launchd, no zero window");
        assert!(h.keep && h.delete_with_owner && h.expires.is_some());
        assert_eq!(parse_artifact(&json!({"owner": "relative/x"}), "folder", 0).owner, None);
        assert_eq!(parse_artifact(&json!({"owner": "/w/../etc"}), "folder", 0).owner, None);
    }

    #[test]
    fn outputs_stay_inside_their_checkout() {
        let k = Path::new("/w/app");
        let h = parse_checkout(&json!({"status": "done", "outputs": ["build/dd/", {"path": "/w/app/.cache", "cost": "redownload"}, "../other", "/etc", ".", ".git/x"], "keep_paths": ["notes"]}), k, 0);
        assert_eq!(h.status, Some(Status::Done));
        assert_eq!(h.outputs.iter().map(|o| o.path.clone()).collect::<Vec<_>>(), vec![k.join("build/dd"), k.join(".cache")]);
        assert_eq!(h.outputs[1].cost, Some(Cost::Redownload));
        assert_eq!(h.keep_paths, vec![k.join("notes")]);
    }
}

/// Fields `poo hint` sets. Absent ones keep what the file already says.
#[derive(Default)]
pub struct Write {
    pub fields: serde_json::Map<String, Value>,
    pub outputs: Vec<String>,
    pub keep_paths: Vec<String>,
}

/// Merges `w` into the JSON object at `f` (creating it), writing atomically. Returns the object.
fn merge_into(f: &Path, w: &Write) -> Result<Value, String> {
    let mut obj = read_json(f).and_then(|(v, _)| v.as_object().cloned()).unwrap_or_default();
    for (k, v) in &w.fields {
        if v.is_null() {
            obj.remove(k);
        } else {
            obj.insert(k.clone(), v.clone());
        }
    }
    for (key, add) in [("outputs", &w.outputs), ("keep_paths", &w.keep_paths)] {
        if add.is_empty() {
            continue;
        }
        let mut list: Vec<Value> = obj.get(key).and_then(|v| v.as_array().cloned()).unwrap_or_default();
        for a in add {
            if !list.iter().any(|x| x.as_str() == Some(a) || x["path"].as_str() == Some(a)) {
                list.push(Value::String(a.clone()));
            }
        }
        obj.insert(key.into(), Value::Array(list));
    }
    let v = Value::Object(obj);
    if let Some(d) = f.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {}", d.display(), e))?;
    }
    let tmp = f.with_extension(format!("json.{}", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec_pretty(&v).unwrap_or_default()).map_err(|e| format!("{}: {}", tmp.display(), e))?;
    std::fs::rename(&tmp, f).map_err(|e| format!("{}: {}", f.display(), e))?;
    Ok(v)
}

/// Writes an artifact hint: `.poo.json` in the folder, or a registry entry for it.
/// A checkout is never build output, so its root is refused.
pub fn write_artifact(dir: &Path, w: &mut Write, registry: bool) -> Result<(PathBuf, Value), String> {
    let dir = std::fs::canonicalize(dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
    if !dir.is_dir() {
        return Err(format!("{} is not a folder", dir.display()));
    }
    if dir.join(".git").exists() {
        return Err(format!("{} is a checkout, not build output; use --checkout", dir.display()));
    }
    if dir == crate::util::home() || dir.parent().is_none() {
        return Err(format!("{} is too broad to be build output", dir.display()));
    }
    let f = if registry {
        w.fields.insert("path".into(), Value::String(dir.to_string_lossy().into()));
        let slug: String = dir.to_string_lossy().trim_start_matches('/').chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect();
        registry_dir().join(format!("{}.json", &slug[slug.len().saturating_sub(180)..]))
    } else {
        dir.join(FOLDER_HINT)
    };
    let v = merge_into(&f, w)?;
    Ok((f, v))
}

/// Writes the checkout hint in the git dir of the checkout holding `dir`.
pub fn write_checkout(dir: &Path, w: &mut Write) -> Result<(PathBuf, PathBuf, Value), String> {
    let dir = std::fs::canonicalize(dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
    let checkout = dir.ancestors().find(|a| a.join(".git").exists()).ok_or_else(|| format!("{} is not inside a git checkout", dir.display()))?.to_path_buf();
    let gd = crate::providers::git::git_dir(&checkout).ok_or("its git dir could not be found")?;
    if let Some(s) = w.fields.get("status").and_then(|s| s.as_str()) {
        if !["active", "done", "abandoned", "keep"].contains(&s) {
            return Err(format!("status is active, done, abandoned or keep, not {}", s));
        }
    }
    // Stored relative to the checkout, so they still hold if it moves.
    for list in [&mut w.outputs, &mut w.keep_paths] {
        for p in list.iter_mut() {
            let abs = if Path::new(p.as_str()).is_absolute() { PathBuf::from(&*p) } else { dir.join(&*p) };
            let rel = abs.strip_prefix(&checkout).map(Path::to_path_buf).unwrap_or_default();
            if rel.as_os_str().is_empty() || rel.components().any(|c| !matches!(c, Component::Normal(_))) || rel.starts_with(".git") {
                return Err(format!("{} is not a path inside {}", p, checkout.display()));
            }
            *p = rel.to_string_lossy().into_owned();
        }
    }
    let v = merge_into(&gd.join(CHECKOUT_HINT), w)?;
    Ok((checkout, gd.join(CHECKOUT_HINT), v))
}
