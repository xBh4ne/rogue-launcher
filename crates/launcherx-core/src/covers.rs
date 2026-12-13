// SPDX-License-Identifier: GPL-3.0-or-later

//! Cover storage and automatic download from SteamGridDB.
//!
//! Static and animated covers are stored with different file names so the
//! user can switch the display mode without downloading them again.

use std::fs;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::fsutil::write_atomic;
use crate::model::Game;
use crate::paths::AppDirs;
use crate::sgdb::{GridType, SgdbClient, SgdbError};
use crate::util::slugify;

#[derive(Debug, Error)]
pub enum CoverError {
    #[error(transparent)]
    Sgdb(#[from] SgdbError),
    #[error("no cover was found for {game}")]
    NotFound { game: String },
    #[error("cover download failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("thumbnail download failed: {0}")]
    Thumbnail(String),
}

/// Local file name for a game's cover of the given type.
pub fn cover_file(game_id: &str, kind: GridType, extension: &str) -> PathBuf {
    let extension = extension.trim_start_matches('.').to_ascii_lowercase();
    let extension = if extension.is_empty() {
        "png".to_string()
    } else {
        extension
    };
    let suffix = match kind {
        GridType::Static => "static",
        GridType::Animated => "animated",
    };
    PathBuf::from(format!("{}-{}.{}", slugify(game_id), suffix, extension))
}

/// Guesses the file extension from a CDN url or MIME type.
pub fn extension_from(url: &str, mime: &str) -> String {
    let from_url = url
        .split('?')
        .next()
        .unwrap_or(url)
        .rsplit('/')
        .next()
        .unwrap_or("")
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase());
    if let Some(extension) = from_url
        && ["png", "jpg", "jpeg", "webp", "gif", "avif"].contains(&extension.as_str())
    {
        return extension;
    }
    match mime.to_ascii_lowercase().as_str() {
        mime if mime.contains("jpeg") => "jpg",
        mime if mime.contains("png") => "png",
        mime if mime.contains("webp") => "webp",
        mime if mime.contains("gif") => "gif",
        _ => "png",
    }
    .to_string()
}

/// Detects the image format from its magic bytes.
pub fn sniff_image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else if bytes.len() >= 12 && &bytes[4..12] == b"ftypavif" {
        Some("avif")
    } else {
        None
    }
}

/// Saves downloaded bytes to `covers_dir` and returns the stored path.
pub fn save_cover(
    covers_dir: &Path,
    game_id: &str,
    kind: GridType,
    url: &str,
    mime: &str,
    bytes: &[u8],
) -> Result<PathBuf, CoverError> {
    if bytes.is_empty() {
        return Err(CoverError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "empty cover image",
        )));
    }
    // Trust the payload over the URL: CDNs often serve WebP/PNG from `.jpg`
    // links. A non-image body is rejected instead of being saved as art.
    let extension = sniff_image_extension(bytes)
        .map(str::to_string)
        .unwrap_or_else(|| extension_from(url, mime));
    let path = covers_dir.join(cover_file(game_id, kind, &extension));
    write_atomic(&path, bytes, false)?;

    // Remove a previous automatic file of the same kind with another
    // extension (a provider can switch between JPEG, PNG and WebP). Manual
    // selections are stored under the same naming scheme, but an automatic
    // download is never started for a game with a valid manual cover.
    // Checking the known extensions avoids a full directory scan per download.
    for extension in ["jpg", "jpeg", "png", "webp", "gif", "avif"] {
        let previous = covers_dir.join(cover_file(game_id, kind, extension));
        if previous != path {
            let _ = fs::remove_file(previous);
        }
    }
    Ok(path)
}

/// Searches the game by name and downloads the first matching grid.
pub fn fetch_for_game(
    client: &SgdbClient,
    game: &Game,
    kind: GridType,
    dirs: &AppDirs,
) -> Result<PathBuf, CoverError> {
    let matches = client.search(&game.name)?;
    let best = matches
        .iter()
        .find(|candidate| crate::util::slugify(&candidate.name) == crate::util::slugify(&game.name))
        .or_else(|| matches.first())
        .ok_or_else(|| CoverError::NotFound {
            game: game.name.clone(),
        })?;
    let grids = client.grids(best.id, kind)?;
    // When animated covers are requested but the game has none, fall back to a
    // static cover so the game still gets art.
    let (grids, kind) = if grids.is_empty() && kind == GridType::Animated {
        (client.grids(best.id, GridType::Static)?, GridType::Static)
    } else {
        (grids, kind)
    };
    let grid = grids.first().ok_or_else(|| CoverError::NotFound {
        game: game.name.clone(),
    })?;
    let bytes = client.download(&grid.url)?;
    save_cover(
        &dirs.covers_dir(),
        &game.id,
        kind,
        &grid.url,
        &grid.mime,
        &bytes,
    )
}

/// Downloads an Epic catalog cover (no SteamGridDB key needed).
pub fn download_url(url: &str, game: &Game, dirs: &AppDirs) -> Result<PathBuf, CoverError> {
    let mut response = crate::net::api_agent()
        .get(url)
        .call()
        .map_err(|error| SgdbError::Request(error.to_string()))?;
    if response.status().as_u16() >= 400 {
        return Err(CoverError::Sgdb(SgdbError::Api {
            status: response.status().as_u16(),
            message: format!("catalog cover download failed for {url}"),
        }));
    }
    let bytes = response
        .body_mut()
        .read_to_vec()
        .map_err(|error| SgdbError::Request(error.to_string()))?;
    let mime = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    save_cover(
        &dirs.covers_dir(),
        &game.id,
        GridType::Static,
        url,
        &mime,
        &bytes,
    )
}

/// Returns a previously downloaded preview for `url`, without touching the
/// network. Used by the manager to reuse the preview payload when applying the
/// same full-size artwork.
pub fn cached_thumbnail(dirs: &AppDirs, url: &str) -> Option<PathBuf> {
    if url.is_empty() {
        return None;
    }
    let hash = crate::util::fnv1a_hex(url);
    let dir = dirs.cache_thumbs_dir();
    for extension in ["jpg", "png", "webp", "gif", "avif"] {
        let path = dir.join(format!("{hash}.{extension}"));
        if path.is_file() && fs::metadata(&path).is_ok_and(|meta| meta.len() > 0) {
            return Some(path);
        }
    }
    None
}

/// Downloads a thumbnail into the cache and returns its local path.
///
/// The file name is derived from the URL, so repeated searches and multiple
/// previews of the same image reuse the cached copy instead of downloading it
/// again. Only image payloads are accepted.
pub fn cache_thumbnail(dirs: &AppDirs, url: &str) -> Result<PathBuf, CoverError> {
    if url.is_empty() || (!url.starts_with("https://") && !url.starts_with("http://")) {
        return Err(CoverError::Thumbnail(format!("invalid URL: {url}")));
    }
    if let Some(path) = cached_thumbnail(dirs, url) {
        return Ok(path);
    }
    let dir = dirs.cache_thumbs_dir();
    fs::create_dir_all(&dir)?;
    let hash = crate::util::fnv1a_hex(url);

    let agent = crate::net::download_agent();
    let mut response = agent
        .get(url)
        .header("Accept", "image/*")
        .call()
        .map_err(|error| CoverError::Thumbnail(error.to_string()))?;
    let status = response.status().as_u16();
    let bytes = response
        .body_mut()
        .with_config()
        .limit(80 * 1024 * 1024)
        .read_to_vec()
        .map_err(|error| CoverError::Thumbnail(error.to_string()))?;
    if !(200..300).contains(&status) {
        return Err(CoverError::Thumbnail(format!("HTTP {status}")));
    }
    let extension = sniff_image_extension(&bytes)
        .ok_or_else(|| CoverError::Thumbnail("response is not an image".into()))?;
    let path = dir.join(format!("{hash}.{extension}"));
    write_atomic(&path, &bytes, false)?;
    Ok(path)
}

/// Per-game directory remembering every custom cover the user uploaded.
///
/// The files are normalized 2:3 PNGs and are not the applied cover: deleting
/// the cache never removes the cover currently shown by the library.
pub fn custom_covers_dir(dirs: &AppDirs, game_id: &str) -> PathBuf {
    dirs.data_dir.join("custom-covers").join(slugify(game_id))
}

/// Adds a normalized custom cover to the per-game cache.
pub fn store_custom_cover(
    dirs: &AppDirs,
    game_id: &str,
    bytes: &[u8],
) -> Result<PathBuf, CoverError> {
    if bytes.is_empty() {
        return Err(CoverError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "empty custom cover",
        )));
    }
    let dir = custom_covers_dir(dirs, game_id);
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.png", crate::util::fnv1a_bytes(bytes)));
    write_atomic(&path, bytes, false)?;
    Ok(path)
}

/// Lists the cached custom covers of a game, newest first.
pub fn custom_covers(dirs: &AppDirs, game_id: &str) -> Vec<PathBuf> {
    let dir = custom_covers_dir(dirs, game_id);
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let is_image = path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| {
                    ["png", "jpg", "jpeg", "webp", "avif", "gif"].contains(&extension)
                });
            if !path.is_file() || !is_image {
                return None;
            }
            let modified = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            Some((modified, path))
        })
        .collect();
    paths.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| right.1.cmp(&left.1)));
    paths.into_iter().map(|(_, path)| path).collect()
}

/// Deletes one cached custom cover, refusing paths outside the game's cache.
pub fn remove_custom_cover(dirs: &AppDirs, game_id: &str, path: &Path) -> bool {
    let dir = custom_covers_dir(dirs, game_id);
    if path.parent() != Some(dir.as_path()) || !path.is_file() {
        return false;
    }
    if fs::remove_file(path).is_err() {
        return false;
    }
    let _ = fs::remove_dir(&dir);
    true
}

/// Deletes every stored cover of a game, static and animated.
///
/// Used by a full refresh when no enabled provider finds a cover any more, for
/// example after the source that provided it was disabled.
pub fn remove_all(dirs: &AppDirs, game_id: &str) {
    let Ok(entries) = fs::read_dir(dirs.covers_dir()) else {
        return;
    };
    let slug = slugify(game_id);
    let prefixes = [format!("{slug}-static."), format!("{slug}-animated.")];
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if prefixes.iter().any(|prefix| name.starts_with(prefix)) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Deletes only one stored cover kind, leaving the other untouched.
pub fn remove_kind(dirs: &AppDirs, game_id: &str, kind: GridType) {
    let Ok(entries) = fs::read_dir(dirs.covers_dir()) else {
        return;
    };
    let slug = slugify(game_id);
    let prefix = format!(
        "{slug}-{}.",
        match kind {
            GridType::Static => "static",
            GridType::Animated => "animated",
        }
    );
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(&prefix) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Removes stale covers for a game, keeping the currently selected one.
pub fn cleanup(dirs: &AppDirs, game: &Game) {
    let Ok(entries) = fs::read_dir(dirs.covers_dir()) else {
        return;
    };
    let slug = slugify(&game.id);
    let static_prefix = format!("{slug}-static.");
    let animated_prefix = format!("{slug}-animated.");
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if (name.starts_with(&static_prefix) || name.starts_with(&animated_prefix))
            && game.cover.as_ref().is_none_or(|keep| keep != &entry.path())
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_covers_by_type() {
        let static_path = cover_file("steam:105600", GridType::Static, "jpg");
        let animated_path = cover_file("steam:105600", GridType::Animated, "webp");
        assert_eq!(static_path.to_str().unwrap(), "steam-105600-static.jpg");
        assert_eq!(
            animated_path.to_str().unwrap(),
            "steam-105600-animated.webp"
        );
    }

    #[test]
    fn removes_every_cover_of_one_game() {
        let root = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::from_root(root.path());
        fs::create_dir_all(dirs.covers_dir()).unwrap();
        let keep = dirs
            .covers_dir()
            .join(cover_file("steam:1", GridType::Static, "jpg"));
        let drop_static = dirs
            .covers_dir()
            .join(cover_file("other:1", GridType::Static, "png"));
        let drop_animated =
            dirs.covers_dir()
                .join(cover_file("other:1", GridType::Animated, "webp"));
        for path in [&keep, &drop_static, &drop_animated] {
            fs::write(path, b"x").unwrap();
        }
        remove_all(&dirs, "other:1");
        assert!(keep.is_file());
        assert!(!drop_static.exists());
        assert!(!drop_animated.exists());
    }

    #[test]
    fn removes_only_the_requested_cover_kind() {
        let root = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::from_root(root.path());
        fs::create_dir_all(dirs.covers_dir()).unwrap();
        let static_path = dirs
            .covers_dir()
            .join(cover_file("steam:1", GridType::Static, "jpg"));
        let animated_path =
            dirs.covers_dir()
                .join(cover_file("steam:1", GridType::Animated, "webp"));
        fs::write(&static_path, b"x").unwrap();
        fs::write(&animated_path, b"x").unwrap();
        remove_kind(&dirs, "steam:1", GridType::Static);
        assert!(!static_path.exists());
        assert!(animated_path.is_file());
        remove_kind(&dirs, "steam:1", GridType::Animated);
        assert!(!animated_path.exists());
    }

    #[test]
    fn guesses_extensions() {
        assert_eq!(extension_from("https://x/y.webp?a=1", "image/webp"), "webp");
        assert_eq!(extension_from("https://x/y", "image/jpeg"), "jpg");
        assert_eq!(extension_from("https://x/y.bin", "image/png"), "png");
    }

    #[test]
    fn sniffs_image_payloads() {
        assert_eq!(
            sniff_image_extension(&[0xFF, 0xD8, 0xFF, 0x00]),
            Some("jpg")
        );
        assert_eq!(sniff_image_extension(b"\x89PNG\r\n\x1a\nxxxx"), Some("png"));
        assert_eq!(sniff_image_extension(b"GIF89axxxx"), Some("gif"));
        let mut webp = b"RIFF".to_vec();
        webp.extend_from_slice(&[0, 0, 0, 0]);
        webp.extend_from_slice(b"WEBP");
        assert_eq!(sniff_image_extension(&webp), Some("webp"));
        assert_eq!(sniff_image_extension(b"<html>error</html>"), None);
    }

    #[test]
    fn saves_a_cover() {
        let dir = tempfile::tempdir().unwrap();
        let path = save_cover(
            dir.path(),
            "game:1",
            GridType::Static,
            "https://x/a.JPG",
            "image/jpeg",
            b"bytes",
        )
        .unwrap();
        assert_eq!(
            path.file_name().unwrap().to_str().unwrap(),
            "game-1-static.jpg"
        );
        assert_eq!(fs::read(&path).unwrap(), b"bytes");
    }

    #[test]
    fn custom_cover_cache_is_per_game_and_deduplicates() {
        let root = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::from_root(root.path());
        let first = store_custom_cover(&dirs, "local:one", b"first").unwrap();
        let second = store_custom_cover(&dirs, "local:one", b"second").unwrap();
        let again = store_custom_cover(&dirs, "local:one", b"first").unwrap();
        let other = store_custom_cover(&dirs, "local:two", b"first").unwrap();
        assert_eq!(first, again);
        assert!(first.is_file() && second.is_file() && other.is_file());

        let mut list = custom_covers(&dirs, "local:one");
        list.sort();
        let mut expected = vec![first.clone(), second.clone()];
        expected.sort();
        assert_eq!(list, expected);

        assert!(remove_custom_cover(&dirs, "local:one", &first));
        assert!(!first.exists());
        assert!(second.is_file());
        assert!(!remove_custom_cover(&dirs, "local:one", &other));
        assert!(other.is_file());
        assert!(remove_custom_cover(&dirs, "local:one", &second));
        assert!(custom_covers(&dirs, "local:one").is_empty());
    }

    #[test]
    fn saving_replaces_other_formats_and_keeps_similar_ids() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("game-1-static.png");
        let similar = dir.path().join("game-12-static.png");
        fs::write(&old, b"old").unwrap();
        fs::write(&similar, b"other").unwrap();
        let path = save_cover(
            dir.path(),
            "game:1",
            GridType::Static,
            "https://x/a.jpg",
            "image/jpeg",
            b"new",
        )
        .unwrap();
        assert!(!old.exists());
        assert!(similar.exists());
        assert_eq!(fs::read(path).unwrap(), b"new");
    }
}
