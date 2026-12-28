// SPDX-License-Identifier: GPL-3.0-or-later

//! One-way `.desktop` entry sync for local games.
//!
//! Every local game gets an entry in the system applications menu that launches
//! it through Rogue Launcher. Entries are (re)created when missing or stale and
//! deleted when the game is no longer in the library. The sync is one-way: the
//! launcher never reads back manual edits from the applications folder.
//!
//! The entry icon is the game's own executable icon when it can be extracted
//! (via `icoextract`/`ffmpeg`), then the Steam client icon, then the cover and
//! finally the Rogue Launcher icon.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::fsutil::write_atomic;
use crate::model::{Game, Source};
use crate::util::slugify;

/// A missing Steam icon is retried after this delay, not on every rescan.
const STEAM_ICON_RETRY_SECS: u64 = 3 * 24 * 60 * 60;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DesktopSync {
    pub created: usize,
    pub updated: usize,
    pub removed: usize,
}

/// `~/.local/share/applications` on Linux.
pub fn applications_dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|dir| dir.join("applications"))
}

/// `~/.local/share/rogue-launcher/icons`: extracted game icons.
pub fn icons_dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|dir| dir.join(crate::APP_SLUG).join("icons"))
}

fn entry_filename(game_id: &str) -> String {
    format!("rogue-launcher-{}.desktop", slugify(game_id))
}

/// Resolves the icon to use for a game's desktop entry, extracting the
/// executable icon on demand and falling back to the game cover.
fn resolve_icon(game: &Game, icons_dir: &Path, fallback: &str) -> String {
    if game.is_windows()
        && let Some(exe) = game.executable.as_ref().filter(|path| path.is_file())
    {
        let out = icons_dir.join(format!("{}.png", slugify(&game.id)));
        if out.is_file() {
            return out.display().to_string();
        }
        if let Some(png) = extract_exe_icon(exe, &out) {
            return png.display().to_string();
        }
    }
    // Steam ships a client icon for every game it knows. It is the icon Steam
    // itself puts on its shortcuts, unlike a squashed cover.
    if let Some(icon) = steam_icon(game, icons_dir) {
        return icon;
    }
    if let Some(cover) = game.cover.as_ref().filter(|path| path.is_file()) {
        let extension = cover
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if matches!(extension.as_str(), "png" | "jpg" | "jpeg") {
            return cover.display().to_string();
        }
        // Animated covers cannot be used directly as launcher icons. Prefer
        // the static sibling downloaded alongside them, then a first frame
        // converted to PNG.
        if let Some(static_cover) = static_cover_sibling(cover) {
            return static_cover.display().to_string();
        }
        let out = icons_dir.join(format!("{}-cover.png", slugify(&game.id)));
        if out.is_file() {
            return out.display().to_string();
        }
        if convert_first_frame(cover, &out) {
            return out.display().to_string();
        }
    }
    fallback.to_string()
}

/// The game's own Steam client icon, cached as a PNG in the icons directory.
///
/// Lookups are keyed by the display name, so renaming a game asks Steam again.
/// A miss is remembered for a few days to keep rescans off the network.
fn steam_icon(game: &Game, icons_dir: &Path) -> Option<String> {
    // Tests must never touch the network.
    if cfg!(test) {
        return None;
    }
    let key = format!(
        "{}-{}",
        slugify(&game.id),
        crate::util::fnv1a_hex(&game.name)
    );
    for extension in ["png", "jpg", "webp"] {
        let cached = icons_dir.join(format!("steam-{key}.{extension}"));
        if cached.is_file() {
            return Some(cached.display().to_string());
        }
    }
    let marker = icons_dir.join(format!("steam-{key}.missing"));
    if let Ok(metadata) = fs::metadata(&marker)
        && let Ok(modified) = metadata.modified()
        && modified
            .elapsed()
            .map(|age| age.as_secs() < STEAM_ICON_RETRY_SECS)
            .unwrap_or(false)
    {
        return None;
    }

    let bytes = crate::providers::steam_assets(game)
        .ok()
        .and_then(|assets| assets.icon)
        .and_then(|url| crate::providers::fetch_image(&url).ok());
    let Some(bytes) = bytes else {
        remember_missing_steam_icon(icons_dir, &marker);
        return None;
    };
    let Some(extension) = crate::covers::sniff_image_extension(&bytes) else {
        remember_missing_steam_icon(icons_dir, &marker);
        return None;
    };
    if fs::create_dir_all(icons_dir).is_err() {
        return None;
    }
    let path = icons_dir.join(format!("steam-{key}.{extension}"));
    if write_atomic(&path, &bytes, false).is_err() {
        return None;
    }
    let _ = fs::remove_file(&marker);
    Some(path.display().to_string())
}

fn remember_missing_steam_icon(icons_dir: &Path, marker: &Path) {
    if fs::create_dir_all(icons_dir).is_ok() {
        let _ = fs::write(marker, b"");
    }
}

/// Finds the static cover that belongs to an animated one (`foo-animated.webp`
/// also ships `foo-static.png`).
fn static_cover_sibling(cover: &Path) -> Option<PathBuf> {
    let stem = cover.file_stem()?.to_str()?;
    let base = stem.strip_suffix("-animated")?;
    ["png", "jpg", "jpeg"].into_iter().find_map(|extension| {
        let candidate = cover.with_file_name(format!("{base}-static.{extension}"));
        candidate.is_file().then_some(candidate)
    })
}

/// Converts the first frame of an animated cover (WebP, GIF) to a PNG icon.
fn convert_first_frame(input: &Path, out_png: &Path) -> bool {
    use std::process::Stdio;

    let Some(dir) = out_png.parent() else {
        return false;
    };
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let converted = Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-i"])
        .arg(input)
        .args(["-frames:v", "1"])
        .arg(out_png)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    if converted && out_png.is_file() {
        true
    } else {
        let _ = fs::remove_file(out_png);
        false
    }
}

/// Copies the bundled Rogue Launcher icon into the icons directory and returns
/// the persistent path. Entries can then fall back to a real icon even when the
/// launcher runs from a temporary AppImage mount.
fn persistent_launcher_icon(icons_dir: &Path) -> Option<PathBuf> {
    let out = icons_dir.join("rogue-launcher.svg");
    if let Some(source) = bundled_launcher_icon() {
        let source_bytes = fs::read(&source).ok()?;
        let unchanged = fs::read(&out).is_ok_and(|existing| existing == source_bytes);
        if !unchanged {
            fs::create_dir_all(icons_dir).ok()?;
            fs::write(&out, source_bytes).ok()?;
        }
    }
    out.is_file().then_some(out)
}

/// Locates the application icon in the AppImage, the source checkout or a
/// user/system installation.
fn bundled_launcher_icon() -> Option<PathBuf> {
    let file = format!("{}.svg", crate::APP_ID);
    let mut candidates = Vec::new();
    if let Some(appdir) = std::env::var_os("APPDIR") {
        candidates.push(
            PathBuf::from(appdir)
                .join("usr/share/icons/hicolor/scalable/apps")
                .join(&file),
        );
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin) = exe.parent()
    {
        // AppImage without APPDIR: <mount>/usr/bin -> <mount>/usr/share/icons
        candidates.push(bin.join("../share/icons/hicolor/scalable/apps").join(&file));
        // Source checkout: target/release -> workspace assets.
        candidates.push(
            bin.join("../../assets/icons/hicolor/scalable/apps")
                .join(&file),
        );
    }
    if let Some(data) = dirs::data_local_dir() {
        candidates.push(data.join("icons/hicolor/scalable/apps").join(&file));
    }
    candidates.push(PathBuf::from("/usr/share/icons/hicolor/scalable/apps").join(&file));
    candidates.into_iter().find(|path| path.is_file())
}

/// Extracts the largest icon from a Windows executable into `out_png`.
fn extract_exe_icon(exe: &Path, out_png: &Path) -> Option<PathBuf> {
    use std::process::Stdio;

    let dir = out_png.parent()?;
    fs::create_dir_all(dir).ok()?;
    let ico = dir.join(format!("icon-{}.ico", std::process::id()));

    let extracted = Command::new("icoextract")
        .arg(exe)
        .arg(&ico)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    if !extracted {
        let _ = fs::remove_file(&ico);
        return None;
    }

    let converted = Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-i"])
        .arg(&ico)
        .arg(out_png)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    let _ = fs::remove_file(&ico);
    if converted && out_png.is_file() {
        Some(out_png.to_path_buf())
    } else {
        let _ = fs::remove_file(out_png);
        None
    }
}

/// Builds the full `.desktop` file contents for one local game.
pub fn entry_contents(game: &Game, launcher_exe: &Path, icon: &str) -> String {
    let name = sanitize(&game.name);
    let exe = launcher_exe.display().to_string();
    let id = &game.id;
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={name}\n\
         Exec={} --launch {}\n\
         Icon={icon}\n\
         Terminal=false\n\
         Categories=Game;\n\
         Comment=Launched by {}\n",
        exec_quote(&exe),
        exec_quote(id),
        crate::APP_NAME
    )
}

/// Quotes one Exec argument. A launcher installed under a path with spaces
/// otherwise produced an entry that the desktop environment could not run.
/// `%` starts a field code even inside quotes, so it must be doubled.
fn exec_quote(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%");
    format!("\"{escaped}\"")
}

fn sanitize(value: &str) -> String {
    value
        .chars()
        .map(|ch| match ch {
            '\\' | '\n' | '\r' => ' ',
            other => other,
        })
        .collect()
}

/// Reconciles `apps_dir` with the given games, creating/updating/removing the
/// `rogue-launcher-*.desktop` entries it owns.
pub fn sync_into(
    apps_dir: &Path,
    icons_dir: &Path,
    games: &[Game],
    launcher_exe: &Path,
) -> DesktopSync {
    let mut report = DesktopSync::default();
    if fs::create_dir_all(apps_dir).is_err() {
        return report;
    }
    let fallback = persistent_launcher_icon(icons_dir)
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| crate::APP_ID.to_string());

    let mut expected: HashSet<String> = HashSet::new();
    for game in games.iter().filter(|game| {
        game.source == Source::Local
            && !game.hidden
            && game.executable.as_ref().is_some_and(|p| p.is_file())
    }) {
        let filename = entry_filename(&game.id);
        expected.insert(filename.clone());
        let path = apps_dir.join(&filename);
        let icon = resolve_icon(game, icons_dir, &fallback);
        let contents = entry_contents(game, launcher_exe, &icon);
        match fs::read_to_string(&path) {
            Ok(existing) if existing == contents => {}
            Ok(_) => {
                report.updated += 1;
                let _ = write_atomic(&path, contents.as_bytes(), false);
            }
            Err(_) => {
                report.created += 1;
                let _ = write_atomic(&path, contents.as_bytes(), false);
            }
        }
    }

    let Ok(entries) = fs::read_dir(apps_dir) else {
        return report;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("rogue-launcher-")
            && name.ends_with(".desktop")
            && !expected.contains(&name)
            && fs::remove_file(entry.path()).is_ok()
        {
            report.removed += 1;
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::LaunchMode;

    fn local_game(id: &str, name: &str, exe: &Path) -> Game {
        let mut game = Game::new(id, name, Source::Local, LaunchMode::Umu);
        game.executable = Some(exe.to_path_buf());
        game
    }

    #[test]
    fn sync_creates_and_removes_entries() {
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path().join("applications");
        let icons = dir.path().join("icons");
        let launcher = dir.path().join("rogue-launcher");
        let exe = dir.path().join("Game.exe");
        fs::write(&launcher, b"").unwrap();
        fs::write(&exe, b"x").unwrap();

        let game = local_game("local:abc123", "My Game", &exe);
        let report = sync_into(&apps, &icons, std::slice::from_ref(&game), &launcher);
        assert_eq!(report.created, 1);
        let file = apps.join("rogue-launcher-local-abc123.desktop");
        assert!(file.is_file());
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("Name=My Game"));
        assert!(text.contains("--launch \"local:abc123\""));

        let again = sync_into(&apps, &icons, std::slice::from_ref(&game), &launcher);
        assert_eq!(again.created, 0);
        assert_eq!(again.updated, 0);

        // Hidden games (their library folder was removed) lose their entry.
        let mut hidden_game = game.clone();
        hidden_game.hidden = true;
        let hidden_sync = sync_into(&apps, &icons, std::slice::from_ref(&hidden_game), &launcher);
        assert_eq!(hidden_sync.removed, 1);
        assert!(!file.is_file());

        // Visible again (folder re-added): the entry is recreated.
        let restored = sync_into(&apps, &icons, std::slice::from_ref(&game), &launcher);
        assert_eq!(restored.created, 1);
        assert!(file.is_file());

        let removed = sync_into(&apps, &icons, &[], &launcher);
        assert_eq!(removed.removed, 1);
        assert!(!file.is_file());
    }

    #[test]
    fn entry_contents_sanitizes_name() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("G.exe");
        let game = local_game("local:1", "A\\B\nC", &exe);
        let text = entry_contents(&game, Path::new("/usr/bin/rogue-launcher"), "icon");
        assert!(text.contains("Name=A B C"));
    }

    #[test]
    fn entry_contents_quotes_the_executable_and_id() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("Game.exe");
        let game = local_game("local:1", "Game", &exe);
        let text = entry_contents(
            &game,
            Path::new("/home/user/My Apps/Rogue Launcher"),
            "icon",
        );
        assert!(text.contains("Exec=\"/home/user/My Apps/Rogue Launcher\" --launch \"local:1\""));
    }

    #[test]
    fn animated_cover_prefers_the_static_sibling() {
        let dir = tempfile::tempdir().unwrap();
        let icons = dir.path().join("icons");
        let animated = dir.path().join("local:one-animated.webp");
        let static_cover = dir.path().join("local:one-static.png");
        fs::write(&animated, b"animated").unwrap();
        fs::write(&static_cover, b"static").unwrap();

        let mut game = local_game("local:one", "One", &dir.path().join("missing.exe"));
        game.cover = Some(animated);
        assert_eq!(
            resolve_icon(&game, &icons, "fallback"),
            static_cover.display().to_string()
        );
    }

    #[test]
    fn missing_cover_uses_the_launcher_icon() {
        let dir = tempfile::tempdir().unwrap();
        let game = local_game("local:two", "Two", &dir.path().join("missing.exe"));
        assert_eq!(
            resolve_icon(&game, &dir.path().join("icons"), "icon"),
            "icon"
        );
    }
}
