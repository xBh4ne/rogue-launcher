// SPDX-License-Identifier: GPL-3.0-or-later

//! Hero, logo and icon artwork for the Big Picture home screen.
//!
//! The grid covers remain the source of truth for the library. This module adds
//! the extra artwork used by the console-style presentation: a wide hero, a
//! transparent title logo and a square icon. Steam is queried first because it
//! needs no key; SteamGridDB fills the gaps when it is configured. Assets are
//! downloaded once, cached on disk and described by a small JSON index, so
//! selecting a game again never touches the network.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::cover_search::{MATCH_THRESHOLD, match_score, search_variants};
use crate::covers::normalized_image;
use crate::fsutil::write_atomic;
use crate::model::{Game, Source};
use crate::sgdb::{Asset, AssetKind, AssetSource, SgdbClient, SgdbError};
use crate::util::{now_unix, slugify};

/// Failed/partial lookups are retried after this delay, not on every selection.
const RETRY_AFTER_SECS: i64 = 3 * 24 * 60 * 60;
/// Partial results caused by a transient error retry sooner than a complete
/// lookup, so an icon or logo that failed to download is filled in promptly.
const PARTIAL_RETRY_SECS: i64 = 5 * 60;
/// Current artwork index format. Version 2 marks partial legacy entries for a
/// prompt retry (older versions silently locked them for three days).
const ARTWORK_VERSION: u32 = 2;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtworkPaths {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hero: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<PathBuf>,
}

impl ArtworkPaths {
    pub fn is_empty(&self) -> bool {
        self.hero.is_none() && self.logo.is_none() && self.icon.is_none()
    }

    /// Keeps only files that still exist, so a deleted cache degrades to the
    /// normal cover fallback instead of showing broken images.
    pub fn existing(&self) -> Self {
        Self {
            hero: self.hero.clone().filter(|path| path.is_file()),
            logo: self.logo.clone().filter(|path| path.is_file()),
            icon: self.icon.clone().filter(|path| path.is_file()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtworkEntry {
    #[serde(default)]
    pub sgdb_id: Option<u64>,
    pub checked_at: i64,
    #[serde(flatten)]
    pub paths: ArtworkPaths,
    #[serde(default)]
    pub failed: bool,
    /// True when a transient request/download error left the entry partial;
    /// such entries are retried after [`PARTIAL_RETRY_SECS`] instead of the
    /// normal three-day delay. A manual removal clears it so the manager's
    /// intentional empty slot is not refetched immediately.
    #[serde(default)]
    pub incomplete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ArtworkFile {
    version: u32,
    #[serde(default)]
    games: BTreeMap<String, ArtworkEntry>,
}

impl Default for ArtworkFile {
    fn default() -> Self {
        Self {
            version: ARTWORK_VERSION,
            games: BTreeMap::new(),
        }
    }
}

/// Persistent index of the downloaded artwork.
pub struct ArtworkCache {
    path: PathBuf,
    file: ArtworkFile,
    /// Entries changed since the last save. `save` merges only these into the
    /// current file and then adopts it, so the manager and the background
    /// artwork worker cannot overwrite each other's games with a stale
    /// in-memory copy.
    dirty: BTreeSet<String>,
    stamp: Option<(u64, u64)>,
    /// When true, per-game saves are skipped; `flush` persists once.
    deferred: bool,
}

impl ArtworkCache {
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let stamp = crate::util::file_stamp(&path);
        let file = Self::read_file(&path);
        Self {
            path,
            file,
            dirty: BTreeSet::new(),
            stamp,
            deferred: false,
        }
    }

    fn read_file(path: &Path) -> ArtworkFile {
        let mut file = fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<ArtworkFile>(&text).ok())
            .unwrap_or_default();
        if file.version < ARTWORK_VERSION {
            // Older entries cached partial SteamGridDB results for three days,
            // including icons skipped by the old PNG-only MIME filter. Give
            // them one immediate retry without discarding existing files.
            for entry in file.games.values_mut() {
                if entry.paths.hero.is_none()
                    || entry.paths.logo.is_none()
                    || entry.paths.icon.is_none()
                {
                    entry.incomplete = true;
                    entry.checked_at = 0;
                }
            }
            file.version = ARTWORK_VERSION;
        }
        file
    }

    /// Defers the per-game write until `flush` (batch workers save once per
    /// request instead of rewriting the whole index for every game).
    pub fn set_deferred(&mut self, deferred: bool) {
        self.deferred = deferred;
    }

    pub fn flush(&mut self) -> std::io::Result<()> {
        self.deferred = false;
        self.save()
    }

    /// Adopts entries written by another instance (the cover manager) since
    /// this cache was opened, keeping our own unsaved changes on top.
    pub fn reload_if_changed(&mut self) {
        if crate::util::file_stamp(&self.path) == self.stamp {
            return;
        }
        let mut file = Self::read_file(&self.path);
        for id in &self.dirty {
            if let Some(entry) = self.file.games.get(id) {
                file.games.insert(id.clone(), entry.clone());
            }
        }
        self.file = file;
        self.stamp = crate::util::file_stamp(&self.path);
    }

    pub fn save(&mut self) -> std::io::Result<()> {
        if self.dirty.is_empty() {
            return Ok(());
        }
        let mut file = Self::read_file(&self.path);
        for id in &self.dirty {
            if let Some(entry) = self.file.games.get(id) {
                file.games.insert(id.clone(), entry.clone());
            }
        }
        let bytes = serde_json::to_vec_pretty(&file)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        write_atomic(&self.path, &bytes, false)?;
        self.file = file;
        self.stamp = crate::util::file_stamp(&self.path);
        self.dirty.clear();
        Ok(())
    }

    pub fn get(&self, game_id: &str) -> Option<&ArtworkEntry> {
        self.file.games.get(game_id)
    }

    pub fn set(&mut self, game_id: &str, entry: ArtworkEntry) {
        self.file.games.insert(game_id.to_string(), entry);
        self.dirty.insert(game_id.to_string());
    }

    /// All usable asset paths, for the Big Picture startup index.
    pub fn existing(&self) -> BTreeMap<String, ArtworkPaths> {
        self.file
            .games
            .iter()
            .filter_map(|(id, entry)| {
                let paths = entry.paths.existing();
                (!paths.is_empty()).then_some((id.clone(), paths))
            })
            .collect()
    }

    fn fresh(&self, game_id: &str, now: i64) -> Option<ArtworkPaths> {
        let entry = self.get(game_id)?;
        let ttl = if entry.incomplete {
            PARTIAL_RETRY_SECS
        } else {
            RETRY_AFTER_SECS
        };
        (now - entry.checked_at < ttl).then(|| entry.paths.existing())
    }
}

#[derive(Debug, Default)]
struct AssetLists {
    heroes: Vec<Asset>,
    logos: Vec<Asset>,
    icons: Vec<Asset>,
    errors: u8,
}

impl AssetLists {
    fn is_empty(&self) -> bool {
        self.heroes.is_empty() && self.logos.is_empty() && self.icons.is_empty()
    }
}

/// Resolves and downloads the artwork for one game.
///
/// Returns the paths that are currently usable. Existing files are never
/// removed when a network request fails.
pub fn fetch_artwork(
    game: &Game,
    api_key: &str,
    artwork_root: &Path,
    cache: &mut ArtworkCache,
    force: bool,
) -> ArtworkPaths {
    cache.reload_if_changed();
    let now = now_unix();
    let old = cache
        .get(&game.id)
        .map(|entry| entry.paths.existing())
        .unwrap_or_default();
    if !force && let Some(paths) = cache.fresh(&game.id, now) {
        // Also caches a recent negative result: do not hammer the API every
        // time a game without artwork is selected.
        return paths;
    }
    let dir = artwork_root.join(slugify(&game.id));
    let mut paths = old.clone();
    let mut incomplete = false;

    // Big Picture never shows animated covers, so Steam is the default artwork
    // source: it needs no key and gives every Steam game a hero and a logo.
    // SteamGridDB, when configured, only fills what Steam could not provide.
    match crate::providers::steam_assets(game) {
        Ok(assets) => {
            // Only fill empty slots: an existing file may be a manual pick
            // from the asset manager, which must never be overwritten here.
            if paths.hero.is_none()
                && let Some(url) = assets.hero.as_deref()
            {
                paths.hero = download_url(url, &dir, "hero");
                if paths.hero.is_none() {
                    incomplete = true;
                }
            }
            if paths.logo.is_none()
                && let Some(url) = assets.logo.as_deref()
            {
                paths.logo = download_url(url, &dir, "logo");
                if paths.logo.is_none() {
                    incomplete = true;
                }
            }
        }
        Err(error) if error.is_missing() => {}
        Err(error) => {
            // A transient Steam failure is not "this game has no artwork".
            // Keep going with SteamGridDB (when configured); only preserve the
            // old entry if no other source can fill the missing slots.
            tracing::warn!("steam artwork for {}: {error}", game.name);
            incomplete = true;
        }
    }

    let key = api_key.trim();
    if key.is_empty() && incomplete {
        return old;
    }
    let mut sgdb_id = None;
    if !key.is_empty() && (paths.hero.is_none() || paths.logo.is_none() || paths.icon.is_none()) {
        let client = SgdbClient::new(key);
        let mut lists = if is_direct_source(game) {
            fetch_lists(
                key,
                AssetSource::Steam(game.app_id.clone().unwrap_or_default()),
            )
        } else {
            AssetLists::default()
        };
        // Platform lookup only makes sense for a numeric app id, and if it
        // failed or returned nothing, searching by title is the reliable
        // fallback.
        if lists.is_empty() {
            match resolve_game_id(&client, game) {
                Ok(Some(id)) => {
                    sgdb_id = Some(id);
                    lists = fetch_lists(key, AssetSource::Game(id));
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::debug!("artwork game lookup failed: {error}");
                    incomplete = true;
                }
            }
        }

        // Try the ranked candidates in order: a broken URL on the best-looking
        // asset must not leave the slot empty when the next one works. If a
        // list had candidates but every download failed, retry soon.
        if paths.hero.is_none() {
            let had_candidates = !lists.heroes.is_empty();
            for asset in ranked_by(&lists.heroes, hero_rank) {
                if let Some(path) = download_asset(&client, asset, &dir, "hero") {
                    paths.hero = Some(path);
                    break;
                }
            }
            if had_candidates && paths.hero.is_none() {
                incomplete = true;
            }
        }
        if paths.logo.is_none() {
            let had_candidates = !lists.logos.is_empty();
            for asset in ranked_by(&lists.logos, logo_rank) {
                if let Some(path) = download_asset(&client, asset, &dir, "logo") {
                    paths.logo = Some(path);
                    break;
                }
            }
            if had_candidates && paths.logo.is_none() {
                incomplete = true;
            }
        }
        if paths.icon.is_none() {
            let had_candidates = !lists.icons.is_empty();
            for asset in ranked_by(&lists.icons, icon_rank) {
                if let Some(path) = download_asset(&client, asset, &dir, "icon") {
                    paths.icon = Some(path);
                    break;
                }
            }
            if had_candidates && paths.icon.is_none() {
                incomplete = true;
            }
        }
        if lists.errors > 0
            && (paths.hero.is_none() || paths.logo.is_none() || paths.icon.is_none())
        {
            incomplete = true;
        }
    }

    let paths = paths.existing();
    let missing = paths.hero.is_none() || paths.logo.is_none() || paths.icon.is_none();
    if !missing {
        incomplete = false;
    }
    let failed = paths.is_empty();
    cache.set(
        &game.id,
        ArtworkEntry {
            sgdb_id,
            checked_at: now,
            paths: paths.clone(),
            failed,
            incomplete,
        },
    );
    if !cache.deferred
        && let Err(error) = cache.save()
    {
        tracing::warn!("could not save artwork cache: {error}");
    }
    paths
}

fn is_direct_source(game: &Game) -> bool {
    game.app_id
        .as_deref()
        .is_some_and(|id| !id.is_empty() && id.chars().all(|ch| ch.is_ascii_digit()))
        && (game.source == Source::Steam || game.online_fix || game.source == Source::Local)
}

fn resolve_game_id(client: &SgdbClient, game: &Game) -> Result<Option<u64>, SgdbError> {
    let mut any_success = false;
    let mut last_error = None;
    for variant in search_variants(game.search_title()).into_iter().take(5) {
        let matches = match client.search(&variant) {
            Ok(matches) => {
                any_success = true;
                matches
            }
            Err(error) => {
                tracing::debug!("artwork search failed: {error}");
                last_error = Some(error);
                continue;
            }
        };
        let best = matches
            .iter()
            .filter_map(|item| {
                let score = match_score(game.search_title(), &item.name);
                (score >= MATCH_THRESHOLD).then_some((score, item))
            })
            .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        if let Some((_, item)) = best {
            return Ok(Some(item.id));
        }
    }
    if any_success {
        Ok(None)
    } else if let Some(error) = last_error {
        Err(error)
    } else {
        Ok(None)
    }
}

fn fetch_lists(api_key: &str, source: AssetSource) -> AssetLists {
    // Sequential on purpose: the shared ureq agent is tuned for the existing
    // sequential provider pipeline, and three requests are cheap compared to
    // the cost of racing connections against the API.
    let client = SgdbClient::new(api_key);
    let mut errors = 0;
    let heroes = match client.assets(AssetKind::Hero, &source) {
        Ok(assets) => assets,
        Err(error) => {
            tracing::debug!("artwork hero lookup failed: {error}");
            errors += 1;
            Vec::new()
        }
    };
    let logos = match client.assets(AssetKind::Logo, &source) {
        Ok(assets) => assets,
        Err(error) => {
            tracing::debug!("artwork logo lookup failed: {error}");
            errors += 1;
            Vec::new()
        }
    };
    let icons = match client.assets(AssetKind::Icon, &source) {
        Ok(assets) => assets,
        Err(error) => {
            tracing::debug!("artwork icon lookup failed: {error}");
            errors += 1;
            Vec::new()
        }
    };
    AssetLists {
        heroes,
        logos,
        icons,
        errors,
    }
}

fn hero_rank(asset: &Asset) -> (u64, u64) {
    (!asset.style_contains("blurred") as u64, asset.area())
}

fn logo_rank(asset: &Asset) -> (u64, u64, u64) {
    let language = match asset.language() {
        "" | "en" | "eng" => 2u64,
        _ => 0,
    };
    let style = if asset.style_contains("white") {
        4u64
    } else if asset.style_contains("official") {
        3
    } else if asset.style_contains("custom") {
        2
    } else if asset.style_contains("black") {
        0
    } else {
        1
    };
    (language, style, asset.area())
}

fn icon_rank(asset: &Asset) -> (u64, u64) {
    (asset.style_contains("official") as u64, asset.area())
}

fn ranked_by<T: Ord, F: Fn(&Asset) -> T>(assets: &[Asset], rank: F) -> Vec<&Asset> {
    let mut ranked: Vec<&Asset> = assets.iter().collect();
    ranked.sort_by_key(|asset| Reverse(rank(asset)));
    ranked
}

#[cfg(test)]
fn choose_hero(assets: &[Asset]) -> Option<&Asset> {
    ranked_by(assets, hero_rank).into_iter().next()
}

#[cfg(test)]
fn choose_logo(assets: &[Asset]) -> Option<&Asset> {
    ranked_by(assets, logo_rank).into_iter().next()
}

fn download_asset(client: &SgdbClient, asset: &Asset, dir: &Path, stem: &str) -> Option<PathBuf> {
    let download = |url: &str| -> Option<Vec<u8>> {
        match client.download(url) {
            Ok(bytes) if !bytes.is_empty() => Some(bytes),
            Ok(_) => None,
            Err(error) => {
                tracing::warn!("artwork download failed for {stem}: {error}");
                None
            }
        }
    };
    if let Some(bytes) = download(&asset.url)
        && let Some(path) = store_image(dir, stem, &bytes)
    {
        return Some(path);
    }
    // The original URL may be an undecodable/missing image while SteamGridDB's
    // thumbnail is a plain PNG; try it before giving up on this candidate.
    if !asset.thumb.is_empty()
        && asset.thumb != asset.url
        && let Some(bytes) = download(&asset.thumb)
    {
        return store_image(dir, stem, &bytes);
    }
    None
}

/// Downloads one artwork URL from a keyless source (Steam).
fn download_url(url: &str, dir: &Path, stem: &str) -> Option<PathBuf> {
    let bytes = match crate::providers::fetch_image(url) {
        Ok(bytes) if !bytes.is_empty() => bytes,
        Ok(_) => return None,
        Err(error) => {
            tracing::warn!("artwork download failed for {stem}: {error}");
            return None;
        }
    };
    store_image(dir, stem, &bytes)
}

fn store_image(dir: &Path, stem: &str, bytes: &[u8]) -> Option<PathBuf> {
    let Some((bytes, extension)) = normalized_image(bytes) else {
        tracing::warn!("artwork {stem} is not a supported image");
        return None;
    };
    if fs::create_dir_all(dir).is_err() {
        return None;
    }
    let path = dir.join(format!("{stem}.{extension}"));
    if let Err(error) = write_atomic(&path, bytes.as_ref(), false) {
        tracing::warn!("could not store artwork {stem}: {error}");
        return None;
    }
    prune_variants(dir, stem, &path);
    Some(path)
}

fn prune_variants(dir: &Path, stem: &str, keep: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let prefix = format!("{stem}.");
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.starts_with(&prefix) && entry.path() != keep {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_roundtrips_and_filters_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let index = dir.path().join("index.json");
        let logo = dir.path().join("logo.png");
        fs::write(&logo, b"png").unwrap();
        let mut cache = ArtworkCache::open(&index);
        cache.set(
            "local:1",
            ArtworkEntry {
                sgdb_id: Some(42),
                checked_at: now_unix(),
                paths: ArtworkPaths {
                    hero: Some(dir.path().join("missing.jpg")),
                    logo: Some(logo.clone()),
                    icon: None,
                },
                failed: false,
                incomplete: false,
            },
        );
        cache.save().unwrap();
        let cache = ArtworkCache::open(&index);
        let existing = cache.existing();
        let paths = existing.get("local:1").expect("entry");
        assert_eq!(paths.logo.as_ref(), Some(&logo));
        assert!(paths.hero.is_none());
    }

    #[test]
    fn save_merges_entries_written_by_another_writer() {
        let dir = tempfile::tempdir().unwrap();
        let index = dir.path().join("index.json");
        let entry = || ArtworkEntry {
            sgdb_id: None,
            checked_at: now_unix(),
            paths: ArtworkPaths::default(),
            failed: false,
            incomplete: false,
        };
        let mut first = ArtworkCache::open(&index);
        let mut second = ArtworkCache::open(&index);
        first.set("local:1", entry());
        first.save().unwrap();
        second.set("local:2", entry());
        second.save().unwrap();
        let cache = ArtworkCache::open(&index);
        assert!(cache.get("local:1").is_some());
        assert!(cache.get("local:2").is_some());
    }

    #[test]
    fn legacy_partial_entries_are_marked_for_an_immediate_retry() {
        let dir = tempfile::tempdir().unwrap();
        let index = dir.path().join("index.json");
        let now = now_unix();
        let legacy = serde_json::json!({
            "version": 1,
            "games": {
                "local:partial": {
                    "checked_at": now,
                    "failed": false
                },
                "local:complete": {
                    "checked_at": now,
                    "failed": false,
                    "hero": "/tmp/h",
                    "logo": "/tmp/l",
                    "icon": "/tmp/i"
                }
            }
        });
        fs::write(&index, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let cache = ArtworkCache::open(&index);
        let partial = cache.get("local:partial").unwrap();
        assert!(partial.incomplete);
        assert_eq!(partial.checked_at, 0);
        assert!(cache.fresh("local:partial", now).is_none());
        let complete = cache.get("local:complete").unwrap();
        assert!(!complete.incomplete);
        assert_eq!(complete.checked_at, now);
    }

    #[test]
    fn incomplete_entries_retry_sooner_than_complete_ones() {
        let dir = tempfile::tempdir().unwrap();
        let index = dir.path().join("index.json");
        let now = now_unix();
        let hero = dir.path().join("hero.png");
        fs::write(&hero, b"png").unwrap();
        let mut cache = ArtworkCache::open(&index);
        cache.set(
            "local:partial",
            ArtworkEntry {
                sgdb_id: None,
                checked_at: now,
                paths: ArtworkPaths {
                    hero: Some(hero),
                    logo: None,
                    icon: None,
                },
                failed: false,
                incomplete: true,
            },
        );
        cache.save().unwrap();
        assert!(cache.fresh("local:partial", now).is_some());
        assert!(
            cache
                .fresh("local:partial", now + PARTIAL_RETRY_SECS + 1)
                .is_none()
        );
    }

    #[test]
    fn later_saves_do_not_reapply_stale_entries() {
        let dir = tempfile::tempdir().unwrap();
        let index = dir.path().join("index.json");
        let entry = |sgdb_id: u64| ArtworkEntry {
            sgdb_id: Some(sgdb_id),
            checked_at: now_unix(),
            paths: ArtworkPaths::default(),
            failed: false,
            incomplete: false,
        };
        // The long-lived worker and a fresh manager instance.
        let mut worker = ArtworkCache::open(&index);
        worker.set("local:1", entry(1));
        worker.save().unwrap();
        let mut manager = ArtworkCache::open(&index);
        manager.set("local:1", entry(2));
        manager.save().unwrap();
        // The worker saving another game must not revert local:1 to its
        // stale in-memory copy.
        worker.set("local:2", entry(3));
        worker.save().unwrap();
        let reopened = ArtworkCache::open(&index);
        assert_eq!(reopened.get("local:1").unwrap().sgdb_id, Some(2));
        assert_eq!(reopened.get("local:2").unwrap().sgdb_id, Some(3));
        // And the worker picks the manager's change up without a restart.
        worker.reload_if_changed();
        assert_eq!(worker.get("local:1").unwrap().sgdb_id, Some(2));
    }

    #[test]
    fn asset_selection_prefers_usable_artwork() {
        let hero = |width, height, style: &str| Asset {
            id: width as u64,
            url: "https://example.invalid/x".into(),
            thumb: String::new(),
            mime: "image/jpeg".into(),
            style: Some(crate::sgdb::StyleNames::One(style.into())),
            language: None,
            width,
            height,
        };
        let heroes = vec![hero(1920, 620, "blurred"), hero(3840, 1240, "alternate")];
        assert_eq!(choose_hero(&heroes).map(|asset| asset.width), Some(3840));
        assert_eq!(
            ranked_by(&heroes, hero_rank)
                .into_iter()
                .map(|asset| asset.width)
                .collect::<Vec<_>>(),
            vec![3840, 1920]
        );
        let logos = vec![
            Asset {
                id: 1,
                url: "a".into(),
                thumb: String::new(),
                mime: "image/png".into(),
                style: Some(crate::sgdb::StyleNames::One("black".into())),
                language: Some("en".into()),
                width: 1000,
                height: 300,
            },
            Asset {
                id: 2,
                url: "b".into(),
                thumb: String::new(),
                mime: "image/png".into(),
                style: Some(crate::sgdb::StyleNames::One("white".into())),
                language: Some("en".into()),
                width: 800,
                height: 250,
            },
        ];
        assert_eq!(choose_logo(&logos).map(|asset| asset.id), Some(2));
    }
}
