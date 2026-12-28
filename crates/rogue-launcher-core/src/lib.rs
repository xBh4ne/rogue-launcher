// SPDX-License-Identifier: GPL-3.0-or-later

//! Core library for Rogue Launcher.
//!
//! This crate intentionally has no GUI dependency so that game discovery,
//! launch planning and online-fix handling can be tested headlessly.

pub mod artwork;
pub mod cover_search;
pub mod cover_sources;
pub mod covers;
pub mod desktop;
pub mod executables;
pub mod fixes;
pub mod fsutil;
pub mod i18n;
pub mod import;
pub mod info;
pub mod launch;
pub mod library;
pub mod model;
pub mod net;
pub mod paths;
pub mod proton;
pub mod providers;
pub mod settings;
pub mod sgdb;
pub mod util;
pub mod vdf;
pub mod winetricks;

/// Application id, also used for the desktop file, icons and the GApplication
/// id.
pub const APP_ID: &str = "io.github.xBh4ne.RogueLauncher";
/// Display name shown in the window title and the About dialog.
pub const APP_NAME: &str = "Rogue Launcher";
/// On-disk storage name for user data: library, settings, prefixes and caches.
pub const APP_SLUG: &str = "rogue-launcher";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Version shown in the About dialog: `1.0.0` is presented as `1.0`.
pub fn display_version() -> &'static str {
    VERSION.strip_suffix(".0").unwrap_or(VERSION)
}
