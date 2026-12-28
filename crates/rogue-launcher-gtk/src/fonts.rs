// SPDX-License-Identifier: GPL-3.0-or-later

//! Bundled Google Sans fonts.
//!
//! GTK has no API to register a font file, and the AppImage must not depend on
//! the system having Google Sans installed. Fontconfig reads `FONTCONFIG_FILE`
//! before GTK starts, so a tiny config that includes the system one and adds
//! the bundled folder is the dependency-free way to do it.
//!
//! Four static instances (Regular, Medium, SemiBold, Bold) are bundled instead
//! of the variable font: FreeType lazily decodes the variable font's 2.3 MB
//! `gvar` table on the first glyph of every new style (~9 ms each), which
//! made the first open of text-heavy dialogs visibly janky. The static set
//! covers Latin, Greek, Cyrillic, Vietnamese and punctuation; other scripts
//! fall back to the system font.
//!
//! The fonts are copied out of their source directory into the user cache
//! first. In the AppImage the source lives inside the read-only squashfs
//! mount: FreeType mmaps the files directly, and fontconfig would otherwise
//! rebuild its cache for a different random mount path on every launch. A
//! stable, ordinary file avoids both issues (and the clipped glyphs seen on
//! some systems).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const FONT_FILES: [&str; 4] = [
    "GoogleSans-Regular.ttf",
    "GoogleSans-Medium.ttf",
    "GoogleSans-SemiBold.ttf",
    "GoogleSans-Bold.ttf",
];
/// Fonts shipped before the static set; removed from the cache so fontconfig
/// does not keep indexing stale files or a conflicting variable instance.
const LEGACY_FONT_FILES: [&str; 2] = ["Nunito-Variable.ttf", "GoogleSans-Variable.ttf"];

/// Configures fontconfig so the bundled font is available. Call before GTK is
/// initialized.
pub(crate) fn configure() {
    // A user-provided config wins: never override a custom setup.
    if env::var_os("FONTCONFIG_FILE").is_some() {
        return;
    }
    let Some(source_dir) = font_dir() else {
        return;
    };
    let Some(cache) = dirs::cache_dir() else {
        return;
    };
    let config_dir = cache.join(rogue_launcher_core::APP_SLUG);
    if fs::create_dir_all(&config_dir).is_err() {
        return;
    }
    let staged_dir = config_dir.join("fonts");
    for legacy in LEGACY_FONT_FILES {
        let legacy = staged_dir.join(legacy);
        let _ = fs::remove_file(&legacy);
        let _ = fs::remove_file(legacy.with_extension("stamp"));
    }
    let font_dir = if fs::create_dir_all(&staged_dir).is_ok()
        && FONT_FILES
            .iter()
            .all(|file| stage_font(&source_dir.join(file), &staged_dir.join(file)).is_ok())
    {
        staged_dir
    } else {
        // A read-only cache must not make the bundled fonts disappear: point
        // fontconfig at the original folder instead.
        source_dir
    };
    let path = config_dir.join("fonts.conf");
    let dir = font_dir.display().to_string();
    let xml = format!(
        "<?xml version=\"1.0\"?>\n\
         <!DOCTYPE fontconfig SYSTEM \"urn:fontconfig:fonts.dtd\">\n\
         <fontconfig>\n\
         \x20 <dir>{dir}</dir>\n\
         \x20 <include ignore_missing=\"yes\">/etc/fonts/fonts.conf</include>\n\
         </fontconfig>\n"
    );
    if fs::write(&path, xml).is_err() {
        return;
    }
    // Safe: called once at the start of main, before any thread exists.
    unsafe {
        env::set_var("FONTCONFIG_FILE", &path);
    }
}

/// Copies one bundled font to `target` when it is missing or outdated.
///
/// A full read on every launch would decompress the font from the AppImage
/// squashfs just to discover it is unchanged. A small stamp beside the target
/// records the source size and mtime; when both still match, the staged file
/// is reused without reading the source.
fn stage_font(source: &Path, target: &Path) -> std::io::Result<()> {
    let meta = fs::metadata(source)?;
    let stamp_now = format!(
        "{} {}",
        meta.len(),
        meta.modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    );
    let stamp_path = target.with_extension("stamp");
    let target_len = fs::metadata(target).map(|meta| meta.len()).ok();
    if target_len == Some(meta.len())
        && fs::read_to_string(&stamp_path).is_ok_and(|stamp| stamp.trim() == stamp_now)
    {
        return Ok(());
    }
    let bytes = fs::read(source)?;
    rogue_launcher_core::fsutil::write_atomic(target, &bytes, false)?;
    rogue_launcher_core::fsutil::write_atomic(&stamp_path, stamp_now.as_bytes(), false)
}

fn font_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(appdir) = env::var("APPDIR") {
        candidates.push(PathBuf::from(appdir).join("usr/share/rogue-launcher/fonts"));
    }
    if let Ok(exe) = env::current_exe()
        && let Some(bin) = exe.parent()
    {
        // Source checkout (cargo run) and the installed tree.
        candidates.push(bin.join("../../assets/fonts"));
        candidates.push(bin.join("../share/rogue-launcher/fonts"));
    }
    candidates.push(PathBuf::from("/usr/share/rogue-launcher/fonts"));
    candidates
        .into_iter()
        .find(|dir| FONT_FILES.iter().all(|file| dir.join(file).is_file()))
}
