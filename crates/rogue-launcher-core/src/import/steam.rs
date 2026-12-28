// SPDX-License-Identifier: GPL-3.0-or-later

//! Steam import from local manifests only. No account or network access is
//! required: `libraryfolders.vdf` lists every library and each
//! `appmanifest_*.acf` describes an installed game.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::ImportReport;
use crate::fixes;
use crate::model::{Game, LaunchMode, Source, meta};
use crate::vdf::{self, KeyValues};

/// Steam roots checked on Linux, including the Flatpak sandbox layout.
pub fn steam_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = dirs::home_dir() {
        roots.extend([
            home.join(".local/share/Steam"),
            home.join(".steam/steam"),
            home.join(".steam/root"),
            home.join(".var/app/com.valvesoftware.Steam/data/Steam"),
            home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
        ]);
    }
    if let Ok(flatpak) = std::env::var("FLATPAK_ID")
        && flatpak == "com.valvesoftware.Steam"
        && let Ok(data) = std::env::var("XDG_DATA_HOME")
    {
        roots.push(PathBuf::from(data).join("Steam"));
    }
    dedupe_paths(roots)
}

/// Every `steamapps` directory Steam knows about.
pub fn find_steamapps_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for root in steam_roots() {
        let steamapps = root.join("steamapps");
        if steamapps.is_dir() {
            dirs.push(steamapps.clone());
        }
        let Ok(text) = fs::read_to_string(steamapps.join("libraryfolders.vdf")) else {
            continue;
        };
        for library in library_folders(&text) {
            let candidate = library.join("steamapps");
            if candidate.is_dir() {
                dirs.push(candidate);
            }
        }
    }
    dedupe_paths(dirs)
}

pub fn library_folders(text: &str) -> Vec<PathBuf> {
    let Ok(parsed) = vdf::parse(text) else {
        return Vec::new();
    };
    let Some(root) = parsed.obj_ci("libraryfolders") else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for (_, value) in root.entries() {
        if let vdf::Value::Obj(folder) = value
            && let Some(path) = folder.str_ci("path")
        {
            paths.push(PathBuf::from(path));
        }
    }
    paths
}

pub fn import() -> Result<ImportReport, String> {
    let steamapps_dirs = find_steamapps_dirs();
    if steamapps_dirs.is_empty() {
        return Err("Steam is not installed or no library folder exists".to_string());
    }
    Ok(import_from(&steamapps_dirs))
}

fn import_from(steamapps_dirs: &[PathBuf]) -> ImportReport {
    let mut report = ImportReport::default();
    let mut seen_appids = std::collections::HashSet::new();
    let cover_cache = steam_cover_cache();

    for steamapps in steamapps_dirs {
        let Ok(entries) = fs::read_dir(steamapps) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let Some(appid) = name
                .strip_prefix("appmanifest_")
                .and_then(|rest| rest.strip_suffix(".acf"))
                .filter(|id| id.bytes().all(|byte| byte.is_ascii_digit()))
                .map(str::to_string)
            else {
                continue;
            };
            if !seen_appids.insert(appid.clone()) {
                continue;
            }
            let Ok(text) = fs::read_to_string(entry.path()) else {
                continue;
            };
            let Some(state) = manifest_state(&text) else {
                continue;
            };
            // StateFlags 4 means fully installed. A stale manifest is also
            // tolerated, but the install directory must exist.
            let flags = state
                .str_ci("StateFlags")
                .and_then(|value| value.parse::<i32>().ok())
                .unwrap_or(0);
            if flags != 4 && flags != 0 {
                continue;
            }
            let Some(install_dir) = state.str_ci("installdir") else {
                continue;
            };
            let name = state
                .str_ci("name")
                .filter(|value| !value.is_empty())
                .unwrap_or(install_dir)
                .to_string();
            if is_tool_or_runtime(&appid, &name, install_dir) {
                continue;
            }
            let game_dir = steamapps
                .join("common")
                .join(install_dir)
                .canonicalize()
                .unwrap_or_else(|_| steamapps.join("common").join(install_dir));
            if !game_dir.is_dir() {
                continue;
            }
            let mut game = Game::new(
                format!("steam:{appid}"),
                name,
                Source::Steam,
                LaunchMode::Steam,
            );
            game.app_id = Some(appid.clone());
            game.working_dir = Some(game_dir.clone());
            game.last_played = state
                .str_ci("LastPlayed")
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(0);
            game.meta
                .insert(meta::STEAM_INSTALL_DIR.into(), json_string(&game_dir));
            game.meta
                .insert(meta::PLATFORM.into(), Value::String("windows".to_string()));

            if let Some(cover) = find_cover(&cover_cache, &appid) {
                game.cover = Some(cover);
            }

            // Online-fix files live next to the game binary. When present we
            // remember the executable so the launch planner can bypass Steam
            // and use umu with the required DLL overrides.
            if fixes::has_fix_markers(&game_dir)
                && let Some(exe) = crate::executables::best_executable(&game_dir)
            {
                let info = fixes::detect(exe.path.parent().unwrap_or(&game_dir), Some(&game_dir));
                if info.detected {
                    game.online_fix = true;
                    // Leave the store client: the fix needs our own Proton
                    // launch with its DLL overrides and overlay variables.
                    game.launch_mode = LaunchMode::Umu;
                    game.executable = Some(exe.path);
                    if let Some(fix_appid) = info.app_id {
                        game.meta
                            .insert("onlinefix_app_id".into(), Value::String(fix_appid));
                    }
                    game.meta.insert(
                        meta::FIX_DLLS.into(),
                        serde_json::to_value(&info.dlls).unwrap_or_default(),
                    );
                    game.meta.insert(
                        meta::FIX_MARKERS.into(),
                        serde_json::to_value(&info.markers).unwrap_or_default(),
                    );
                    if let Some(dir) = info.fix_dir {
                        game.meta.insert(meta::FIX_DIR.into(), json_string(&dir));
                    }
                }
            }

            report.games.push(game);
        }
    }
    report.games = super::dedupe(report.games);
    report
}

fn manifest_state(text: &str) -> Option<KeyValues> {
    vdf::parse(text).ok()?.obj_ci("AppState").cloned()
}

/// True for Steam tools, Proton builds and redistributables that are installed
/// as regular apps but are not games.
pub fn is_tool_or_runtime(appid: &str, name: &str, install_dir: &str) -> bool {
    const TOOL_APPIDS: &[&str] = &[
        "228980",  // Steamworks Common Redistributables
        "1070560", // Steam Linux Runtime 1.0 (scout)
        "1391110", // Steam Linux Runtime 2.0 (soldier)
        "1628350", // Steam Linux Runtime 3.0 (sniper)
        "1887720", // Steam Linux Runtime 3.0 (sniper)
        "4183110", // Steam Linux Runtime 4.0
    ];
    if TOOL_APPIDS.contains(&appid) {
        return true;
    }
    let name = name.to_ascii_lowercase();
    let dir = install_dir.to_ascii_lowercase();
    let unnamed = name
        .strip_prefix("appid_")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit()));
    unnamed
        || [&name, &dir].into_iter().any(|value| {
            is_proton_build(value)
                || value.contains("steam linux runtime")
                || value.contains("steam runtime")
                || value.contains("steamworks common redistributables")
                || value.contains("steamworks shared")
                || value.contains("steamworks sdk")
                || value.contains("compatibilitytool")
                || value.contains("compatibility tool")
        })
}

/// Proton builds are always named `Proton ...`, `proton-...` or
/// `GE-Proton...`. A plain substring check also hid real games such as
/// "Proton Bus Simulator".
fn is_proton_build(value: &str) -> bool {
    let value = value.to_ascii_lowercase();
    if value.starts_with("ge-proton")
        || value.starts_with("proton-")
        || value.starts_with("proton_")
    {
        return true;
    }
    let Some(rest) = value.strip_prefix("proton ") else {
        return false;
    };
    rest.starts_with('-')
        || rest
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_digit())
        || ["experimental", "hotfix", "easyanticheat", "battleye"]
            .iter()
            .any(|name| rest.starts_with(name))
}

fn steam_cover_cache() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for root in steam_roots() {
        dirs.push(root.join("appcache/librarycache"));
    }
    dedupe_paths(dirs)
}

fn find_cover(caches: &[PathBuf], appid: &str) -> Option<PathBuf> {
    for cache in caches {
        for name in [
            "library_600x900.jpg",
            "header.jpg",
            "library_600x900_2x.jpg",
        ] {
            let candidate = cache.join(appid).join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn json_string(value: &Path) -> Value {
    Value::String(value.display().to_string())
}

fn dedupe_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    paths
        .into_iter()
        .filter(|path| seen.insert(path.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proton_build_filter_keeps_games_with_proton_in_the_name() {
        assert!(is_proton_build("Proton - Experimental"));
        assert!(is_proton_build("GE-Proton9-20"));
        assert!(is_proton_build("proton-cachyos"));
        assert!(!is_proton_build("Proton Bus Simulator"));
        assert!(!is_proton_build("Super Proton Puzzle"));
    }

    #[test]
    fn reads_library_folders() {
        let text = r#"
        "libraryfolders" {
            "0" { "path" "/home/user/.local/share/Steam" "apps" { "10" "1" } }
            "1" { "path" "/mnt/Steam" }
        }"#;
        let folders = library_folders(text);
        assert!(folders.iter().any(|path| path == Path::new("/mnt/Steam")));
    }

    #[test]
    fn parses_manifest() {
        let text = r#""AppState" { "appid" "10" "name" "Counter-Strike" "installdir" "Counter-Strike" "StateFlags" "4" }"#;
        let state = manifest_state(text).unwrap();
        assert_eq!(state.str_ci("name"), Some("Counter-Strike"));
        assert_eq!(state.str_ci("StateFlags"), Some("4"));
    }

    #[test]
    fn fake_library_imports_installed_games_and_skips_uninstalled_ones() {
        let temp = tempfile::tempdir().unwrap();
        let steamapps = temp.path().join("steamapps");
        let game_dir = steamapps.join("common/Fake Game");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(
            steamapps.join("appmanifest_123.acf"),
            r#""AppState" { "appid" "123" "name" "Fake Game" "installdir" "Fake Game" "StateFlags" "4" }"#,
        )
        .unwrap();

        let report = import_from(std::slice::from_ref(&steamapps));
        assert_eq!(report.games.len(), 1);
        assert_eq!(report.games[0].id, "steam:123");
        assert_eq!(report.games[0].name, "Fake Game");

        // Uninstalling the game removes its folder; the manifest may linger,
        // but the importer must no longer report it.
        fs::remove_dir_all(&game_dir).unwrap();
        let report = import_from(std::slice::from_ref(&steamapps));
        assert!(report.games.is_empty());
    }

    #[test]
    fn filters_tools_and_runtimes() {
        assert!(is_tool_or_runtime(
            "228980",
            "Steamworks Common Redistributables",
            "Steamworks Shared"
        ));
        assert!(is_tool_or_runtime(
            "1070560",
            "Steam Linux Runtime 1.0 (scout)",
            "SteamLinuxRuntime"
        ));
        assert!(is_tool_or_runtime("1493710", "Proton 8.0", "Proton 8.0"));
        assert!(is_tool_or_runtime(
            "1118200",
            "appid_1118200",
            "appid_1118200"
        ));
        assert!(!is_tool_or_runtime(
            "413150",
            "Stardew Valley",
            "Stardew Valley"
        ));
    }
}
