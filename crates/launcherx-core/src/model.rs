// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::settings::CoverType;

/// Metadata keys stored in [`Game::meta`].
pub mod meta {
    /// Canonical folder that contains the game (used for local games).
    pub const ROOT: &str = "root";
    /// Set when the user renamed an imported game, to avoid overwriting it on rescan.
    pub const CUSTOM_NAME: &str = "custom_name";
    /// DLLs that the online-fix shipped, as detected at import time.
    pub const FIX_DLLS: &str = "fix_dlls";
    /// Files that identified an online-fix installation.
    pub const FIX_MARKERS: &str = "fix_markers";
    /// Directory that contains the fix files.
    pub const FIX_DIR: &str = "fix_dir";
    /// Epic app name (used for the official launcher URI).
    pub const EPIC_APP_NAME: &str = "epic_app_name";
    pub const EPIC_NAMESPACE: &str = "epic_namespace";
    pub const EPIC_ITEM_ID: &str = "epic_item_id";
    pub const EPIC_INSTALLATION_ID: &str = "epic_installation_id";
    pub const EPIC_LAUNCH_EXECUTABLE: &str = "epic_launch_executable";
    pub const EPIC_EGL_DIR: &str = "epic_egl_dir";
    /// Steam manifest metadata.
    pub const STEAM_INSTALL_DIR: &str = "steam_install_dir";
    /// "windows" or "linux" for local games, "windows" for Epic/Steam store games.
    pub const PLATFORM: &str = "platform";
    /// Optional title used only for cover searches. Empty means the display name.
    pub const SEARCH_TITLE: &str = "search_title";
    /// How the display name was chosen (`folder`, `executable` or `user`).
    pub const NAME_SOURCE: &str = "name_source";
    /// JSON array of executables found during the last local scan.
    pub const EXE_CANDIDATES: &str = "exe_candidates";
    /// Set when several plausible executables exist and the user must choose.
    pub const NEEDS_EXE_CHOICE: &str = "needs_exe_choice";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Steam,
    Epic,
    Local,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Steam => "Steam",
            Source::Epic => "Epic",
            Source::Local => "Local",
        }
    }

    pub fn is_imported(self) -> bool {
        matches!(self, Source::Steam | Source::Epic)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LaunchMode {
    /// Hand the game to the Steam client.
    Steam,
    /// Hand the game to the official Epic Games Launcher via its URI handler.
    Epic,
    /// Run the executable through umu-launcher with Proton.
    Umu,
    /// Run a Linux executable directly.
    Native,
}

impl LaunchMode {
    pub fn label(self) -> &'static str {
        match self {
            LaunchMode::Steam => "Steam",
            LaunchMode::Epic => "Epic Games Launcher",
            LaunchMode::Umu => "Proton (umu)",
            LaunchMode::Native => "Linux (native)",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Game {
    pub id: String,
    pub name: String,
    pub source: Source,
    pub launch_mode: LaunchMode,
    #[serde(default)]
    pub added: i64,
    #[serde(default)]
    pub executable: Option<PathBuf>,
    #[serde(default)]
    pub arguments: String,
    #[serde(default)]
    pub working_dir: Option<PathBuf>,
    /// Steam appid, Epic app name or online-fix real appid.
    #[serde(default)]
    pub app_id: Option<String>,
    #[serde(default)]
    pub prefix: Option<PathBuf>,
    /// Per-game winetricks verbs. `None` or empty follows the global setting.
    #[serde(default)]
    pub winetricks_verbs: Option<String>,
    #[serde(default)]
    pub proton: Option<PathBuf>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Extra user supplied `WINEDLLOVERRIDES` entries.
    #[serde(default)]
    pub overrides: String,
    #[serde(default)]
    pub online_fix: bool,
    #[serde(default)]
    pub cover: Option<PathBuf>,
    /// Desktop cover style for this game. `None` follows the global setting;
    /// Big Picture always uses the static cover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_type: Option<CoverType>,
    /// Remote cover location (Epic catalog art, Steam CDN, ...).
    #[serde(default)]
    pub cover_url: Option<String>,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub last_played: i64,
    #[serde(default)]
    pub meta: BTreeMap<String, Value>,
}

impl Game {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        source: Source,
        launch_mode: LaunchMode,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            source,
            launch_mode,
            added: crate::util::now_unix(),
            executable: None,
            arguments: String::new(),
            working_dir: None,
            app_id: None,
            prefix: None,
            winetricks_verbs: None,
            proton: None,
            env: BTreeMap::new(),
            overrides: String::new(),
            online_fix: false,
            cover: None,
            cover_type: None,
            cover_url: None,
            hidden: false,
            last_played: 0,
            meta: BTreeMap::new(),
        }
    }

    /// Cover style used by the desktop grid for this game.
    pub fn desktop_cover_type(&self, global: CoverType) -> CoverType {
        self.cover_type.unwrap_or(global)
    }

    pub fn meta_str(&self, key: &str) -> Option<&str> {
        self.meta.get(key).and_then(Value::as_str)
    }

    pub fn meta_path(&self, key: &str) -> Option<PathBuf> {
        self.meta_str(key).map(PathBuf::from)
    }

    pub fn is_imported(&self) -> bool {
        self.source.is_imported()
    }

    /// Title used for cover searches. An independent search title wins; an
    /// empty value follows the display name.
    pub fn search_title(&self) -> &str {
        self.meta_str(meta::SEARCH_TITLE)
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .unwrap_or(&self.name)
    }

    /// The engine the launcher must use. This is derived, never a user
    /// preference: stores stay on their client, local games prefer a native
    /// Linux build and fall back to Proton for Windows executables.
    pub fn effective_launch_mode(&self) -> LaunchMode {
        match self.source {
            Source::Steam if !self.online_fix => LaunchMode::Steam,
            Source::Epic if !self.online_fix => LaunchMode::Epic,
            Source::Local => {
                if self.is_windows() || self.executable.is_none() {
                    LaunchMode::Umu
                } else {
                    LaunchMode::Native
                }
            }
            _ => LaunchMode::Umu,
        }
    }

    pub fn is_windows(&self) -> bool {
        self.meta_str(meta::PLATFORM)
            .map(|platform| platform.eq_ignore_ascii_case("windows"))
            .unwrap_or_else(|| {
                self.executable
                    .as_ref()
                    .and_then(|path| path.extension())
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            })
    }

    /// Folder most useful when the user asks to open the game location.
    pub fn location(&self) -> Option<PathBuf> {
        if let Some(root) = self.meta_path(meta::ROOT) {
            return Some(root);
        }
        if let Some(exe) = &self.executable {
            return exe.parent().map(Path::to_path_buf);
        }
        self.working_dir.clone()
    }

    pub fn has_valid_cover(&self) -> bool {
        self.cover.as_ref().is_some_and(|path| path.is_file())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MergeStats {
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
    pub removed: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_mode_is_derived_from_source_and_platform() {
        let steam = Game::new("steam:1", "Steam", Source::Steam, LaunchMode::Umu);
        assert_eq!(steam.effective_launch_mode(), LaunchMode::Steam);
        let mut steam_fix = steam.clone();
        steam_fix.online_fix = true;
        assert_eq!(steam_fix.effective_launch_mode(), LaunchMode::Umu);

        let epic = Game::new("epic:1:1", "Epic", Source::Epic, LaunchMode::Steam);
        assert_eq!(epic.effective_launch_mode(), LaunchMode::Epic);

        let mut native = Game::new("local:1", "Native", Source::Local, LaunchMode::Umu);
        native.meta.insert(
            meta::PLATFORM.into(),
            serde_json::Value::String("linux".into()),
        );
        native.executable = Some(std::path::PathBuf::from("/games/native"));
        assert_eq!(native.effective_launch_mode(), LaunchMode::Native);

        let mut windows = Game::new("local:2", "Windows", Source::Local, LaunchMode::Native);
        windows.meta.insert(
            meta::PLATFORM.into(),
            serde_json::Value::String("windows".into()),
        );
        windows.executable = Some(std::path::PathBuf::from("/games/game.exe"));
        assert_eq!(windows.effective_launch_mode(), LaunchMode::Umu);
    }

    #[test]
    fn desktop_cover_type_follows_the_per_game_override() {
        let mut game = Game::new("local:1", "Game", Source::Local, LaunchMode::Native);
        assert_eq!(
            game.desktop_cover_type(CoverType::Animated),
            CoverType::Animated
        );
        game.cover_type = Some(CoverType::Static);
        assert_eq!(
            game.desktop_cover_type(CoverType::Animated),
            CoverType::Static
        );
        assert_eq!(
            game.desktop_cover_type(CoverType::Static),
            CoverType::Static
        );
    }

    #[test]
    fn search_title_falls_back_to_display_name() {
        let mut game = Game::new("local:1", "Display Name", Source::Local, LaunchMode::Native);
        assert_eq!(game.search_title(), "Display Name");
        game.meta.insert(
            meta::SEARCH_TITLE.to_string(),
            serde_json::Value::String("Independent Title".into()),
        );
        assert_eq!(game.search_title(), "Independent Title");
        game.meta.insert(
            meta::SEARCH_TITLE.to_string(),
            serde_json::Value::String("   ".into()),
        );
        assert_eq!(game.search_title(), "Display Name");
    }
}
