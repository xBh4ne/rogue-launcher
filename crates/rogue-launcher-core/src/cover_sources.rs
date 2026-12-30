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
use crate::sgdb::GridType;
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
    /// Outcome of the animated-cover lookup, tracked separately from the
    /// static/canonical record so a failed animated download can retry even
    /// when the static cover is valid, and a manual static pick does not block
    /// the automatic animated slot.
    #[serde(default)]
    pub animated_outcome: CoverOutcome,
    #[serde(default)]
    pub animated_local_path: Option<PathBuf>,
    #[serde(default)]
    pub animated_last_attempt: i64,
}

fn cover_kind(path: &Path) -> Option<GridType> {
    let name = path.file_name()?.to_str()?;
    if name.contains("-static.") {
        Some(GridType::Static)
    } else if name.contains("-animated.") {
        Some(GridType::Animated)
    } else {
        None
    }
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

    /// Adopts animated files that are already stored on disk by a version
    /// that did not track the animated slot separately. Without this, an
    /// existing automatic animation would look unfetched and be downloaded
    /// again. Only entries with no animated state yet are touched.
    pub fn adopt_existing_animated(&mut self, covers_dir: &Path) -> usize {
        let candidates: Vec<(String, String)> = self
            .entries
            .iter()
            .filter(|entry| {
                entry.animated_outcome == CoverOutcome::Unknown
                    && entry.animated_local_path.is_none()
                    && !(entry.manual
                        && entry.local_path.is_file()
                        && cover_kind(&entry.local_path) == Some(GridType::Animated))
            })
            .map(|entry| {
                (
                    entry.game_id.clone(),
                    format!("{}-animated.", crate::util::slugify(&entry.game_id)),
                )
            })
            .collect();
        if candidates.is_empty() {
            return 0;
        }
        let mut files: Vec<PathBuf> = fs::read_dir(covers_dir)
            .map(|read| {
                read.flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.is_file())
                    .collect()
            })
            .unwrap_or_default();
        files.sort();
        let mut adopted = 0usize;
        for (game_id, prefix) in candidates {
            let local_animated = self.get(&game_id).and_then(|entry| {
                (entry.local_path.is_file()
                    && cover_kind(&entry.local_path) == Some(GridType::Animated))
                .then(|| entry.local_path.clone())
            });
            let found = local_animated.or_else(|| {
                files
                    .iter()
                    .find(|path| {
                        path.file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| name.starts_with(&prefix))
                    })
                    .cloned()
            });
            let Some(path) = found else {
                continue;
            };
            let Some(&position) = self.index.get(&game_id) else {
                continue;
            };
            let entry = &mut self.entries[position];
            entry.animated_outcome = CoverOutcome::Found;
            entry.animated_local_path = Some(path);
            entry.animated_last_attempt = entry.last_attempt.max(now_unix());
            self.dirty.insert(game_id);
            adopted += 1;
        }
        adopted
    }

    /// Forgets every automatic lookup (including negative-cache entries) while
    /// keeping manual picks, so existing games are queried again from scratch.
    /// Manual static picks keep their entry and file but lose any automatic
    /// animated lookup so that slot can be refreshed too.
    pub fn remove_automatic(&mut self) -> usize {
        let ids: Vec<String> = self
            .entries
            .iter()
            .filter(|entry| !entry.manual)
            .map(|entry| entry.game_id.clone())
            .collect();
        let removed = ids.len();
        for id in &ids {
            self.remove(id);
        }
        let manual: Vec<String> = self
            .entries
            .iter()
            .filter(|entry| entry.manual)
            .map(|entry| entry.game_id.clone())
            .collect();
        for id in manual {
            if let Some(&position) = self.index.get(&id) {
                let entry = &mut self.entries[position];
                if entry.animated_outcome != CoverOutcome::Unknown
                    || entry.animated_local_path.is_some()
                    || entry.animated_last_attempt != 0
                {
                    entry.animated_outcome = CoverOutcome::Unknown;
                    entry.animated_local_path = None;
                    entry.animated_last_attempt = 0;
                    self.dirty.insert(id);
                }
            }
        }
        removed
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

    /// Clears manual protection on records whose chosen file is gone. Such
    /// stale records must not spring back to life when an automatic download
    /// writes the same deterministic file name: a cover worker would then
    /// mistake its own download for a manual pick landing mid-run and skip
    /// publishing the result.
    pub fn clear_stale_manual(&mut self) -> usize {
        let ids: Vec<String> = self
            .entries
            .iter()
            .filter(|entry| entry.manual && !entry.local_path.is_file())
            .map(|entry| entry.game_id.clone())
            .collect();
        for id in &ids {
            if let Some(&position) = self.index.get(id) {
                self.entries[position].manual = false;
                self.dirty.insert(id.clone());
            }
        }
        ids.len()
    }

    /// [`Self::clear_stale_manual`] for one game, used by cover workers right
    /// before checking whether a manual selection exists.
    pub fn clear_stale_manual_for(&mut self, game_id: &str) -> bool {
        let Some(&position) = self.index.get(game_id) else {
            return false;
        };
        let entry = &mut self.entries[position];
        if entry.manual && !entry.local_path.is_file() {
            entry.manual = false;
            self.dirty.insert(game_id.to_string());
            true
        } else {
            false
        }
    }

    /// Which cover kind the valid manual pick protects. `None` when there is
    /// no live manual selection. Unknown filename schemes are treated as
    /// manual static so an automatic animated slot is still allowed.
    pub fn manual_kind(&self, game_id: &str) -> Option<GridType> {
        let entry = self.get(game_id)?;
        if !(entry.manual && entry.local_path.is_file()) {
            return None;
        }
        Some(cover_kind(&entry.local_path).unwrap_or(GridType::Static))
    }

    /// State of the animated-cover slot, independent from the static/manual
    /// canonical cover. A manual animated pick protects that slot; a manual
    /// static pick does not.
    pub fn animated_state(&self, game_id: &str, now: i64) -> CoverState {
        let Some(entry) = self.get(game_id) else {
            return CoverState::NeverTried;
        };
        if entry.manual
            && entry.local_path.is_file()
            && cover_kind(&entry.local_path) == Some(GridType::Animated)
        {
            return CoverState::Manual;
        }
        match entry.animated_outcome {
            CoverOutcome::Found
                if entry
                    .animated_local_path
                    .as_ref()
                    .is_some_and(|path| path.is_file()) =>
            {
                CoverState::Valid
            }
            CoverOutcome::Found => CoverState::Missing,
            CoverOutcome::NotFound => {
                if now.saturating_sub(entry.animated_last_attempt) < NEGATIVE_TTL_SECS {
                    CoverState::RecentlyNotFound
                } else {
                    CoverState::Missing
                }
            }
            CoverOutcome::Error => CoverState::Missing,
            CoverOutcome::Unknown => CoverState::NeverTried,
        }
    }

    /// Whether an automatic pass should query the animated-cover slot.
    pub fn animated_should_query(&self, game_id: &str, force: bool, now: i64) -> bool {
        let state = self.animated_state(game_id, now);
        if force {
            return state != CoverState::Manual;
        }
        matches!(state, CoverState::NeverTried | CoverState::Missing)
    }

    /// True when either cover kind still needs a query for this game.
    pub fn should_query_any(&self, game_id: &str, force: bool, now: i64) -> bool {
        self.should_query(game_id, force, now) || self.animated_should_query(game_id, force, now)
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
        let existing = self.get(game_id).cloned();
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
            animated_outcome: existing
                .as_ref()
                .map(|entry| entry.animated_outcome)
                .unwrap_or_default(),
            animated_local_path: existing
                .as_ref()
                .and_then(|entry| entry.animated_local_path.clone()),
            animated_last_attempt: existing
                .as_ref()
                .map(|entry| entry.animated_last_attempt)
                .unwrap_or(0),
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
            animated_outcome: existing
                .as_ref()
                .map(|entry| entry.animated_outcome)
                .unwrap_or_default(),
            animated_local_path: existing
                .as_ref()
                .and_then(|entry| entry.animated_local_path.clone()),
            animated_last_attempt: existing
                .as_ref()
                .map(|entry| entry.animated_last_attempt)
                .unwrap_or(0),
        });
    }

    /// Records an automatic animated cover without touching a live manual
    /// static pick or the static canonical source metadata.
    pub fn record_animated_found(
        &mut self,
        game_id: &str,
        provider: ProviderKind,
        original_url: &str,
        local_path: &Path,
        resource_id: &str,
    ) {
        let now = now_unix();
        if let Some(mut entry) = self.get(game_id).cloned() {
            if entry.manual
                && entry.local_path.is_file()
                && cover_kind(&entry.local_path) == Some(GridType::Animated)
            {
                return;
            }
            entry.animated_outcome = CoverOutcome::Found;
            entry.animated_local_path = Some(local_path.to_path_buf());
            entry.animated_last_attempt = now;
            self.record(entry);
            return;
        }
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
            animated_outcome: CoverOutcome::Found,
            animated_local_path: Some(local_path.to_path_buf()),
            animated_last_attempt: now,
        });
    }

    /// Records the outcome of an animated-cover lookup, preserving any
    /// canonical/manual static record.
    pub fn record_animated_missing(&mut self, game_id: &str, outcome: CoverOutcome) {
        let now = now_unix();
        if let Some(mut entry) = self.get(game_id).cloned() {
            if entry.manual
                && entry.local_path.is_file()
                && cover_kind(&entry.local_path) == Some(GridType::Animated)
            {
                return;
            }
            entry.animated_outcome = outcome;
            entry.animated_local_path = None;
            entry.animated_last_attempt = now;
            self.record(entry);
            return;
        }
        self.record(CoverSource {
            game_id: game_id.to_string(),
            provider: ProviderKind::default(),
            original_url: String::new(),
            local_path: PathBuf::new(),
            fetched_at: 0,
            resource_id: String::new(),
            manual: false,
            outcome: CoverOutcome::Unknown,
            last_attempt: 0,
            animated_outcome: outcome,
            animated_local_path: None,
            animated_last_attempt: now,
        });
    }

    pub fn record_manual(&mut self, game_id: &str, local_path: &Path) {
        self.record_manual_from(game_id, ProviderKind::SteamGridDb, local_path);
    }

    pub fn record_manual_from(&mut self, game_id: &str, provider: ProviderKind, local_path: &Path) {
        let now = now_unix();
        let existing = self.get(game_id).cloned();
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
            animated_outcome: existing
                .as_ref()
                .map(|entry| entry.animated_outcome)
                .unwrap_or_default(),
            animated_local_path: existing
                .as_ref()
                .and_then(|entry| entry.animated_local_path.clone()),
            animated_last_attempt: existing
                .as_ref()
                .map(|entry| entry.animated_last_attempt)
                .unwrap_or(0),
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
    fn manual_static_pick_keeps_its_file_and_allows_automatic_animation() {
        let (dir, mut sources) = temp_sources();
        let static_cover = dir.path().join("game-1-static.png");
        let animated_cover = dir.path().join("game-1-animated.webp");
        std::fs::write(&static_cover, b"manual").unwrap();
        std::fs::write(&animated_cover, b"animated").unwrap();
        sources.record_manual("game:1", &static_cover);
        let now = now_unix();
        assert_eq!(sources.manual_kind("game:1"), Some(GridType::Static));
        assert!(sources.animated_should_query("game:1", false, now));
        assert!(sources.should_query_any("game:1", true, now));

        sources.record_animated_found(
            "game:1",
            ProviderKind::SteamGridDb,
            "https://example.invalid/animated.webp",
            &animated_cover,
            "42",
        );
        assert!(sources.is_manual("game:1"));
        let entry = sources.get("game:1").unwrap();
        assert_eq!(entry.local_path, static_cover);
        assert_eq!(
            entry.animated_local_path.as_deref(),
            Some(animated_cover.as_path())
        );
        assert_eq!(sources.animated_state("game:1", now), CoverState::Valid);
        assert!(!sources.animated_should_query("game:1", false, now));

        // Resetting automatic covers clears only the animated fields of the
        // manual static entry.
        sources.remove_automatic();
        let entry = sources.get("game:1").unwrap();
        assert!(entry.manual);
        assert_eq!(entry.local_path, static_cover);
        assert_eq!(entry.animated_outcome, CoverOutcome::Unknown);
        assert_eq!(entry.animated_local_path, None);
        assert!(sources.animated_should_query("game:1", false, now));
    }

    #[test]
    fn animated_errors_retry_and_not_found_uses_negative_cache() {
        let (dir, mut sources) = temp_sources();
        let static_cover = dir.path().join("game-1-static.jpg");
        std::fs::write(&static_cover, b"static").unwrap();
        let now = now_unix();
        sources.record_found(
            "game:1",
            ProviderKind::Steam,
            "https://example.invalid/static.jpg",
            &static_cover,
            "1",
        );
        assert!(sources.animated_should_query("game:1", false, now));

        sources.record_animated_missing("game:1", CoverOutcome::Error);
        assert!(sources.animated_should_query("game:1", false, now));

        sources.record_animated_missing("game:1", CoverOutcome::NotFound);
        assert_eq!(
            sources.animated_state("game:1", now),
            CoverState::RecentlyNotFound
        );
        assert!(!sources.animated_should_query("game:1", false, now));
        assert!(sources.should_query_any("game:1", true, now));
        assert!(sources.animated_should_query("game:1", false, now + NEGATIVE_TTL_SECS + 1));
    }

    #[test]
    fn manual_animated_pick_protects_the_animated_slot() {
        let (dir, mut sources) = temp_sources();
        let animated_cover = dir.path().join("game-1-animated.webp");
        std::fs::write(&animated_cover, b"animated").unwrap();
        sources.record_manual("game:1", &animated_cover);
        let now = now_unix();
        assert_eq!(sources.manual_kind("game:1"), Some(GridType::Animated));
        assert_eq!(sources.animated_state("game:1", now), CoverState::Manual);
        assert!(!sources.animated_should_query("game:1", false, now));
        assert!(!sources.animated_should_query("game:1", true, now));
    }

    #[test]
    fn stale_manual_records_are_cleared_before_automatic_downloads() {
        let (dir, mut sources) = temp_sources();
        let animated = dir.path().join("game-1-animated.webp");
        std::fs::write(&animated, b"old").unwrap();
        sources.record_manual("game:1", &animated);
        assert!(sources.is_manual("game:1"));

        // The manual file disappears (removed game or deleted file), leaving
        // a stale manual record behind.
        std::fs::remove_file(&animated).unwrap();
        assert!(!sources.is_manual("game:1"));
        assert!(sources.clear_stale_manual_for("game:1"));
        assert!(!sources.get("game:1").unwrap().manual);
        assert_eq!(sources.manual_kind("game:1"), None);

        // An automatic download now writes that same path. The stale record
        // must stay non-manual instead of pretending a pick happened mid-run.
        std::fs::write(&animated, b"new").unwrap();
        assert!(!sources.is_manual("game:1"));
        assert_eq!(sources.manual_kind("game:1"), None);

        // A second stale record is cleared by the global pass, while a live
        // manual pick stays protected.
        let stale = dir.path().join("game-2-animated.webp");
        sources.record_manual("game:2", &stale);
        let manual = dir.path().join("game-3-static.png");
        std::fs::write(&manual, b"manual").unwrap();
        sources.record_manual("game:3", &manual);
        assert_eq!(sources.clear_stale_manual(), 1);
        assert!(!sources.get("game:2").unwrap().manual);
        assert!(sources.is_manual("game:3"));
    }

    #[test]
    fn existing_animated_files_are_adopted_without_redownloading() {
        let root = tempfile::tempdir().unwrap();
        let covers = root.path().join("covers");
        std::fs::create_dir_all(&covers).unwrap();
        let static_cover = covers.join("steam-1-static.jpg");
        let animated_cover = covers.join("steam-1-animated.webp");
        let manual_static = covers.join("steam-2-static.png");
        let manual_static_animated = covers.join("steam-2-animated.webp");
        let animated_only = covers.join("steam-3-animated.webp");
        let manual_animated = covers.join("steam-4-animated.webp");
        for path in [
            &static_cover,
            &animated_cover,
            &manual_static,
            &manual_static_animated,
            &animated_only,
            &manual_animated,
        ] {
            std::fs::write(path, b"image").unwrap();
        }
        let mut sources = CoverSources::open(root.path().join("cover_sources.json"));
        // Old-style entry: static canonical record, no animated fields yet.
        sources.record_found(
            "steam:1",
            ProviderKind::Steam,
            "https://example.invalid/static.jpg",
            &static_cover,
            "1",
        );
        // Old-style manual static pick with an automatic animated file beside it.
        sources.record_manual("steam:2", &manual_static);
        // Old-style automatic entry that only stored the animated file.
        sources.record_found(
            "steam:3",
            ProviderKind::SteamGridDb,
            "https://example.invalid/animated.webp",
            &animated_only,
            "3",
        );
        sources.record_manual("steam:4", &manual_animated);

        assert_eq!(sources.adopt_existing_animated(&covers), 3);
        let now = now_unix();
        assert_eq!(sources.animated_state("steam:1", now), CoverState::Valid);
        assert_eq!(sources.animated_state("steam:2", now), CoverState::Valid);
        assert_eq!(
            sources
                .get("steam:2")
                .unwrap()
                .animated_local_path
                .as_deref(),
            Some(manual_static_animated.as_path())
        );
        assert_eq!(sources.animated_state("steam:3", now), CoverState::Valid);
        assert_eq!(sources.animated_state("steam:4", now), CoverState::Manual);
        assert!(!sources.animated_should_query("steam:1", false, now));
        assert!(!sources.animated_should_query("steam:2", false, now));
        assert!(sources.is_manual("steam:2"));

        // Already-adopted entries are left alone on later openings.
        assert_eq!(sources.adopt_existing_animated(&covers), 0);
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
