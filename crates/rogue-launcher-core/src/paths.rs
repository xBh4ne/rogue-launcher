// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::{Path, PathBuf};

/// All filesystem locations used by Rogue Launcher.
///
/// They can be overridden with `ROGUE_LAUNCHER_CONFIG_DIR`, `ROGUE_LAUNCHER_DATA_DIR`
/// and `ROGUE_LAUNCHER_CACHE_DIR`, which is useful for portable installs and tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDirs {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl AppDirs {
    pub fn system() -> Self {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let config = env_path("ROGUE_LAUNCHER_CONFIG_DIR")
            .or_else(dirs::config_dir)
            .unwrap_or_else(|| home.join(".config"))
            .join(crate::APP_SLUG);
        let data = env_path("ROGUE_LAUNCHER_DATA_DIR")
            .or_else(dirs::data_local_dir)
            .unwrap_or_else(|| home.join(".local/share"))
            .join(crate::APP_SLUG);
        let cache = env_path("ROGUE_LAUNCHER_CACHE_DIR")
            .or_else(dirs::cache_dir)
            .unwrap_or_else(|| home.join(".cache"))
            .join(crate::APP_SLUG);
        Self {
            config_dir: config,
            data_dir: data,
            cache_dir: cache,
        }
    }

    /// A self contained directory tree, used by tests and portable mode.
    pub fn from_root(root: &Path) -> Self {
        Self {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
        }
    }

    pub fn library_file(&self) -> PathBuf {
        self.data_dir.join("library.json")
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("config.json")
    }

    pub fn prefixes_dir(&self) -> PathBuf {
        self.data_dir.join("prefixes")
    }

    pub fn covers_dir(&self) -> PathBuf {
        self.data_dir.join("covers")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    pub fn cache_thumbs_dir(&self) -> PathBuf {
        self.cache_dir.join("thumbs")
    }

    /// Blurred 16:9 backdrops used by the Big Picture interface. They are tiny
    /// (480x270) and cached on disk so selecting a game never decodes art on
    /// the GTK main thread.
    pub fn backdrop_cache_dir(&self) -> PathBuf {
        self.cache_dir.join("backdrops")
    }

    /// SteamGridDB heroes, logos and icons used by Big Picture.
    pub fn artwork_dir(&self) -> PathBuf {
        self.data_dir.join("artwork")
    }

    /// JSON index describing the cached artwork files.
    pub fn artwork_index_file(&self) -> PathBuf {
        self.artwork_dir().join("index.json")
    }

    /// Scaled cover thumbnails used by the grid and the list.
    pub fn cover_thumbs_dir(&self) -> PathBuf {
        self.cache_thumbs_dir().join("tiles")
    }

    /// Decoded animation frames, so long loops are decoded only once.
    pub fn animation_cache_dir(&self) -> PathBuf {
        self.cache_dir.join("animations")
    }

    pub fn log_file(&self) -> PathBuf {
        self.logs_dir().join("rogue-launcher.log")
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}
