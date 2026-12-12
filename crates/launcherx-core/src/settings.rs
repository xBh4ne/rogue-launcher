// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fsutil::write_atomic;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CoverType {
    #[default]
    Static,
    Animated,
}

impl CoverType {
    pub fn label(self) -> &'static str {
        match self {
            CoverType::Static => "Static",
            CoverType::Animated => "Animated",
        }
    }

    /// Grid type requested from providers during an automatic cover search.
    pub fn grid_type(self) -> crate::sgdb::GridType {
        match self {
            CoverType::Static => crate::sgdb::GridType::Static,
            CoverType::Animated => crate::sgdb::GridType::Animated,
        }
    }
}

/// Base cover width for the three desktop presets.
pub const COVER_SIZE_TINY: i32 = 110;
pub const COVER_SIZE_SMALL: i32 = 150;
pub const COVER_SIZE_MEDIUM: i32 = 180;
pub const COVER_SIZE_LARGE: i32 = 220;
pub const COVER_SIZE_HUGE: i32 = 280;
pub const COVER_SIZE_COLOSSAL: i32 = 350;

/// Base cover width chosen in Preferences. Only the desktop grid reads it; the
/// size a row fills it with is still computed by the layout manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CoverSize {
    Tiny,
    Small,
    #[default]
    Medium,
    Large,
    Huge,
    /// `titan` existed briefly in 1.0.21; load it as the largest remaining
    /// preset instead of resetting the whole settings file.
    #[serde(alias = "titan")]
    Colossal,
}

impl CoverSize {
    /// Smallest to largest; this order is also the Preferences combo order.
    pub const ALL: [Self; 6] = [
        Self::Tiny,
        Self::Small,
        Self::Medium,
        Self::Large,
        Self::Huge,
        Self::Colossal,
    ];

    pub fn width(self) -> i32 {
        match self {
            CoverSize::Tiny => COVER_SIZE_TINY,
            CoverSize::Small => COVER_SIZE_SMALL,
            CoverSize::Medium => COVER_SIZE_MEDIUM,
            CoverSize::Large => COVER_SIZE_LARGE,
            CoverSize::Huge => COVER_SIZE_HUGE,
            CoverSize::Colossal => COVER_SIZE_COLOSSAL,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            CoverSize::Tiny => "tiny",
            CoverSize::Small => "small",
            CoverSize::Medium => "medium",
            CoverSize::Large => "large",
            CoverSize::Huge => "huge",
            CoverSize::Colossal => "colossal",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|item| *item == self).unwrap_or(2)
    }

    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }
}

/// Fixed width of the desktop category sidebar.
pub const SIDEBAR_WIDTH: i32 = 280;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Global Proton directory used by every umu game without a per-game override.
    pub proton_path: Option<PathBuf>,
    /// Empty means "find `umu-run` in PATH".
    pub umu_run: Option<PathBuf>,
    /// Empty means "find `steam` in PATH".
    pub steam_binary: Option<PathBuf>,
    /// Override for `~/.local/share/com.epicgames.eglv2`.
    pub epic_data_dir: Option<PathBuf>,
    /// Extra legacy `*.item` manifest directories (Wine-based Epic installs).
    pub epic_extra_manifest_dirs: Vec<PathBuf>,
    /// Folders the user added; every child folder is treated as a game.
    pub local_library_dirs: Vec<PathBuf>,
    /// Parent directory for WINEPREFIXes of local games only.
    /// `None` uses the application data directory.
    pub local_prefix_dir: Option<PathBuf>,
    /// Install the configured winetricks verbs into a Windows prefix before
    /// the first launch.
    #[serde(default = "default_true")]
    pub install_winetricks: bool,
    /// Space separated winetricks verbs applied to Windows prefixes. Empty
    /// means None: no components are installed and there is no hidden fallback.
    #[serde(default = "default_winetricks_verbs")]
    pub winetricks_verbs: String,
    pub ensure_steam_for_onlinefix: bool,
    /// Enable the Steam overlay for online-fix games (follows onlinefix-linux).
    pub use_steam_overlay: bool,
    /// Use the Steam runtime wrapper for online-fix games when available.
    pub use_steam_runtime: bool,
    pub cover_type: CoverType,
    /// Base cover width preset for the desktop grid.
    #[serde(default)]
    pub cover_size: CoverSize,
    /// The desktop category sidebar is visible.
    #[serde(default = "default_true")]
    pub sidebar_visible: bool,
    /// Close the desktop launcher once a game starts. Big Picture ignores it.
    #[serde(default)]
    pub close_on_launch: bool,
    /// The first-run setup guide was dismissed with "do not show again".
    #[serde(default)]
    pub hide_setup_guide: bool,
    /// UI language ("en"/"it"). `None` follows the system locale.
    pub language: Option<String>,
    /// SteamGridDB API key. Kept only in the local config file.
    pub sgdb_api_key: String,
    pub scan_steam: bool,
    pub scan_epic: bool,
    pub scan_local: bool,
    /// Environment variables applied to every game.
    pub global_env: BTreeMap<String, String>,
    /// Cover providers, in fallback priority order.
    pub providers: Vec<crate::providers::ProviderConfig>,
    /// Use the selected game's artwork as a contextual backdrop.
    pub big_picture_dynamic_background: bool,
    /// Strength of the dark scrim drawn over the dynamic backdrop (0.0-0.95).
    pub big_picture_background_dim: f64,
    /// Disable the short selection/background animations.
    pub big_picture_reduce_motion: bool,
    /// Open the Big Picture interface as soon as the window appears.
    pub big_picture_auto_start: bool,
}

fn default_true() -> bool {
    true
}

fn default_winetricks_verbs() -> String {
    "vcrun2022 d3dx9 d3dcompiler_47".to_string()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            proton_path: None,
            umu_run: None,
            steam_binary: None,
            epic_data_dir: None,
            epic_extra_manifest_dirs: Vec::new(),
            local_library_dirs: Vec::new(),
            local_prefix_dir: None,
            install_winetricks: true,
            winetricks_verbs: default_winetricks_verbs(),
            ensure_steam_for_onlinefix: true,
            use_steam_overlay: true,
            use_steam_runtime: true,
            cover_type: CoverType::Static,
            cover_size: CoverSize::Medium,
            sidebar_visible: true,
            close_on_launch: false,
            hide_setup_guide: false,
            language: None,
            sgdb_api_key: String::new(),
            scan_steam: true,
            scan_epic: true,
            scan_local: true,
            global_env: BTreeMap::new(),
            providers: crate::providers::default_configs(),
            big_picture_dynamic_background: true,
            big_picture_background_dim: 0.75,
            big_picture_reduce_motion: false,
            big_picture_auto_start: false,
        }
    }
}

impl Settings {
    pub fn sgdb_key(&self) -> Option<String> {
        for var in ["LAUNCHERX_SGDB_KEY", "STEAMGRIDDB_API_KEY"] {
            if let Ok(value) = std::env::var(var) {
                let trimmed = value.trim().to_string();
                if !trimmed.is_empty() {
                    return Some(trimmed);
                }
            }
        }
        let trimmed = self.sgdb_api_key.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
        self.providers
            .iter()
            .find(|provider| provider.kind == crate::providers::ProviderKind::SteamGridDb)
            .map(|provider| provider.api_key.trim())
            .filter(|key| !key.is_empty())
            .map(str::to_string)
    }

    pub fn add_local_dir(&mut self, dir: &Path) -> bool {
        let dir = dir.to_path_buf();
        if self
            .local_library_dirs
            .iter()
            .any(|existing| existing == &dir)
        {
            return false;
        }
        self.local_library_dirs.push(dir);
        true
    }

    pub fn remove_local_dir(&mut self, dir: &Path) -> bool {
        let before = self.local_library_dirs.len();
        self.local_library_dirs.retain(|existing| existing != dir);
        self.local_library_dirs.len() != before
    }
}

/// Settings plus a non fatal warning when the file had to be recovered.
#[derive(Debug, Clone)]
pub struct LoadedSettings {
    pub settings: Settings,
    pub warning: Option<String>,
}

pub fn load_settings(path: &Path) -> LoadedSettings {
    match fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Settings>(&text) {
            Ok(mut settings) => {
                // Only the supported portrait providers are exposed. Older
                // configurations may still contain RAWG/LaunchBox/... entries;
                // remove them and make sure every supported source exists.
                settings
                    .providers
                    .retain(|config| crate::providers::is_supported(config.kind));
                for kind in crate::providers::SUPPORTED_PROVIDERS {
                    if !settings.providers.iter().any(|config| config.kind == kind) {
                        settings
                            .providers
                            .push(crate::providers::ProviderConfig::new(kind));
                    }
                }
                // Migrate the legacy sgdb_api_key into the provider config.
                let legacy = settings.sgdb_api_key.clone();
                if !legacy.trim().is_empty() {
                    if let Some(sgdb) = settings
                        .providers
                        .iter_mut()
                        .find(|cfg| cfg.kind == crate::providers::ProviderKind::SteamGridDb)
                        && sgdb.api_key.trim().is_empty()
                    {
                        sgdb.api_key = legacy;
                    }
                } else if let Some(sgdb) = settings
                    .providers
                    .iter()
                    .find(|cfg| cfg.kind == crate::providers::ProviderKind::SteamGridDb)
                {
                    settings.sgdb_api_key = sgdb.api_key.clone();
                }
                LoadedSettings {
                    settings,
                    warning: None,
                }
            }
            Err(error) => {
                let backup = backup_broken(path);
                LoadedSettings {
                    settings: Settings::default(),
                    warning: Some(format!(
                        "config.json is invalid ({error}); a backup was saved{}",
                        backup
                            .map(|path| format!(" to {}", path.display()))
                            .unwrap_or_default()
                    )),
                }
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => LoadedSettings {
            settings: Settings::default(),
            warning: None,
        },
        Err(error) => LoadedSettings {
            settings: Settings::default(),
            warning: Some(format!("could not read config.json: {error}")),
        },
    }
}

pub fn save_settings(path: &Path, settings: &Settings) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(settings)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    write_atomic(path, &bytes, true)
}

fn backup_broken(path: &Path) -> Option<PathBuf> {
    let backup = path.with_file_name(format!("config.json.broken-{}", crate::util::now_unix()));
    fs::copy(path, &backup).ok().map(|_| backup)
}

/// Parses newline separated `KEY=value` entries.
///
/// Several entries may share a line when separated by a comma followed by a
/// valid variable name. Values themselves may contain commas, equals signs
/// and semicolons (as `WINEDLLOVERRIDES` often does).
pub fn parse_env_text(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut env = BTreeMap::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let mut rest = line;
        loop {
            let Some((key, value)) = rest.split_once('=') else {
                return Err(format!("expected KEY=VALUE, got \"{rest}\""));
            };
            let key = key.trim();
            if !valid_env_name(key) {
                return Err(format!("invalid environment variable name \"{key}\""));
            }
            // Find a comma that starts another KEY=VALUE pair.
            let next = value.char_indices().find_map(|(index, ch)| {
                if ch != ',' {
                    return None;
                }
                let candidate = value[index + 1..].trim_start();
                let name = candidate.split('=').next().unwrap_or("");
                (candidate.contains('=') && valid_env_name(name)).then_some((index, candidate))
            });
            match next {
                Some((index, candidate)) => {
                    env.insert(key.to_string(), value[..index].trim().to_string());
                    rest = candidate;
                }
                None => {
                    env.insert(key.to_string(), value.trim().to_string());
                    break;
                }
            }
        }
    }
    Ok(env)
}

fn valid_env_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        && !name.chars().next().is_some_and(|ch| ch.is_ascii_digit())
}

pub fn env_to_text(env: &BTreeMap<String, String>) -> String {
    env.iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Parses a comma or newline separated list of paths.
pub fn parse_path_list(text: &str) -> Vec<PathBuf> {
    text.split([',', '\n'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(PathBuf::from)
        .collect()
}

pub fn path_list_to_text(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_env_text() {
        let parsed = parse_env_text("WINEDLLOVERRIDES=winmm=n,b\nA=1, B=x=y").unwrap();
        assert_eq!(parsed.get("A").unwrap(), "1");
        assert_eq!(parsed.get("B").unwrap(), "x=y");
        assert!(parse_env_text("nope").is_err());
    }

    #[test]
    fn cover_type_selects_the_requested_grid_kind() {
        assert_eq!(CoverType::Static.grid_type(), crate::sgdb::GridType::Static);
        assert_eq!(
            CoverType::Animated.grid_type(),
            crate::sgdb::GridType::Animated
        );
    }

    #[test]
    fn roundtrips_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut settings = Settings::default();
        settings.local_library_dirs.push(PathBuf::from("/games"));
        settings.global_env.insert("MANGOHUD".into(), "1".into());
        save_settings(&path, &settings).unwrap();
        let loaded = load_settings(&path);
        assert!(loaded.warning.is_none());
        assert_eq!(
            loaded.settings.local_library_dirs,
            vec![PathBuf::from("/games")]
        );
        assert_eq!(loaded.settings.global_env.get("MANGOHUD").unwrap(), "1");
    }

    #[test]
    fn old_configurations_get_big_picture_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        // Simulates a config.json written before the Big Picture feature.
        fs::write(&path, r#"{"language":"en","cover_scale":1.2}"#).unwrap();
        let loaded = load_settings(&path);
        assert!(loaded.warning.is_none());
        assert!(loaded.settings.big_picture_dynamic_background);
        assert!(!loaded.settings.big_picture_auto_start);
        assert!(!loaded.settings.big_picture_reduce_motion);
        // An old `cover_scale` field is simply ignored now.
        assert!((loaded.settings.big_picture_background_dim - 0.75).abs() < f64::EPSILON);
    }

    #[test]
    fn cover_size_presets_roundtrip() {
        assert_eq!(CoverSize::default(), CoverSize::Medium);
        assert_eq!(CoverSize::Tiny.width(), COVER_SIZE_TINY);
        assert_eq!(CoverSize::Small.width(), COVER_SIZE_SMALL);
        assert_eq!(CoverSize::Medium.width(), COVER_SIZE_MEDIUM);
        assert_eq!(CoverSize::Large.width(), COVER_SIZE_LARGE);
        assert_eq!(CoverSize::Huge.width(), COVER_SIZE_HUGE);
        assert_eq!(CoverSize::Colossal.width(), COVER_SIZE_COLOSSAL);
        assert!(
            CoverSize::ALL
                .windows(2)
                .all(|pair| pair[0].width() < pair[1].width())
        );
        assert!(CoverSize::ALL.iter().enumerate().all(|(index, size)| {
            size.index() == index && CoverSize::from_index(index) == Some(*size)
        }));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        for size in CoverSize::ALL {
            let settings = Settings {
                cover_size: size,
                ..Default::default()
            };
            save_settings(&path, &settings).unwrap();
            assert_eq!(load_settings(&path).settings.cover_size, size);
        }

        // Old configurations without the field fall back to Medium.
        let legacy = dir.path().join("legacy.json");
        fs::write(&legacy, r#"{"language":"en"}"#).unwrap();
        assert_eq!(
            load_settings(&legacy).settings.cover_size,
            CoverSize::Medium
        );
        // 1.0.21 briefly wrote "titan"; keep those configs usable.
        let titan = dir.path().join("titan.json");
        fs::write(&titan, r#"{"cover_size":"titan"}"#).unwrap();
        assert_eq!(
            load_settings(&titan).settings.cover_size,
            CoverSize::Colossal
        );
    }

    #[test]
    fn sidebar_state_roundtrips_and_clamps() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut settings = Settings::default();
        assert!(settings.sidebar_visible);
        settings.sidebar_visible = false;
        save_settings(&path, &settings).unwrap();
        let loaded = load_settings(&path).settings;
        assert!(!loaded.sidebar_visible);

        // Old configurations without the field keep the default.
        let legacy = dir.path().join("legacy.json");
        fs::write(&legacy, r#"{"language":"en"}"#).unwrap();
        let loaded = load_settings(&legacy).settings;
        assert!(loaded.sidebar_visible);
    }

    #[test]
    fn provider_order_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut settings = Settings::default();
        assert!(crate::providers::reorder_provider(
            &mut settings.providers,
            crate::providers::ProviderKind::Steam,
            crate::providers::ProviderKind::SteamGridDb,
        ));
        save_settings(&path, &settings).unwrap();
        let loaded = load_settings(&path).settings;
        assert_eq!(loaded.providers.len(), 2);
        assert_eq!(
            loaded.providers[0].kind,
            crate::providers::ProviderKind::Steam
        );
        assert_eq!(
            loaded.providers.last().unwrap().kind,
            crate::providers::ProviderKind::SteamGridDb
        );
    }
}
