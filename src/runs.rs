//! Durable receipts for scheduled, hook and command-line cleans.

use crate::model::{Item, Tier};
use crate::util::iso8601;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Outcome {
    Pending,
    Cleaned,
    Skipped,
    Failed,
    Refused,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RunItem {
    id: String,
    path: String,
    rule: String,
    tier: Tier,
    bytes: u64,
    pub(crate) outcome: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    freed_bytes: Option<u64>,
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

#[derive(Default)]
pub(crate) struct Recorder {
    run: Option<(String, Snapshot)>,
    pub(crate) warning: Option<String>,
    guard: bool,
}

impl Recorder {
    pub(crate) fn start(
        items: &[&Item],
        actor: &str,
        plan: Option<&str>,
        free: u64,
        keep_days: u32,
        guard: bool,
    ) -> Result<Self, String> {
        let mut recorder = Self {
            guard,
            ..Self::default()
        };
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
                    })
                    .collect(),
                finished_at: None,
                free_after: None,
                totals: None,
            };
            if let Err(error) = write(&name, &snapshot) {
                let warning = format!("snapshot unwritable: {error}");
                if !guard {
                    return Err(warning);
                }
                recorder.warning = Some(warning);
            } else {
                recorder.run = Some((name, snapshot));
            }
        }
        prune(keep_days);
        Ok(recorder)
    }

    pub(crate) fn name(&self) -> Option<&str> {
        self.run.as_ref().map(|(name, _)| name.as_str())
    }

    pub(crate) fn can_continue(&self) -> bool {
        self.guard || self.warning.is_none()
    }

    pub(crate) fn record(
        &mut self,
        index: usize,
        outcome: Outcome,
        reason: Option<&str>,
        freed_bytes: u64,
    ) {
        if let Some((_, run)) = &mut self.run {
            let item = &mut run.items[index];
            item.outcome = outcome;
            item.reason = reason.map(String::from);
            item.freed_bytes = Some(freed_bytes);
            self.save();
        }
    }

    pub(crate) fn finish(&mut self, free_after: u64, cancelled: bool) {
        if let Some((_, run)) = &mut self.run {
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
            self.save();
        }
    }

    fn save(&mut self) {
        if self.warning.is_none() {
            if let Some((name, run)) = &self.run {
                if let Err(error) = write(name, run) {
                    self.warning = Some(format!("snapshot unwritable: {error}"));
                }
            }
        }
    }
}

fn write(name: &str, snapshot: &Snapshot) -> io::Result<()> {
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
        writer.get_ref().sync_all()?;
        fs::rename(&tmp, &path)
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
            let _ = fs::remove_file(entry.path());
        }
    }
}
