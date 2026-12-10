//! Durable receipts for scheduled, hook and command-line cleans.

use crate::model::{Item, Tier};
use crate::util::iso8601;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) const HISTORY_APPEND_ERROR: &str = "could not append clean history";

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Outcome {
    Pending,
    Cleaned,
    Skipped,
    Failed,
    Refused,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct WorktreeRecovery {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) rescue_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) rescue_oid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) stash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) stash_message: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) stash_verified: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Recovery {
    #[serde(flatten)]
    worktree: WorktreeRecovery,
    pub(crate) repo: String,
    pub(crate) note: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RunItem {
    id: String,
    pub(crate) path: String,
    rule: String,
    tier: Tier,
    bytes: u64,
    pub(crate) outcome: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    freed_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) recovery: Option<Recovery>,
}

impl RunItem {
    pub(crate) fn history_error(&self) -> Option<&str> {
        self.note.as_deref().filter(|note| note.starts_with(HISTORY_APPEND_ERROR))
    }
}

impl Recovery {
    fn is_indexed(&self, backups: &[crate::backup::Backup]) -> bool {
        let worktree = &self.worktree;
        if worktree.stash.is_none() && worktree.stash_message.is_none()
            && worktree.rescue_branch.is_none() && worktree.rescue_oid.is_none()
        {
            return false;
        }
        let matching = |kind, oid: Option<&str>, name: Option<&str>| {
            backups.iter().any(|backup| {
                backup.kind == kind
                    && backup.repo.as_deref() == Some(self.repo.as_str())
                    && oid.is_none_or(|oid| backup.oid.as_deref() == Some(oid))
                    && name.is_none_or(|name| backup.r#ref.as_deref() == Some(name))
            })
        };
        let stash = match (&worktree.stash, &worktree.stash_message) {
            (Some(oid), _) => matching("stash", Some(oid), None),
            (None, Some(message)) => matching("stash", None, Some(message)),
            (None, None) => true,
        };
        let branch = match (&worktree.rescue_branch, &worktree.rescue_oid) {
            (Some(name), Some(oid)) => matching("branch", Some(oid), Some(name)),
            (None, None) => true,
            _ => false,
        };
        stash && branch
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Totals {
    cleaned: usize,
    skipped: usize,
    failed: usize,
    refused: usize,
    freed_bytes: u64,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Snapshot {
    schema: u8,
    actor: String,
    plan: Option<String>,
    pub(crate) started_at: i64,
    free_before: u64,
    pub(crate) items: Vec<RunItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) notes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) finished_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    free_after: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    totals: Option<Totals>,
}

pub(crate) fn directory() -> PathBuf {
    crate::config::state_dir().join("runs")
}

pub(crate) fn started_at_from_name(name: &str) -> Option<i64> {
    let end = name.find("Z-")?;
    time::OffsetDateTime::parse(&name[..=end], &time::format_description::well_known::Rfc3339)
        .ok()
        .map(|timestamp| timestamp.unix_timestamp())
}

#[derive(Default)]
pub(crate) struct Recorder {
    run: Option<(String, Snapshot)>,
    pub(crate) warning: Option<String>,
    last_saved: Option<Instant>,
}

pub(crate) struct ItemRecorder<'a> {
    recorder: &'a mut Recorder,
    index: usize,
}

impl ItemRecorder<'_> {
    pub(crate) fn save_recovery(&mut self, worktree: &WorktreeRecovery, repo: &str, note: &str) -> Result<(), String> {
        let Some((_, run)) = &mut self.recorder.run else {
            return self.recorder.warning.clone().map_or(Ok(()), Err);
        };
        let item = &mut run.items[self.index];
        let recovery = item.recovery.get_or_insert_with(|| Recovery {
            worktree: WorktreeRecovery::default(),
            repo: repo.to_owned(),
            note: String::new(),
        });
        recovery.worktree = worktree.clone();
        if !recovery.note.is_empty() {
            recovery.note.push('\n');
        }
        recovery.note.push_str(note);
        self.recorder.save(true)
    }
}

impl Recorder {
    pub(crate) fn start(
        items: &[&Item],
        actor: &str,
        plan: Option<&str>,
        free: u64,
        keep_days: u32,
        allow_snapshot_failure: bool,
        lock: Option<&crate::schedule::RunLock>,
    ) -> Result<Self, String> {
        let mut recorder = Self::default();
        if !items.is_empty() {
            let time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let started_at = time.as_secs() as i64;
            let timestamp = iso8601(started_at);
            let label: String = actor
                .chars()
                .take(64)
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_') {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            let prefix = timestamp.trim_end_matches('Z');
            let name = format!("{prefix}.{:09}Z-{label}.json", time.subsec_nanos());
            let snapshot = Snapshot {
                schema: 1,
                actor: actor.to_string(),
                plan: plan.map(String::from),
                started_at,
                free_before: free,
                items: items
                    .iter()
                    .map(|i| RunItem {
                        id: i.id.clone(),
                        path: i.path.clone(),
                        rule: i.rule.clone(),
                        tier: i.tier,
                        bytes: i.total_bytes,
                        outcome: Outcome::Pending,
                        reason: None,
                        freed_bytes: None,
                        note: None,
                        recovery: None,
                    })
                    .collect(),
                    notes: vec![],
                finished_at: None,
                free_after: None,
                totals: None,
            };
            match lock.map_or(Ok(()), |lock| lock.set_snapshot(&name)) {
                Ok(()) => {
                    recorder.run = Some((name, snapshot));
                    let _ = recorder.save(true);
                }
                Err(error) => {
                    recorder.warning = Some(format!("snapshot unwritable: could not write run lock note: {error}"));
                }
            }
            if !allow_snapshot_failure {
                if let Some(warning) = recorder.warning {
                    return Err(warning);
                }
            }
        }
        prune(keep_days);
        Ok(recorder)
    }

    pub(crate) fn name(&self) -> Option<&str> {
        self.run.as_ref().map(|(name, _)| name.as_str())
    }

    pub(crate) fn item(&mut self, index: usize) -> ItemRecorder<'_> {
        ItemRecorder { recorder: self, index }
    }

    pub(crate) fn record(
        &mut self,
        index: usize,
        outcome: Outcome,
        reason: Option<&str>,
        freed_bytes: u64,
        note: Option<String>,
    ) {
        if let Some((_, run)) = &mut self.run {
            let item = &mut run.items[index];
            item.outcome = outcome;
            item.reason = reason.map(String::from);
            item.freed_bytes = Some(freed_bytes);
            item.note = note;
            if self.last_saved.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
                let _ = self.save(false);
            }
        }
    }

    pub(crate) fn finish(&mut self, free_after: u64, cancelled: bool, notes: &[String]) {
        if let Some((_, run)) = &mut self.run {
            run.notes = notes.to_vec();
            let mut totals = Totals::default();
            for item in &mut run.items {
                if cancelled && item.outcome == Outcome::Pending {
                    item.outcome = Outcome::Skipped;
                    item.reason = Some("cancelled before this item".into());
                    item.freed_bytes = Some(0);
                }
                match item.outcome {
                    Outcome::Pending => return,
                    Outcome::Cleaned => totals.cleaned += 1,
                    Outcome::Skipped => totals.skipped += 1,
                    Outcome::Failed => totals.failed += 1,
                    Outcome::Refused => totals.refused += 1,
                }
                totals.freed_bytes += item.freed_bytes.unwrap_or(0);
            }
            run.finished_at = Some(crate::util::now());
            run.free_after = Some(free_after);
            run.totals = Some(totals);
            let _ = self.save(true);
        }
    }

    fn save(&mut self, durable: bool) -> Result<(), String> {
        if let Some((name, run)) = &self.run {
            match write(name, run, durable) {
                Ok(()) => self.last_saved = Some(Instant::now()),
                Err(error) => {
                    self.last_saved = None;
                    let warning = format!("snapshot unwritable: {error}");
                    self.warning = Some(warning.clone());
                    return Err(warning);
                }
            }
        }
        Ok(())
    }
}

fn write(name: &str, snapshot: &Snapshot, durable: bool) -> io::Result<()> {
    let dir = directory();
    fs::create_dir_all(&dir)?;
    let path = dir.join(name);
    let tmp = dir.join(format!("{name}.tmp"));
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let result = (|| {
        let mut writer = BufWriter::new(file);
        serde_json::to_writer(&mut writer, snapshot)?;
        writer.flush()?;
        if durable {
            writer.get_ref().sync_all()?;
        }
        fs::rename(&tmp, &path)?;
        if durable {
            fs::File::open(&dir)?.sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn prune(days: u32) {
    if days == 0 {
        return;
    }
    let age_limit = Duration::from_secs(u64::from(days) * 86400);
    let Ok(entries) = fs::read_dir(directory()) else {
        return;
    };
    let mut backups = None;
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|ty| ty.is_file()) {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if (name.ends_with(".json") || name.ends_with(".json.tmp"))
            && entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > age_limit)
        {
            let path = entry.path();
            let Ok(file) = fs::File::open(&path) else { continue };
            let Ok(snapshot) = serde_json::from_reader::<_, Snapshot>(io::BufReader::new(file)) else { continue };
            let keep = snapshot.items.iter().filter_map(|item| item.recovery.as_ref()).any(|recovery| {
                let records = backups.get_or_insert_with(|| crate::backup::read_available().unwrap_or_default().0);
                !recovery.is_indexed(records)
            });
            if !keep {
                let _ = fs::remove_file(path);
            }
        }
    }
}
