// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::model::Game;
use crate::settings::Settings;
use crate::vdf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtonInstallation {
    pub path: PathBuf,
    pub name: String,
    pub version: Option<String>,
    /// Directory that contained this installation, for diagnostics.
    pub source: PathBuf,
}

impl ProtonInstallation {
    pub fn label(&self) -> String {
        match &self.version {
            Some(version) if !version.is_empty() && version != &self.name => {
                format!("{} ({})", self.name, version)
            }
            _ => self.name.clone(),
        }
    }

    fn score(&self) -> i64 {
        let lower = self.name.to_ascii_lowercase();
        if lower.contains("ge-proton") {
            100
        } else if lower.contains("cachyos") {
            95
        } else if lower.contains("experimental") {
            90
        } else if lower.contains("proton") {
            80
        } else {
            60
        }
    }
}

#[derive(Debug, Error)]
pub enum ProtonError {
    #[error("configured Proton directory does not contain a 'proton' executable: {0}")]
    InvalidConfigured(PathBuf),
    #[error(
        "no Proton installation found. Install GE-Proton/Proton in Steam or set a global Proton path in Settings"
    )]
    NotFound,
}

/// Process-wide discovery result. The launcher resolves a Proton on every
/// Windows launch, and re-scanning Steam's folders each time added a full
/// filesystem pass to launches for no benefit: installations do not appear
/// or vanish during a session in practice (the editor's list is the same
/// startup snapshot).
static DISCOVERED: std::sync::OnceLock<Vec<ProtonInstallation>> = std::sync::OnceLock::new();

/// Discovers Proton installations from Steam's compatibility tools folders,
/// Steam's `common` folders and a few well known system locations. The
/// result is cached for the process; see [`DISCOVERED`].
pub fn discover() -> Vec<ProtonInstallation> {
    DISCOVERED.get_or_init(discover_uncached).clone()
}

fn discover_uncached() -> Vec<ProtonInstallation> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = dirs::home_dir() {
        roots.extend([
            home.join(".local/share/Steam/compatibilitytools.d"),
            home.join(".steam/steam/compatibilitytools.d"),
            home.join(".steam/root/compatibilitytools.d"),
            home.join(".var/app/com.valvesoftware.Steam/data/Steam/compatibilitytools.d"),
            home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam/compatibilitytools.d"),
        ]);
    }
    if let Some(home) = dirs::home_dir() {
        // The native Epic launcher ships GE-Proton builds here.
        roots.push(home.join(".local/share/com.epicgames.eglv2/compat/runtime"));
    }
    roots.extend([
        PathBuf::from("/usr/share/steam/compatibilitytools.d"),
        PathBuf::from("/usr/lib/steam/compatibilitytools.d"),
    ]);

    let mut by_path: BTreeMap<PathBuf, ProtonInstallation> = BTreeMap::new();
    for root in &roots {
        collect_from_root(root, &mut by_path);
    }

    // Proton builds that ship inside `steamapps/common` (Proton Experimental,
    // Proton Hotfix, ...) are not in compatibilitytools.d.
    let mut common_dirs: Vec<PathBuf> = crate::import::steam::find_steamapps_dirs()
        .into_iter()
        .map(|steamapps| steamapps.join("common"))
        .collect();
    if let Some(home) = dirs::home_dir() {
        common_dirs.push(home.join(".steam/steam/steamapps/common"));
        common_dirs.push(home.join(".local/share/Steam/steamapps/common"));
    }
    for common in common_dirs {
        let Ok(entries) = fs::read_dir(&common) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if path.is_dir()
                && name.to_ascii_lowercase().contains("proton")
                && let Some(installation) = inspect(&path)
            {
                merge(&mut by_path, installation);
            }
        }
    }

    let mut installations: Vec<ProtonInstallation> = by_path.into_values().collect();
    installations.sort_by_cached_key(|installation| {
        (
            std::cmp::Reverse(installation.score()),
            installation.name.to_lowercase(),
        )
    });
    installations
}

fn collect_from_root(root: &Path, out: &mut BTreeMap<PathBuf, ProtonInstallation>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if let Some(installation) = inspect(&path) {
            merge(out, installation);
        }
    }
}

fn merge(out: &mut BTreeMap<PathBuf, ProtonInstallation>, installation: ProtonInstallation) {
    let key = installation
        .path
        .canonicalize()
        .unwrap_or_else(|_| installation.path.clone());
    out.entry(key).or_insert(installation);
}

fn inspect(path: &Path) -> Option<ProtonInstallation> {
    let proton = path.join("proton");
    if !proton.is_file() {
        return None;
    }
    let dir_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("Proton")
        .to_string();

    let mut name = dir_name.clone();
    if let Ok(text) = fs::read_to_string(path.join("compatibilitytool.vdf"))
        && let Ok(parsed) = vdf::parse(&text)
        && let Some(tools) = parsed
            .obj_ci("compatibilitytools")
            .and_then(|v| v.obj_ci("compat_tools"))
        && let Some((_, vdf::Value::Obj(tool))) = tools.entries().next()
        && let Some(display_name) = tool.str_ci("display_name")
        && !display_name.trim().is_empty()
    {
        name = display_name.trim().to_string();
    }

    let version = fs::read_to_string(path.join("version"))
        .ok()
        .and_then(|text| text.split_whitespace().last().map(str::to_string))
        .filter(|version| !version.is_empty());

    Some(ProtonInstallation {
        path: path.to_path_buf(),
        name,
        version,
        source: path.parent().unwrap_or(path).to_path_buf(),
    })
}

/// Resolves the Proton directory for a game: per-game override first, then the
/// global setting, then the best auto-detected installation.
pub fn resolve(settings: &Settings, game: &Game) -> Result<ProtonInstallation, ProtonError> {
    if let Some(path) = &game.proton {
        return validate(path).ok_or_else(|| ProtonError::InvalidConfigured(path.clone()));
    }
    if let Some(path) = &settings.proton_path {
        return validate(path).ok_or_else(|| ProtonError::InvalidConfigured(path.clone()));
    }
    discover().into_iter().next().ok_or(ProtonError::NotFound)
}

fn validate(path: &Path) -> Option<ProtonInstallation> {
    if !path.join("proton").is_file() {
        return None;
    }
    let label = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("Proton")
        .to_string();
    Some(ProtonInstallation {
        path: path.to_path_buf(),
        name: label,
        version: None,
        source: path.parent().unwrap_or(path).to_path_buf(),
    })
}

/// Finds the Steam runtime matching a Proton build, mirroring
/// `FilesWorker::findSteamRuntime()` from onlinefix-linux.
pub fn find_steam_runtime(proton: &Path) -> Option<PathBuf> {
    let version = fs::read_to_string(proton.join("version")).unwrap_or_default();
    let major = version
        .split(|ch: char| !ch.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .find_map(|part| part.parse::<u32>().ok())
        .unwrap_or(11);
    let (appid, dirname) = if major >= 11 {
        (4183110, "SteamLinuxRuntime_4")
    } else if major >= 8 {
        (1628350, "SteamLinuxRuntime_sniper")
    } else {
        (1391110, "SteamLinuxRuntime_soldier")
    };
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = dirs::home_dir() {
        roots.push(home.join(".steam/steam"));
        roots.push(home.join(".local/share/Steam"));
    }
    for steam in roots {
        let Ok(text) = fs::read_to_string(steam.join("steamapps/libraryfolders.vdf")) else {
            continue;
        };
        for folder in crate::import::steam::library_folders(&text) {
            let run = folder.join("steamapps/common").join(dirname).join("run");
            if run.is_file() {
                let _ = appid;
                return Some(run);
            }
        }
    }
    None
}
