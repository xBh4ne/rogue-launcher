// SPDX-License-Identifier: GPL-3.0-or-later

//! Bundled Nunito font.
//!
//! GTK has no API to register a font file, and the AppImage must not depend on
//! the system having Nunito installed. Fontconfig reads `FONTCONFIG_FILE`
//! before GTK starts, so a tiny config that includes the system one and adds
//! the bundled folder is the dependency-free way to do it.
//!
//! The font is copied out of its source directory into the user cache first.
//! In the AppImage the source lives inside the read-only squashfs mount:
//! FreeType mmaps the file directly, and fontconfig would otherwise rebuild its
//! cache for a different random mount path on every launch. A stable, ordinary
//! file avoids both issues (and the clipped glyphs seen on some systems).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const FONT_FILE: &str = "Nunito-Variable.ttf";

/// Configures fontconfig so the bundled font is available. Call before GTK is
/// initialized.
pub(crate) fn configure() {
    // A user-provided config wins: never override a custom setup.
    if env::var_os("FONTCONFIG_FILE").is_some() {
        return;
    }
    let Some(source) = font_file() else {
        return;
    };
    let Some(cache) = dirs::cache_dir() else {
        return;
    };
    let config_dir = cache.join(launcherx_core::APP_SLUG);
    if fs::create_dir_all(&config_dir).is_err() {
        return;
    }
    let staged_dir = config_dir.join("fonts");
    let font_dir = if fs::create_dir_all(&staged_dir).is_ok()
        && stage_font(&source, &staged_dir.join(FONT_FILE)).is_ok()
    {
        staged_dir
    } else {
        // A read-only cache must not make the bundled font disappear: point
        // fontconfig at the original folder instead.
        let Some(parent) = source.parent() else {
            return;
        };
        parent.to_path_buf()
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

/// Copies the bundled font to `target` when it is missing or outdated.
///
/// Reading the source also fully decompresses it from the AppImage squashfs.
fn stage_font(source: &Path, target: &Path) -> std::io::Result<()> {
    let bytes = fs::read(source)?;
    if fs::read(target).is_ok_and(|current| current == bytes) {
        return Ok(());
    }
    launcherx_core::fsutil::write_atomic(target, &bytes, false)
}

fn font_file() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(appdir) = env::var("APPDIR") {
        candidates.push(
            PathBuf::from(appdir)
                .join("usr/share/rogue-launcher/fonts")
                .join(FONT_FILE),
        );
    }
    if let Ok(exe) = env::current_exe()
        && let Some(bin) = exe.parent()
    {
        // Source checkout (cargo run) and the installed tree.
        candidates.push(bin.join("../../assets/fonts").join(FONT_FILE));
        candidates.push(bin.join("../share/rogue-launcher/fonts").join(FONT_FILE));
    }
    candidates.push(PathBuf::from("/usr/share/rogue-launcher/fonts").join(FONT_FILE));
    candidates.into_iter().find(|path| path.is_file())
}
