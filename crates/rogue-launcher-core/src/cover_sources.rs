// SPDX-License-Identifier: GPL-3.0-or-later

//! Persistent metadata about where each cover came from and whether the last
//! automatic lookup succeeded.
//!
//! Missing results are remembered for a limited time so repeated automatic
//! passes do not hammer the providers, but an explicit refresh always bypasses
//! the negative cache. Errors are never cached: they must be retried.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fsutil::write_atomic;
use crate::providers::ProviderKind;
use crate::util::now_unix;

/// How long a "not found" result is reused by automatic passes.
pub const NEGATIVE_TTL_SECS: i64 = 6 * 60 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CoverOutcome {
    /// No lookup was recorded yet.
    #[default]
    Unknown,
    /// A cover was downloaded and stored.
    Found,
    /// Providers answered correctly but none had a usable cover.
    NotFound,
    /// At least one provider or download failed (authentication, network...).
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoverSource {
    pub game_id: String,
    pub provider: ProviderKind,
    pub original_url: String,
    pub local_path: PathBuf,
    pub fetched_at: i64,
    pub resource_id: String,
    /// A manually chosen cover is never replaced by automatic downloads.
    #[serde(default)]
    pub manual: bool,
    #[serde(default)]
    pub outcome: CoverOutcome,
    /// Unix time of the last automatic attempt (found or not).
    #[serde(default)]
    pub last_attempt: i64,
}

#[derive(Debug, Clone, Default)]
pub struct CoverSources {
    path: PathBuf,
    entries: Vec<CoverSource>,
    /// `game_id` -> position in `entries`, kept in sync by `record`/`remove`.
    index: HashMap<String, usize>,
    /// `(modified nano timestamp, length)` of the file this state came from.
    stamp: Option<(u64, u64)>,
    /// Entries changed locally since the last save/reload; merges replay
    /// only these onto the current file so concurrent writers (the update
    /// worker and manual picks) never clobber each other.
    dirty: HashSet<String>,
    removed: HashSet<String>,
}

impl CoverSources {
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let text = fs::read_to_string(&path).ok();
        let entries = text
            .as_deref()
            .and_then(|text| serde_json::from_str::<Vec<CoverSource>>(text).ok())
            .unwrap_or_default();
        let stamp = crate::util::file_stamp(&path);
        Self::from_entries(path, entries, stamp)
    }

    fn from_entries(path: PathBuf, entries: Vec<CoverSource>, stamp: Option<(u64, u64)>) -> Self {
        let index = entries
            .iter()
            .enumerate()
            .map(|(position, entry)| (entry.game_id.clone(), position))
            .collect();
        Self {
            path,
            entries,
            index,
            stamp,
            dirty: HashSet::new(),
            removed: HashSet::new(),
        }
    }

    /// Reloads from disk only when another writer (the cover manager)
    /// changed the file. Avoids re-reading and re-parsing the whole cache for
    /// every download of a long cover update. Unsaved local changes are kept
    /// on top of the disk state.
    pub fn reload_if_changed(&mut self) {
        if crate::util::file_stamp(&self.path) == self.stamp {
            return;
        }
        let disk = Self::open(self.path.clone());
        let merged = self.overlay_changes(disk.entries);
        let dirty = std::mem::take(&mut self.dirty);
        let removed = std::mem::take(&mut self.removed);
        let mut fresh = Self::from_entries(self.path.clone(), merged, disk.stamp);
        fresh.dirty = dirty;
        fresh.removed = removed;
        *self = fresh;
    }

    /// Disk entries with this instance's unsaved removals and records applied
    /// on top, in disk order (new entries appended).
    fn overlay_changes(&self, disk_entries: Vec<CoverSource>) -> Vec<CoverSource> {
        let mut merged: Vec<CoverSource> = disk_entries
            .into_iter()
            .filter(|entry| !self.removed.contains(&entry.game_id))
            .collect();
        let mut positions: HashMap<String, usize> = merged
            .iter()
            .enumerate()
            .map(|(position, entry)| (entry.game_id.clone(), position))
            .collect();
        for entry in self
            .entries
            .iter()
            .filter(|entry| self.dirty.contains(&entry.game_id))
        {
            match positions.get(&entry.game_id) {
                Some(&position) => merged[position] = entry.clone(),
                None => {
                    positions.insert(entry.game_id.clone(), merged.len());
                    merged.push(entry.clone());
                }
            }
        }
        merged
    }

    pub fn get(&self, game_id: &str) -> Option<&CoverSource> {
        self.index
            .get(game_id)
            .and_then(|&position| self.entries.get(position))
    }

    pub fn record(&mut self, source: CoverSource) {
        self.removed.remove(&source.game_id);
        self.dirty.insert(source.game_id.clone());
        match self.index.get(&source.game_id) {
            Some(&position) => self.entries[position] = source,
            None => {
                self.index
                    .insert(source.game_id.clone(), self.entries.len());
                self.entries.push(source);
            }
        }
    }

    pub fn remove(&mut self, game_id: &str) {
        self.dirty.remove(game_id);
        self.removed.insert(game_id.to_string());
        let Some(position) = self.index.remove(game_id) else {
            return;
        };
        self.entries.remove(position);
        // Positions after the removed entry shifted by one.
        for value in self.index.values_mut() {
            if *value > position {
                *value -= 1;
            }
        }
    }

    pub fn entries(&self) -> &[CoverSource] {
        &self.entries
    }

    /// Forgets every automatic lookup (including negative-cache entries) while
    /// keeping manual picks, so existing games are queried again from scratch.
    pub fn remove_automatic(&mut self) -> usize {
        let ids: Vec<String> = self
            .entries
            .iter()
            .filter(|entry| !entry.manual)
            .map(|entry| entry.game_id.clone())
            .collect();
        for id in &ids {
            self.remove(id);
        }
        ids.len()
    }

    pub fn save(&mut self) -> std::io::Result<()> {
        if self.dirty.is_empty() && self.removed.is_empty() {
            return Ok(());
        }
        // Merge onto the current file so a concurrent writer's entries
        // (e.g. a manual pick) are never overwritten by this stale copy.
        let disk = Self::open(self.path.clone());
        let merged = self.overlay_changes(disk.entries);
        let bytes = serde_json::to_vec(&merged)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        write_atomic(&self.path, &bytes, false)?;
        let stamp = crate::util::file_stamp(&self.path);
        *self = Self::from_entries(self.path.clone(), merged, stamp);
        Ok(())
    }

    /// A manual selection only protects a file that still exists. A stale
    /// manual entry (user deleted the image) must not block new downloads.
    pub fn is_manual(&self, game_id: &str) -> bool {
        self.get(game_id)
            .is_some_and(|entry| entry.manual && entry.local_path.is_file())
    }

    /// State used by the UI and by automatic passes.
    pub fn state(&self, game_id: &str, now: i64) -> CoverState {
        let Some(entry) = self.get(game_id) else {
            return CoverState::NeverTried;
        };
        if entry.manual {
            if entry.local_path.is_file() {
                return CoverState::Manual;
            }
            return CoverState::NeverTried;
        }
        match entry.outcome {
            CoverOutcome::Found if entry.local_path.is_file() => CoverState::Valid,
            CoverOutcome::Found => CoverState::Missing,
            CoverOutcome::NotFound => {
                if now.saturating_sub(entry.last_attempt) < NEGATIVE_TTL_SECS {
                    CoverState::RecentlyNotFound
                } else {
                    CoverState::Missing
                }
            }
            CoverOutcome::Error => CoverState::Missing,
            CoverOutcome::Unknown => CoverState::NeverTried,
        }
    }

    /// Whether an automatic pass should query this game.
    ///
    /// `force` is set by explicit "refresh/retry" commands and always bypasses
    /// both the negative cache and an existing automatic cover.
    pub fn should_query(&self, game_id: &str, force: bool, now: i64) -> bool {
        if force {
            return !self.is_manual(game_id);
        }
        match self.state(game_id, now) {
            CoverState::Valid | CoverState::Manual => false,
            CoverState::RecentlyNotFound => false,
            CoverState::NeverTried | CoverState::Missing => true,
        }
    }

    pub fn record_found(
        &mut self,
        game_id: &str,
        provider: ProviderKind,
        original_url: &str,
        local_path: &Path,
        resource_id: &str,
    ) {
        if self.is_manual(game_id) {
            return;
        }
        let now = now_unix();
        self.record(CoverSource {
            game_id: game_id.to_string(),
            provider,
            original_url: original_url.to_string(),
            local_path: local_path.to_path_buf(),
            fetched_at: now,
            resource_id: resource_id.to_string(),
            manual: false,
            outcome: CoverOutcome::Found,
            last_attempt: now,
        });
    }

    pub fn record_missing(&mut self, game_id: &str, outcome: CoverOutcome) {
        if self.is_manual(game_id) {
            return;
        }
        let now = now_unix();
        let existing = self.get(game_id).cloned();
        self.record(CoverSource {
            game_id: game_id.to_string(),
            provider: existing
                .as_ref()
                .map(|entry| entry.provider)
                .unwrap_or_default(),
            original_url: existing
                .as_ref()
                .map(|entry| entry.original_url.clone())
                .unwrap_or_default(),
            local_path: existing
                .as_ref()
                .map(|entry| entry.local_path.clone())
                .unwrap_or_default(),
            fetched_at: existing.as_ref().map(|entry| entry.fetched_at).unwrap_or(0),
            resource_id: existing
                .as_ref()
                .map(|entry| entry.resource_id.clone())
                .unwrap_or_default(),
            manual: false,
            outcome,
            last_attempt: now,
        });
    }

    pub fn record_manual(&mut self, game_id: &str, local_path: &Path) {
        self.record_manual_from(game_id, ProviderKind::SteamGridDb, local_path);
    }

    pub fn record_manual_from(&mut self, game_id: &str, provider: ProviderKind, local_path: &Path) {
        let now = now_unix();
        self.record(CoverSource {
            game_id: game_id.to_string(),
            provider,
            original_url: String::new(),
            local_path: local_path.to_path_buf(),
            fetched_at: now,
            resource_id: String::new(),
            manual: true,
            outcome: CoverOutcome::Found,
            last_attempt: now,
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverState {
    /// A valid file is present and belongs to the last automatic download.
    Valid,
    /// The file recorded for this game is missing.
    Missing,
    /// The last automatic lookup found nothing recently.
    RecentlyNotFound,
    /// No lookup has ever been recorded.
    NeverTried,
    /// The user picked this cover; it must never be replaced automatically.
    Manual,
}

pub fn sources_file(dirs: &crate::paths::AppDirs) -> PathBuf {
    dirs.data_dir.join("cover_sources.json")
}

pub fn record_manual(dirs: &crate::paths::AppDirs, game_id: &str, local_path: &Path) {
    record_manual_from(dirs, game_id, ProviderKind::SteamGridDb, local_path);
}

pub fn record_manual_from(
    dirs: &crate::paths::AppDirs,
    game_id: &str,
    provider: ProviderKind,
    local_path: &Path,
) {
    let mut sources = CoverSources::open(sources_file(dirs));
    sources.record_manual_from(game_id, provider, local_path);
    let _ = sources.save();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_sources() -> (tempfile::TempDir, CoverSources) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cover_sources.json");
        (dir, CoverSources::open(path))
    }

    #[test]
    fn manual_cover_requires_an_existing_file() {
        let (dir, mut sources) = temp_sources();
        let cover = dir.path().join("cover.jpg");
        std::fs::write(&cover, b"x").unwrap();
        sources.record_manual("game:1", &cover);
        assert!(sources.is_manual("game:1"));
        assert_eq!(sources.state("game:1", now_unix()), CoverState::Manual);

        std::fs::remove_file(&cover).unwrap();
        assert!(!sources.is_manual("game:1"));
        assert!(sources.should_query("game:1", false, now_unix()));
    }

    #[test]
    fn negative_cache_expires_and_force_bypasses_it() {
        let (_dir, mut sources) = temp_sources();
        sources.record_missing("game:1", CoverOutcome::NotFound);
        let now = now_unix();
        assert_eq!(sources.state("game:1", now), CoverState::RecentlyNotFound);
        assert!(!sources.should_query("game:1", false, now));
        assert!(sources.should_query("game:1", true, now));
        assert_eq!(
            sources.state("game:1", now + NEGATIVE_TTL_SECS + 1),
            CoverState::Missing
        );
        assert!(sources.should_query("game:1", false, now + NEGATIVE_TTL_SECS + 1));
    }

    #[test]
    fn errors_are_not_cached() {
        let (_dir, mut sources) = temp_sources();
        sources.record_missing("game:1", CoverOutcome::Error);
        assert_eq!(sources.state("game:1", now_unix()), CoverState::Missing);
        assert!(sources.should_query("game:1", false, now_unix()));
    }

    #[test]
    fn recording_and_removing_keeps_the_lookup_index_consistent() {
        let (dir, mut sources) = temp_sources();
        let cover = dir.path().join("cover.jpg");
        std::fs::write(&cover, b"x").unwrap();
        sources.record_manual("game:1", &cover);
        sources.record_manual("game:2", &cover);
        // Replacing an entry must not duplicate it.
        sources.record_manual("game:1", &cover);
        assert_eq!(sources.entries().len(), 2);

        sources.remove("game:1");
        assert!(sources.get("game:1").is_none());
        assert!(sources.get("game:2").is_some());
        assert_eq!(sources.entries().len(), 1);
    }

    #[test]
    fn concurrent_writers_do_not_lose_each_others_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cover_sources.json");
        let cover = dir.path().join("cover.jpg");
        std::fs::write(&cover, b"x").unwrap();
        // Both instances opened before either saves (update worker + a
        // manual pick landing on its own thread).
        let mut worker = CoverSources::open(&path);
        let mut picker = CoverSources::open(&path);
        picker.record_manual("game:1", &cover);
        picker.save().unwrap();
        worker.record_found(
            "game:2",
            ProviderKind::Steam,
            "https://example.invalid/x.jpg",
            &cover,
            "2",
        );
        worker.save().unwrap();
        let check = CoverSources::open(&path);
        assert!(check.is_manual("game:1"));
        assert!(check.get("game:2").is_some());

        // Removals merge the same way.
        worker.remove("game:2");
        worker.save().unwrap();
        let check = CoverSources::open(&path);
        assert!(check.is_manual("game:1"));
        assert!(check.get("game:2").is_none());
    }

    #[test]
    fn reload_picks_up_a_manual_pick_made_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cover_sources.json");
        let cover = dir.path().join("cover.jpg");
        std::fs::write(&cover, b"x").unwrap();
        let mut reader = CoverSources::open(&path);
        reader.record_missing("game:1", CoverOutcome::NotFound);
        reader.save().unwrap();

        let mut writer = CoverSources::open(&path);
        writer.record_manual("game:1", &cover);
        writer.save().unwrap();

        reader.reload_if_changed();
        assert!(reader.is_manual("game:1"));
    }
}
