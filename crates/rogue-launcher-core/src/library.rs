// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fsutil::write_atomic;
use crate::model::{Game, MergeStats, Source, meta};

const FORMAT_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LibraryFile {
    version: u32,
    #[serde(default)]
    ignored: BTreeSet<String>,
    #[serde(default)]
    last_scan: Option<i64>,
    #[serde(default)]
    games: Vec<Game>,
    /// A one-time reset of automatic covers is still being refreshed; kept
    /// until the background pass finishes so an interrupted run resumes.
    #[serde(default)]
    cover_reset_pending: bool,
}

impl Default for LibraryFile {
    fn default() -> Self {
        Self {
            version: FORMAT_VERSION,
            ignored: BTreeSet::new(),
            last_scan: None,
            games: Vec::new(),
            cover_reset_pending: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LoadedLibrary {
    pub library: Library,
    pub warning: Option<String>,
    /// The file came from a version before the one-time existing-game cover
    /// reset; the caller should reset covers and save the migrated library.
    pub covers_reset: bool,
}

#[derive(Debug, Clone)]
pub struct Library {
    path: PathBuf,
    file: LibraryFile,
}

impl Library {
    pub fn open(path: impl Into<PathBuf>) -> LoadedLibrary {
        let path = path.into();
        match fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<LibraryFile>(&text) {
                Ok(mut file) => {
                    let covers_reset = file.version < FORMAT_VERSION;
                    file.version = FORMAT_VERSION;
                    LoadedLibrary {
                        library: Self { path, file },
                        warning: None,
                        covers_reset,
                    }
                }
                Err(error) => {
                    let backup = path
                        .with_file_name(format!("library.json.broken-{}", crate::util::now_unix()));
                    let backup_note = fs::copy(&path, &backup)
                        .ok()
                        .map(|_| format!(" (backup: {})", backup.display()))
                        .unwrap_or_default();
                    LoadedLibrary {
                        library: Self {
                            path,
                            file: LibraryFile::default(),
                        },
                        warning: Some(format!("library.json is invalid: {error}{backup_note}")),
                        covers_reset: false,
                    }
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => LoadedLibrary {
                library: Self {
                    path,
                    file: LibraryFile::default(),
                },
                warning: None,
                covers_reset: false,
            },
            Err(error) => LoadedLibrary {
                library: Self {
                    path,
                    file: LibraryFile::default(),
                },
                warning: Some(format!("could not read library.json: {error}")),
                covers_reset: false,
            },
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(&self.file)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        write_atomic(&self.path, &bytes, false)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn games(&self) -> &[Game] {
        &self.file.games
    }

    pub fn games_mut(&mut self) -> &mut Vec<Game> {
        &mut self.file.games
    }

    pub fn game(&self, id: &str) -> Option<&Game> {
        self.file.games.iter().find(|game| game.id == id)
    }

    pub fn game_mut(&mut self, id: &str) -> Option<&mut Game> {
        self.file.games.iter_mut().find(|game| game.id == id)
    }

    pub fn add(&mut self, game: Game) {
        if let Some(existing) = self.game_mut(&game.id) {
            merge_imported(existing, game);
        } else {
            self.file.games.push(game);
        }
    }

    /// Recomputes the launch mode from the source, platform and online fix.
    /// Older libraries may have a manual Steam/Epic/Proton choice stored.
    pub fn normalize_launch_modes(&mut self) -> usize {
        let mut changed = 0;
        for game in &mut self.file.games {
            let mode = game.effective_launch_mode();
            if game.launch_mode != mode {
                game.launch_mode = mode;
                changed += 1;
            }
            if game.meta.remove("launch_mode_user_set").is_some() {
                changed += 1;
            }
        }
        changed
    }

    pub fn upsert_imported(&mut self, incoming: Vec<Game>) -> MergeStats {
        use std::collections::HashMap;

        let mut stats = MergeStats::default();
        // One pass instead of a linear search per imported game: large Steam
        // libraries (thousands of entries) otherwise make every rescan
        // quadratic.
        let mut by_id: HashMap<String, usize> = self
            .file
            .games
            .iter()
            .enumerate()
            .map(|(index, game)| (game.id.clone(), index))
            .collect();
        let mut by_root: HashMap<PathBuf, usize> = self
            .file
            .games
            .iter()
            .enumerate()
            .filter(|(_, game)| game.source == Source::Local)
            .filter_map(|(index, game)| game.meta_path(meta::ROOT).map(|root| (root, index)))
            .collect();

        for new_game in incoming {
            if self.file.ignored.contains(&new_game.id) {
                stats.skipped += 1;
                continue;
            }
            if let Some(&index) = by_id.get(&new_game.id) {
                merge_imported(&mut self.file.games[index], new_game);
                stats.updated += 1;
                continue;
            }
            // Defensive dedupe for local games whose id scheme changed between versions.
            if new_game.source == Source::Local
                && let Some(root) = new_game.meta_path(meta::ROOT)
                && let Some(&index) = by_root.get(&root)
            {
                let existing_id = self.file.games[index].id.clone();
                merge_imported(&mut self.file.games[index], new_game);
                by_id.entry(existing_id).or_insert(index);
                stats.updated += 1;
                continue;
            }
            let index = self.file.games.len();
            if let Some(root) = new_game
                .meta_path(meta::ROOT)
                .filter(|_| new_game.source == Source::Local)
            {
                by_root.insert(root, index);
            }
            by_id.insert(new_game.id.clone(), index);
            self.file.games.push(new_game);
            stats.added += 1;
        }
        self.file.last_scan = Some(crate::util::now_unix());
        stats
    }

    /// Removes a game and remembers the id so a later scan does not resurrect it.
    pub fn remove(&mut self, id: &str) -> Option<Game> {
        let position = self.file.games.iter().position(|game| game.id == id)?;
        let game = self.file.games.remove(position);
        self.file.ignored.insert(id.to_string());
        Some(game)
    }

    /// Removes a game without adding it to the ignored set. Used when the
    /// caller has deleted the files themselves: a future scan may re-import it
    /// if the folder is recreated, rather than silently hiding it forever.
    pub fn remove_permanent(&mut self, id: &str) -> Option<Game> {
        let position = self.file.games.iter().position(|game| game.id == id)?;
        Some(self.file.games.remove(position))
    }

    pub fn unignore(&mut self, id: &str) -> bool {
        self.file.ignored.remove(id)
    }

    pub fn unignore_all(&mut self) {
        self.file.ignored.clear();
    }

    pub fn ignored(&self) -> &BTreeSet<String> {
        &self.file.ignored
    }

    pub fn set_hidden(&mut self, id: &str, hidden: bool) -> bool {
        match self.game_mut(id) {
            Some(game) => {
                game.hidden = hidden;
                true
            }
            None => false,
        }
    }

    pub fn mark_played(&mut self, id: &str) -> bool {
        let now = crate::util::now_unix();
        match self.game_mut(id) {
            Some(game) => {
                game.last_played = now;
                true
            }
            None => false,
        }
    }

    pub fn last_scan(&self) -> Option<i64> {
        self.file.last_scan
    }

    pub fn cover_reset_pending(&self) -> bool {
        self.file.cover_reset_pending
    }

    pub fn set_cover_reset_pending(&mut self, pending: bool) {
        self.file.cover_reset_pending = pending;
    }

    /// Drops Steam/Epic games whose install folder disappeared. Only sources
    /// that were scanned are considered. A missing parent folder usually means
    /// an unmounted drive, so those games are kept; an imported game without a
    /// recorded folder is always kept.
    pub fn prune_uninstalled(&mut self, scan_steam: bool, scan_epic: bool) -> usize {
        let before = self.file.games.len();
        self.file.games.retain(|game| {
            let scanned = match game.source {
                Source::Steam => scan_steam,
                Source::Epic => scan_epic,
                Source::Local => return true,
            };
            if !scanned {
                return true;
            }
            let Some(dir) = game
                .meta_path(meta::STEAM_INSTALL_DIR)
                .filter(|_| game.source == Source::Steam)
                .or_else(|| game.working_dir.clone())
            else {
                return true;
            };
            if dir.is_dir() {
                return true;
            }
            // Keep the entry when the parent is gone too: the drive or the
            // whole store folder is probably not mounted right now.
            !dir.parent().is_some_and(|parent| parent.is_dir())
        });
        before - self.file.games.len()
    }

    /// Drops local games whose folder disappeared. Imported games are never
    /// pruned.
    ///
    /// A missing game folder below a configured root is always pruned. Outside
    /// the configured roots it is pruned only when its parent still exists: a
    /// missing parent usually means an unmounted drive, and those games must
    /// survive until it is mounted again.
    pub fn prune_missing_local(&mut self, roots: &[PathBuf]) -> usize {
        let canonical_roots: Vec<PathBuf> = roots
            .iter()
            .map(|root| root.canonicalize().unwrap_or_else(|_| root.clone()))
            .collect();
        let before = self.file.games.len();
        self.file.games.retain(|game| {
            if game.source != Source::Local {
                return true;
            }
            let Some(root) = game.meta_path(meta::ROOT) else {
                return true;
            };
            if root.is_dir() {
                return true;
            }
            if canonical_roots
                .iter()
                .any(|parent| root.starts_with(parent))
            {
                return false;
            }
            !root.parent().is_some_and(|parent| parent.is_dir())
        });
        before - self.file.games.len()
    }

    /// Shows local games exactly while their folder sits under a configured
    /// root. Removing a root from Preferences hides its games without
    /// deleting the entry or any file on disk, so re-adding the root brings
    /// back the same entries with their edits, covers and artwork cache.
    /// Games whose folder is currently missing keep their visibility:
    /// `prune_missing_local` owns that case (deleted folders are pruned,
    /// unmounted drives are kept). Returns `(newly hidden, newly shown)`.
    pub fn sync_local_visibility(&mut self, roots: &[PathBuf]) -> (usize, usize) {
        // Stored game roots are canonical by construction (the importer
        // canonicalizes), so a lexical check against the canonicalized
        // configured roots decides almost every game without a per-game
        // `realpath` at startup. Only a visible game that matches nothing
        // lexically (a legacy non-canonical stored root) pays for one.
        let canonical_roots: Vec<PathBuf> = roots
            .iter()
            .map(|root| root.canonicalize().unwrap_or_else(|_| root.clone()))
            .collect();
        let mut newly_hidden = 0;
        let mut newly_shown = 0;
        for game in &mut self.file.games {
            if game.source != Source::Local {
                continue;
            }
            let Some(root) = game.meta_path(meta::ROOT) else {
                continue;
            };
            if !root.is_dir() {
                continue;
            }
            let mut under_root = roots
                .iter()
                .chain(canonical_roots.iter())
                .any(|prefix| root.starts_with(prefix));
            if !under_root
                && !game.hidden
                && let Ok(canonical) = root.canonicalize()
            {
                under_root = canonical_roots
                    .iter()
                    .any(|prefix| canonical.starts_with(prefix));
            }
            if under_root && game.hidden {
                game.hidden = false;
                newly_shown += 1;
            } else if !under_root && !game.hidden {
                game.hidden = true;
                newly_hidden += 1;
            }
        }
        (newly_hidden, newly_shown)
    }
}

fn merge_imported(existing: &mut Game, mut new_game: Game) {
    let custom_name = existing
        .meta
        .get(meta::CUSTOM_NAME)
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    if !custom_name {
        existing.name = new_game.name.clone();
    }

    // A native Linux build wins over an older Windows choice. This also
    // clears Windows-only settings that would otherwise stay in the editor.
    let native_upgrade = existing.source == Source::Local
        && existing.is_windows()
        && !new_game.is_windows()
        && new_game.executable.is_some();
    if native_upgrade {
        existing.executable = new_game.executable.take();
        existing.working_dir = new_game.working_dir.take();
        existing.meta.insert(
            meta::PLATFORM.into(),
            serde_json::Value::String("linux".to_string()),
        );
        existing.prefix = None;
        existing.proton = None;
        existing.winetricks_verbs = None;
        existing.online_fix = false;
        existing.overrides.clear();
        existing.meta.remove("online_fix_user_set");
    }

    // Keep a working executable chosen by the user; otherwise take the newly
    // discovered one. If the scan is ambiguous the new executable is `None`
    // and the candidates are stored so the UI can ask the user.
    let existing_exe_ok = existing
        .executable
        .as_ref()
        .is_some_and(|path| path.is_file());
    if !existing_exe_ok {
        existing.executable = new_game.executable.take();
        if new_game.working_dir.is_some() {
            existing.working_dir = new_game.working_dir.take();
        }
    }

    if existing.app_id.is_none() {
        existing.app_id = new_game.app_id.take();
    }
    if existing.winetricks_verbs.is_none() {
        existing.winetricks_verbs = new_game.winetricks_verbs.take();
    }
    if !existing.has_valid_cover() {
        existing.cover = new_game.cover.take();
    }
    if existing.cover_url.is_none() {
        existing.cover_url = new_game.cover_url.take();
    }
    if existing.working_dir.is_none() {
        existing.working_dir = new_game.working_dir.take();
    }

    let launch_mode_locked = existing
        .meta
        .get("launch_mode_user_set")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    if !launch_mode_locked {
        existing.launch_mode = new_game.launch_mode;
    }

    let fix_locked = existing
        .meta
        .get("online_fix_user_set")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    if !fix_locked {
        if new_game.online_fix {
            existing.online_fix = true;
        } else if new_game.executable.is_some() {
            // A fresh scan that found an executable but no fix means the fix
            // files were removed. Do not keep applying native-only D3D
            // overrides to a normal game.
            existing.online_fix = false;
        }
        if existing.app_id.is_none() {
            existing.app_id = new_game.app_id.clone();
        }
    }

    let has_executable = existing.executable.is_some();
    for (key, value) in new_game.meta {
        // A working executable means this is not an unresolved scan.
        if has_executable && matches!(key.as_str(), meta::NEEDS_EXE_CHOICE | meta::EXE_CANDIDATES) {
            continue;
        }
        if custom_name && key == meta::NAME_SOURCE {
            continue;
        }
        existing.meta.insert(key, value);
    }
    if custom_name {
        existing
            .meta
            .insert(meta::CUSTOM_NAME.to_string(), serde_json::Value::Bool(true));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::LaunchMode;
    use serde_json::Value;

    fn steam_game(id: &str, name: &str) -> Game {
        let mut game = Game::new(id, name, Source::Steam, LaunchMode::Steam);
        game.app_id = Some(id.trim_start_matches("steam:").to_string());
        game
    }

    #[test]
    fn old_library_requests_one_time_cover_reset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.json");
        let mut game = steam_game("steam:1", "Steam");
        game.cover = Some(dir.path().join("cover.jpg"));
        let file = LibraryFile {
            version: 1,
            ignored: BTreeSet::new(),
            last_scan: None,
            games: vec![game],
            cover_reset_pending: false,
        };
        fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();

        let loaded = Library::open(&path);
        assert!(loaded.covers_reset);
        loaded.library.save().unwrap();
        let reopened = Library::open(&path);
        assert!(!reopened.covers_reset);
    }

    #[test]
    fn merge_preserves_user_state() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = Library::open(dir.path().join("library.json")).library;
        let mut game = steam_game("steam:1", "Old name");
        game.cover = Some(dir.path().join("cover.jpg"));
        fs::write(dir.path().join("cover.jpg"), b"x").unwrap();
        library.upsert_imported(vec![game]);

        let mut updated = steam_game("steam:1", "New name");
        updated.cover_url = Some("https://example.invalid/x.jpg".into());
        let stats = library.upsert_imported(vec![updated]);
        assert_eq!(stats.updated, 1);
        assert_eq!(library.game("steam:1").unwrap().name, "New name");
        assert!(library.game("steam:1").unwrap().cover.is_some());
    }

    #[test]
    fn custom_name_survives_rescan() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = Library::open(dir.path().join("library.json")).library;
        library.upsert_imported(vec![steam_game("steam:1", "Original")]);
        let game = library.game_mut("steam:1").unwrap();
        game.name = "My name".into();
        game.meta
            .insert(meta::CUSTOM_NAME.into(), Value::Bool(true));
        library.upsert_imported(vec![steam_game("steam:1", "Original")]);
        assert_eq!(library.game("steam:1").unwrap().name, "My name");
    }

    #[test]
    fn valid_executable_survives_ambiguous_rescan() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("game.exe");
        fs::write(&exe, b"x").unwrap();
        let mut library = Library::open(dir.path().join("library.json")).library;
        let mut game = steam_game("local:1", "Game");
        game.source = Source::Local;
        game.executable = Some(exe.clone());
        library.upsert_imported(vec![game]);

        let mut scanned = steam_game("local:1", "Game");
        scanned.source = Source::Local;
        scanned.executable = None;
        scanned
            .meta
            .insert(meta::NEEDS_EXE_CHOICE.into(), Value::Bool(true));
        scanned
            .meta
            .insert(meta::EXE_CANDIDATES.into(), Value::Array(vec![]));
        library.upsert_imported(vec![scanned]);
        let stored = library.game("local:1").unwrap();
        assert_eq!(stored.executable.as_ref(), Some(&exe));
        assert!(!stored.meta.contains_key(meta::NEEDS_EXE_CHOICE));
    }

    #[test]
    fn missing_executable_gets_choice_marker_on_rescan() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = Library::open(dir.path().join("library.json")).library;
        let mut game = steam_game("local:1", "Game");
        game.source = Source::Local;
        library.upsert_imported(vec![game]);

        let mut scanned = steam_game("local:1", "Game");
        scanned.source = Source::Local;
        scanned.executable = None;
        scanned
            .meta
            .insert(meta::NEEDS_EXE_CHOICE.into(), Value::Bool(true));
        scanned
            .meta
            .insert(meta::EXE_CANDIDATES.into(), Value::Array(vec![]));
        library.upsert_imported(vec![scanned]);
        let stored = library.game("local:1").unwrap();
        assert!(stored.meta.contains_key(meta::NEEDS_EXE_CHOICE));
    }

    #[test]
    fn removed_games_stay_removed() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = Library::open(dir.path().join("library.json")).library;
        library.upsert_imported(vec![steam_game("steam:1", "Game")]);
        library.remove("steam:1");
        let stats = library.upsert_imported(vec![steam_game("steam:1", "Game")]);
        assert_eq!(stats.skipped, 1);
        assert_eq!(stats.added, 0);
        library.unignore("steam:1");
        library.upsert_imported(vec![steam_game("steam:1", "Game")]);
        assert!(library.game("steam:1").is_some());
    }

    #[test]
    fn permanent_removal_does_not_mark_the_id_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = Library::open(dir.path().join("library.json")).library;
        library.upsert_imported(vec![steam_game("local:1", "Game")]);
        assert!(library.remove_permanent("local:1").is_some());
        assert!(!library.ignored().contains("local:1"));
        let stats = library.upsert_imported(vec![steam_game("local:1", "Game")]);
        assert_eq!(stats.added, 1);
    }

    #[test]
    fn manual_launch_mode_choices_are_recomputed() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = Library::open(dir.path().join("library.json")).library;
        let mut game = Game::new("steam:1", "Steam", Source::Steam, LaunchMode::Umu);
        game.meta
            .insert("launch_mode_user_set".into(), Value::Bool(true));
        library.upsert_imported(vec![game]);
        assert_eq!(library.normalize_launch_modes(), 2);
        assert_eq!(library.games()[0].launch_mode, LaunchMode::Steam);
        assert!(!library.games()[0].meta.contains_key("launch_mode_user_set"));
    }

    #[test]
    fn local_games_are_pruned_when_folder_disappears() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("games");
        let game_dir = root.join("Some Game");
        fs::create_dir_all(&game_dir).unwrap();
        let mut library = Library::open(dir.path().join("library.json")).library;
        let mut game = Game::new("local:1", "Some Game", Source::Local, LaunchMode::Umu);
        game.meta.insert(
            meta::ROOT.into(),
            Value::String(game_dir.display().to_string()),
        );
        library.upsert_imported(vec![game]);
        assert_eq!(library.prune_missing_local(std::slice::from_ref(&root)), 0);
        fs::remove_dir_all(&game_dir).unwrap();
        assert_eq!(library.prune_missing_local(std::slice::from_ref(&root)), 1);
        assert!(library.games().is_empty());
    }

    #[test]
    fn local_games_are_pruned_without_configured_roots_when_the_parent_exists() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("games");
        let game_dir = root.join("Some Game");
        fs::create_dir_all(&game_dir).unwrap();
        let mut library = Library::open(dir.path().join("library.json")).library;
        let mut game = Game::new("local:1", "Some Game", Source::Local, LaunchMode::Umu);
        game.meta.insert(
            meta::ROOT.into(),
            Value::String(game_dir.display().to_string()),
        );
        library.upsert_imported(vec![game]);
        fs::remove_dir_all(&game_dir).unwrap();
        // Preferences may have lost the folder, but the library must still
        // forget a game whose parent folder is present and whose game folder
        // is gone.
        assert_eq!(library.prune_missing_local(&[]), 1);
        assert!(library.games().is_empty());
    }

    #[test]
    fn local_games_outside_configured_roots_are_hidden_not_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let root_a = dir.path().join("games-a");
        let root_b = dir.path().join("games-b");
        let game_a = root_a.join("Game A");
        let game_b = root_b.join("Game B");
        fs::create_dir_all(&game_a).unwrap();
        fs::create_dir_all(&game_b).unwrap();
        let mut library = Library::open(dir.path().join("library.json")).library;
        let make = |id: &str, folder: &Path| {
            let mut game = Game::new(id, id, Source::Local, LaunchMode::Umu);
            game.meta.insert(
                meta::ROOT.into(),
                Value::String(folder.display().to_string()),
            );
            game
        };
        library.upsert_imported(vec![make("local:a", &game_a), make("local:b", &game_b)]);
        // An edit that must survive the folder being removed and re-added.
        library.game_mut("local:b").unwrap().name = "My B".into();

        // Removing root B hides only its game; the entry and files stay.
        assert_eq!(
            library.sync_local_visibility(std::slice::from_ref(&root_a)),
            (1, 0)
        );
        assert_eq!(library.games().len(), 2);
        assert!(!library.game("local:a").unwrap().hidden);
        assert!(library.game("local:b").unwrap().hidden);
        assert!(game_b.is_dir());
        // Idempotent while the root stays removed.
        assert_eq!(
            library.sync_local_visibility(std::slice::from_ref(&root_a)),
            (0, 0)
        );

        // Re-adding the root shows the same entry again, edit intact.
        assert_eq!(
            library.sync_local_visibility(&[root_a.clone(), root_b.clone()]),
            (0, 1)
        );
        let restored = library.game("local:b").unwrap();
        assert!(!restored.hidden);
        assert_eq!(restored.name, "My B");

        // A folder that really disappears is still pruned, not just hidden.
        fs::remove_dir_all(&game_b).unwrap();
        assert_eq!(library.prune_missing_local(&[root_a, root_b]), 1);
        assert_eq!(library.games().len(), 1);
        assert!(library.game("local:a").is_some());
    }

    #[test]
    fn missing_local_folders_keep_their_visibility() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("games");
        let game_dir = root.join("Some Game");
        fs::create_dir_all(&game_dir).unwrap();
        let mut library = Library::open(dir.path().join("library.json")).library;
        let mut game = Game::new("local:1", "Some Game", Source::Local, LaunchMode::Umu);
        game.meta.insert(
            meta::ROOT.into(),
            Value::String(game_dir.display().to_string()),
        );
        library.upsert_imported(vec![game]);
        // The whole tree vanished (unmounted drive): syncing visibility with
        // no roots must not hide the entry; prune owns the missing case.
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(library.sync_local_visibility(&[]), (0, 0));
        assert_eq!(library.games().len(), 1);
        assert!(!library.games()[0].hidden);
    }

    #[test]
    fn uninstalled_store_games_are_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("Library");
        let steam_dir = base.join("steamapps/common/Steam Game");
        let epic_dir = base.join("Epic Game");
        fs::create_dir_all(&steam_dir).unwrap();
        fs::create_dir_all(&epic_dir).unwrap();
        let mut library = Library::open(dir.path().join("library.json")).library;
        let mut steam = Game::new("steam:1", "Steam Game", Source::Steam, LaunchMode::Steam);
        steam.working_dir = Some(steam_dir.clone());
        steam.meta.insert(
            meta::STEAM_INSTALL_DIR.into(),
            Value::String(steam_dir.display().to_string()),
        );
        let mut epic = Game::new("epic:1:1", "Epic Game", Source::Epic, LaunchMode::Epic);
        epic.working_dir = Some(epic_dir.clone());
        library.upsert_imported(vec![steam, epic]);
        // Both folders exist: nothing is removed.
        assert_eq!(library.prune_uninstalled(true, true), 0);
        fs::remove_dir_all(&steam_dir).unwrap();
        // Steam was scanned, Epic still exists: only the Steam entry goes.
        assert_eq!(library.prune_uninstalled(true, true), 1);
        assert_eq!(library.games().len(), 1);
        assert_eq!(library.games()[0].source, Source::Epic);
        fs::remove_dir_all(&epic_dir).unwrap();
        // Epic was scanned too: the last entry goes.
        assert_eq!(library.prune_uninstalled(true, true), 1);
        assert!(library.games().is_empty());
    }

    #[test]
    fn disabled_sources_or_missing_parents_keep_store_games() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("Library");
        let game_dir = base.join("Steam Game");
        fs::create_dir_all(&game_dir).unwrap();
        let mut library = Library::open(dir.path().join("library.json")).library;
        let mut steam = Game::new("steam:1", "Steam Game", Source::Steam, LaunchMode::Steam);
        steam.working_dir = Some(game_dir.clone());
        library.upsert_imported(vec![steam]);
        fs::remove_dir_all(&game_dir).unwrap();
        // Steam is not scanned: keep the old entry.
        assert_eq!(library.prune_uninstalled(false, true), 0);
        assert_eq!(library.games().len(), 1);
        // The parent is missing too: treat it as an unmounted drive and keep.
        fs::remove_dir_all(&base).unwrap();
        assert_eq!(library.prune_uninstalled(true, true), 0);
        assert_eq!(library.games().len(), 1);
    }

    #[test]
    fn local_games_survive_when_the_parent_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("games");
        let game_dir = root.join("Some Game");
        fs::create_dir_all(&game_dir).unwrap();
        let mut library = Library::open(dir.path().join("library.json")).library;
        let mut game = Game::new("local:1", "Some Game", Source::Local, LaunchMode::Umu);
        game.meta.insert(
            meta::ROOT.into(),
            Value::String(game_dir.display().to_string()),
        );
        library.upsert_imported(vec![game]);
        // The whole tree is gone: likely an unmounted drive, so keep the entry.
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(library.prune_missing_local(&[]), 0);
        assert_eq!(library.games().len(), 1);
    }

    #[test]
    fn large_rescans_still_match_each_id_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = Library::open(dir.path().join("library.json")).library;
        let batch: Vec<Game> = (0..250)
            .map(|index| steam_game(&format!("steam:{index}"), "Game"))
            .collect();
        assert_eq!(library.upsert_imported(batch.clone()).added, 250);

        let mut renamed = batch;
        for game in &mut renamed {
            game.name = "Renamed".into();
        }
        let stats = library.upsert_imported(renamed);
        assert_eq!(stats.updated, 250);
        assert_eq!(stats.added, 0);
        assert_eq!(library.games().len(), 250);
        assert!(library.games().iter().all(|game| game.name == "Renamed"));
    }

    #[test]
    fn local_games_with_an_old_id_are_merged_by_root() {
        let dir = tempfile::tempdir().unwrap();
        let game_dir = dir.path().join("games/Same Folder");
        fs::create_dir_all(&game_dir).unwrap();
        let mut library = Library::open(dir.path().join("library.json")).library;
        let mut first = Game::new("local:old", "Same Folder", Source::Local, LaunchMode::Umu);
        first.meta.insert(
            meta::ROOT.into(),
            Value::String(game_dir.display().to_string()),
        );
        library.upsert_imported(vec![first]);

        let mut rescanned = Game::new("local:new", "Same Folder", Source::Local, LaunchMode::Umu);
        rescanned.meta.insert(
            meta::ROOT.into(),
            Value::String(game_dir.display().to_string()),
        );
        let stats = library.upsert_imported(vec![rescanned]);
        assert_eq!(stats.updated, 1);
        assert_eq!(stats.added, 0);
        assert_eq!(library.games().len(), 1);
        assert_eq!(library.games()[0].id, "local:old");
    }
}
