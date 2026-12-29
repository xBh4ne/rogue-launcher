// SPDX-License-Identifier: GPL-3.0-or-later

//! Index of the files in the covers directory.
//!
//! Resolving a cover used to scan the directory for every tile and every
//! batch, which made startup quadratic (thousands of `read_dir` calls with a
//! few hundred games). The directory is scanned once per rebuild instead and
//! updated when a download writes a new file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rogue_launcher_core::model::Game;
use rogue_launcher_core::settings::CoverType;
use rogue_launcher_core::util;

/// Catalogue of the files in the covers directory, scanned once per rebuild
/// instead of once per tile.
#[derive(Default)]
pub(crate) struct CoverIndex {
    static_paths: HashMap<String, PathBuf>,
    animated_paths: HashMap<String, PathBuf>,
}

impl CoverIndex {
    pub(crate) fn scan(dir: &Path) -> Self {
        let mut index = Self::default();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return index;
        };
        for entry in entries.flatten() {
            index.insert(&entry.path());
        }
        index
    }

    /// Adds or replaces the entry for one cover file.
    pub(crate) fn insert(&mut self, path: &Path) {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            return;
        };
        let Some((stem, _extension)) = name.rsplit_once('.') else {
            return;
        };
        if let Some(slug) = stem.strip_suffix("-static") {
            self.static_paths
                .insert(slug.to_string(), path.to_path_buf());
        } else if let Some(slug) = stem.strip_suffix("-animated") {
            self.animated_paths
                .insert(slug.to_string(), path.to_path_buf());
        }
    }

    /// Forgets both stored covers of a game after a full refresh removed them.
    pub(crate) fn remove(&mut self, game_id: &str) {
        let slug = util::slugify(game_id);
        self.static_paths.remove(&slug);
        self.animated_paths.remove(&slug);
    }

    /// Forgets one stored cover kind without touching the other.
    pub(crate) fn remove_kind(&mut self, game_id: &str, kind: rogue_launcher_core::sgdb::GridType) {
        let slug = util::slugify(game_id);
        match kind {
            rogue_launcher_core::sgdb::GridType::Static => {
                self.static_paths.remove(&slug);
            }
            rogue_launcher_core::sgdb::GridType::Animated => {
                self.animated_paths.remove(&slug);
            }
        }
    }

    pub(crate) fn resolve(&self, game: &Game, animated: bool) -> Option<PathBuf> {
        let slug = util::slugify(&game.id);
        let (wanted, other) = if animated {
            (&self.animated_paths, &self.static_paths)
        } else {
            (&self.static_paths, &self.animated_paths)
        };
        wanted
            .get(&slug)
            .or_else(|| other.get(&slug))
            .filter(|path| path.is_file())
            .cloned()
    }
}

/// Finds a stored cover matching the requested display type, falling back to
/// the other type so a game always shows something.
pub(crate) fn cover_path_for(index: &CoverIndex, game: &Game, animated: bool) -> Option<PathBuf> {
    let wanted = if animated { "animated" } else { "static" };
    let has_kind = |path: &Path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.contains(&format!("-{wanted}.")))
    };
    // Prefer the path stored in the library: it is the cover the user last
    // downloaded or picked. Directory order must not decide between two files.
    if let Some(path) = &game.cover
        && path.is_file()
        && has_kind(path)
    {
        return Some(path.clone());
    }
    index
        .resolve(game, animated)
        .or_else(|| game.cover.clone().filter(|path| path.is_file()))
}

/// Resolves the cover a tile should show for the current settings, applying
/// the global/per-game display preference and falling back to the other kind
/// when the wanted one has not been fetched. The boolean is true only when an
/// animated cover file should actually be played.
pub(crate) fn cover_for_display(
    index: &CoverIndex,
    game: &Game,
    global: CoverType,
) -> Option<(PathBuf, bool)> {
    let wanted_animated = game.desktop_cover_type(global) == CoverType::Animated;
    let path = cover_path_for(index, game, wanted_animated)?;
    let animated = wanted_animated && crate::animated::is_animated_path(&path);
    Some((path, animated))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rogue_launcher_core::model::{LaunchMode, Source};

    #[test]
    fn selects_the_requested_kind_and_falls_back_to_the_other() {
        let root = tempfile::tempdir().unwrap();
        let static_path = root.path().join("steam-1-static.jpg");
        let animated_path = root.path().join("steam-1-animated.webp");
        std::fs::write(&static_path, b"static").unwrap();
        std::fs::write(&animated_path, b"animated").unwrap();

        let mut game = Game::new("steam:1", "Game", Source::Steam, LaunchMode::Steam);
        let index = CoverIndex::scan(root.path());
        assert_eq!(
            cover_path_for(&index, &game, false),
            Some(static_path.clone())
        );
        assert_eq!(
            cover_path_for(&index, &game, true),
            Some(animated_path.clone())
        );

        // The library path wins only when it matches the requested kind.
        game.cover = Some(animated_path.clone());
        assert_eq!(
            cover_path_for(&index, &game, false),
            Some(static_path.clone())
        );
        game.cover = Some(static_path.clone());
        assert_eq!(
            cover_path_for(&index, &game, true),
            Some(animated_path.clone())
        );

        std::fs::remove_file(&animated_path).unwrap();
        let index = CoverIndex::scan(root.path());
        assert_eq!(cover_path_for(&index, &game, true), Some(static_path));
    }

    #[test]
    fn global_animated_setting_plays_available_animations_and_falls_back() {
        let root = tempfile::tempdir().unwrap();
        let static_path = root.path().join("steam-1-static.jpg");
        let animated_path = root.path().join("steam-1-animated.webp");
        std::fs::write(&static_path, b"static").unwrap();
        std::fs::write(&animated_path, b"animated").unwrap();
        let mut game = Game::new("steam:1", "Game", Source::Steam, LaunchMode::Steam);

        // Animated global setting: both exist -> animated plays.
        let index = CoverIndex::scan(root.path());
        assert_eq!(
            cover_for_display(&index, &game, CoverType::Animated),
            Some((animated_path.clone(), true))
        );
        // Static global setting: static is chosen and no playback is queued.
        assert_eq!(
            cover_for_display(&index, &game, CoverType::Static),
            Some((static_path.clone(), false))
        );
        // Per-game static overrides the global animated setting.
        game.cover_type = Some(CoverType::Static);
        assert_eq!(
            cover_for_display(&index, &game, CoverType::Animated),
            Some((static_path.clone(), false))
        );
        game.cover_type = None;

        // Without an animated file the global animated setting falls back to
        // the static cover without trying to play it.
        std::fs::remove_file(&animated_path).unwrap();
        let index = CoverIndex::scan(root.path());
        assert_eq!(
            cover_for_display(&index, &game, CoverType::Animated),
            Some((static_path, false))
        );
    }

    #[test]
    fn removing_one_kind_keeps_the_other_resolvable() {
        let root = tempfile::tempdir().unwrap();
        let static_path = root.path().join("steam-1-static.jpg");
        let animated_path = root.path().join("steam-1-animated.webp");
        std::fs::write(&static_path, b"static").unwrap();
        std::fs::write(&animated_path, b"animated").unwrap();

        let game = Game::new("steam:1", "Game", Source::Steam, LaunchMode::Steam);
        let mut index = CoverIndex::scan(root.path());
        index.remove_kind("steam:1", rogue_launcher_core::sgdb::GridType::Animated);
        assert_eq!(
            cover_path_for(&index, &game, true),
            Some(static_path.clone())
        );

        index.remove_kind("steam:1", rogue_launcher_core::sgdb::GridType::Static);
        assert_eq!(cover_path_for(&index, &game, false), None);
    }
}
