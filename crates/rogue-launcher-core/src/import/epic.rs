// SPDX-License-Identifier: GPL-3.0-or-later

//! Epic Games import from the official launcher's local data.
//!
//! The native Linux launcher keeps an append-only `installations.jsonl` log
//! under `~/.local/share/com.epicgames.eglv2`. Replaying it by `installationId`
//! gives the current install state without touching Epic accounts.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::ImportReport;
use crate::fixes;
use crate::model::{Game, LaunchMode, Source, meta};
use crate::settings::Settings;

#[derive(Debug, Clone, Default)]
struct Installation {
    id: String,
    dir: Option<PathBuf>,
    namespace: Option<String>,
    item_id: Option<String>,
    artifact_id: Option<String>,
    launch_executable: Option<String>,
    complete: bool,
}

/// Builds the `com.epicgames.launcher://` URI used by the official launcher.
pub fn launch_uri(game: &Game) -> Option<String> {
    let namespace = game.meta_str(meta::EPIC_NAMESPACE)?;
    let item_id = game.meta_str(meta::EPIC_ITEM_ID)?;
    let app_name = game.meta_str(meta::EPIC_APP_NAME)?;
    Some(format!(
        "com.epicgames.launcher://apps/{namespace}%3A{item_id}%3A{app_name}?action=launch&silent=true"
    ))
}

/// Default data directory of the native Epic Games Launcher.
pub fn default_epic_dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|dir| dir.join("com.epicgames.eglv2"))
}

pub fn import(settings: &Settings) -> Result<ImportReport, String> {
    let epic_dir = settings
        .epic_data_dir
        .clone()
        .or_else(default_epic_dir)
        .ok_or_else(|| "could not determine the XDG data directory".to_string())?;
    let log = epic_dir.join("installations.jsonl");
    if !log.is_file() {
        return Err(format!("no installations.jsonl at {}", log.display()));
    }

    let installations = read_installations(&log)?;
    let titles = read_titles(&epic_dir);
    let catalog = read_catalog(&epic_dir);

    let mut report = ImportReport::default();
    for installation in installations.values() {
        let Some(dir) = &installation.dir else {
            continue;
        };
        if !dir.is_dir() {
            continue;
        }
        let namespace = installation.namespace.clone().unwrap_or_default();
        let item_id = installation.item_id.clone().unwrap_or_default();
        let app_name = installation.artifact_id.clone().unwrap_or_default();
        if namespace.is_empty() || item_id.is_empty() {
            report.warnings.push(format!(
                "skipping Epic install with incomplete ids: {}",
                dir.display()
            ));
            continue;
        }
        let id = format!("epic:{namespace}:{item_id}");
        let name = titles
            .get(&(namespace.clone(), item_id.clone()))
            .or_else(|| titles.get(&(String::new(), app_name.clone())))
            .cloned()
            .or_else(|| non_empty(installation.artifact_id.as_deref()))
            .unwrap_or_else(|| crate::util::prettify_name(&crate::util::slugify(&item_id)));

        // Epic games always go through the official launcher: the direct
        // Proton mode is no longer offered.
        let launch_mode = LaunchMode::Epic;
        let mut game = Game::new(id, name, Source::Epic, launch_mode);
        game.app_id = Some(item_id.clone());
        game.working_dir = Some(dir.clone());
        game.meta.insert(
            meta::EPIC_NAMESPACE.into(),
            Value::String(namespace.clone()),
        );
        game.meta
            .insert(meta::EPIC_ITEM_ID.into(), Value::String(item_id.clone()));
        game.meta
            .insert(meta::EPIC_APP_NAME.into(), Value::String(app_name.clone()));
        game.meta.insert(
            meta::EPIC_INSTALLATION_ID.into(),
            Value::String(installation.id.clone()),
        );
        game.meta
            .insert(meta::PLATFORM.into(), Value::String("windows".into()));
        game.meta.insert(
            meta::EPIC_EGL_DIR.into(),
            Value::String(epic_dir.display().to_string()),
        );
        if let Some(executable) = &installation.launch_executable {
            let candidate = relative_executable(dir, executable);
            if candidate.is_file() {
                game.executable = Some(candidate);
                game.meta.insert(
                    meta::EPIC_LAUNCH_EXECUTABLE.into(),
                    Value::String(executable.clone()),
                );
            }
        }
        if let Some(url) = catalog.get(&item_id).filter(|url| !url.is_empty()) {
            game.cover_url = Some(url.clone());
        }
        if !installation.complete {
            report.warnings.push(format!(
                "Epic install for {} is marked incomplete; it may be updating",
                game.name
            ));
        }

        if fixes::has_fix_markers(dir)
            && let Some(exe) = &game.executable
        {
            let info = fixes::detect(exe.parent().unwrap_or(dir), Some(dir));
            if info.detected {
                game.online_fix = true;
                // An Epic online-fix must not go through the Epic launcher:
                // it needs the same direct Proton path as a local fix.
                game.launch_mode = LaunchMode::Umu;
                if let Some(appid) = info.app_id {
                    game.meta
                        .insert("onlinefix_app_id".into(), Value::String(appid));
                }
                game.meta.insert(
                    meta::FIX_DLLS.into(),
                    serde_json::to_value(&info.dlls).unwrap_or_default(),
                );
                game.meta.insert(
                    meta::FIX_MARKERS.into(),
                    serde_json::to_value(&info.markers).unwrap_or_default(),
                );
            }
        }
        report.games.push(game);
    }

    for dir in legacy_manifest_dirs(settings) {
        import_legacy(&dir, &mut report);
    }

    report.games = super::dedupe(report.games);
    Ok(report)
}

fn read_installations(log: &Path) -> Result<BTreeMap<String, Installation>, String> {
    let file = fs::File::open(log).map_err(|error| error.to_string())?;
    let mut installations = BTreeMap::new();
    for line in BufReader::new(file).lines() {
        // One corrupt line (a crash mid-append, invalid UTF-8) must not make
        // every Epic game disappear: skip it like malformed JSON below.
        let Ok(line) = line else {
            continue;
        };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = value.get("installationId").and_then(Value::as_str) else {
            continue;
        };
        if value.get("deleted").and_then(Value::as_bool) == Some(true) {
            installations.remove(id);
            continue;
        }
        let installation = Installation {
            id: id.to_string(),
            dir: value.get("dir").and_then(Value::as_str).map(PathBuf::from),
            namespace: value
                .get("namespace")
                .and_then(Value::as_str)
                .map(str::to_string),
            item_id: value
                .get("itemId")
                .and_then(Value::as_str)
                .map(str::to_string),
            artifact_id: value
                .get("artifactId")
                .and_then(Value::as_str)
                .map(str::to_string),
            launch_executable: value
                .get("launchExecutable")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_string),
            complete: value.get("complete").and_then(Value::as_bool) == Some(true),
        };
        installations.insert(id.to_string(), installation);
    }
    Ok(installations)
}

/// `(namespace, itemId)` and `(empty, appName)` → display title.
fn read_titles(epic_dir: &Path) -> BTreeMap<(String, String), String> {
    let mut titles = BTreeMap::new();
    let account_dir = epic_dir.join("cache/prod/account");
    let Ok(entries) = fs::read_dir(account_dir) else {
        return titles;
    };
    for entry in entries.flatten() {
        let path = entry.path().join("library-cache.json");
        let Ok(text) = fs::read_to_string(path) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let Some(items) = value.get("items").and_then(Value::as_array) else {
            continue;
        };
        for item in items {
            let Some(title) = item.get("title").and_then(Value::as_str) else {
                continue;
            };
            let app = item.get("appId");
            let namespace = app
                .and_then(|app| app.get("namespaceId"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let item_id = app
                .and_then(|app| app.get("itemId"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let app_name = app
                .and_then(|app| app.get("appName"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !namespace.is_empty() && !item_id.is_empty() {
                titles.insert(
                    (namespace.to_string(), item_id.to_string()),
                    title.to_string(),
                );
            }
            if !app_name.is_empty() {
                titles.insert((String::new(), app_name.to_string()), title.to_string());
            }
        }
    }
    titles
}

/// Epic item id → portrait cover URL.
fn read_catalog(epic_dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(text) = fs::read_to_string(epic_dir.join("cache/prod/catalog-cache.json")) else {
        return out;
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return out;
    };
    let Some(items) = value.get("items").and_then(Value::as_object) else {
        return out;
    };
    for (item_id, entry) in items {
        let Some(images) = entry
            .get("item")
            .and_then(|item| item.get("keyImages"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        let url = images
            .iter()
            .find(|image| {
                image
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|kind| kind == "DieselGameBoxTall")
            })
            .or_else(|| images.first())
            .and_then(|image| image.get("url"))
            .and_then(Value::as_str);
        if let Some(url) = url {
            out.insert(item_id.clone(), url.to_string());
        }
    }
    out
}

fn legacy_manifest_dirs(settings: &Settings) -> Vec<PathBuf> {
    let mut dirs = settings.epic_extra_manifest_dirs.clone();
    if let Some(home) = dirs::home_dir() {
        dirs.extend([
            home.join(".local/share/epicgameslauncher/Manifests"),
            home.join(".wine/drive_c/ProgramData/Epic/EpicGamesLauncher/Data/Manifests"),
        ]);
    }
    dirs
}

fn import_legacy(dir: &Path, report: &mut ImportReport) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("item") {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let field = |name: &str| value.get(name).and_then(Value::as_str);
        let (Some(location), Some(app_name)) = (field("InstallLocation"), field("AppName")) else {
            continue;
        };
        let location = PathBuf::from(location);
        if !location.is_dir() {
            continue;
        }
        let mut game = Game::new(
            format!("epic-legacy:{app_name}"),
            non_empty(field("DisplayName")).unwrap_or_else(|| app_name.to_string()),
            Source::Epic,
            LaunchMode::Umu,
        );
        game.app_id = field("AppName").map(str::to_string);
        game.working_dir = Some(location.clone());
        game.meta.insert(
            meta::EPIC_APP_NAME.into(),
            Value::String(app_name.to_string()),
        );
        game.meta
            .insert(meta::PLATFORM.into(), Value::String("windows".into()));
        if let Some(executable) = field("LaunchExecutable") {
            let candidate = relative_executable(&location, executable);
            if candidate.is_file() {
                game.executable = Some(candidate);
            }
        }
        if game.executable.is_none()
            && let Some(exe) = crate::executables::best_executable(&location)
        {
            game.executable = Some(exe.path);
        }
        if fixes::has_fix_markers(&location)
            && let Some(exe) = &game.executable
        {
            let info = fixes::detect(exe.parent().unwrap_or(&location), Some(&location));
            if info.detected {
                game.online_fix = true;
                game.launch_mode = LaunchMode::Umu;
                if let Some(appid) = info.app_id {
                    game.meta
                        .insert("onlinefix_app_id".into(), Value::String(appid));
                }
            }
        }
        report.games.push(game);
    }
}

fn relative_executable(dir: &Path, executable: &str) -> PathBuf {
    // Epic stores forward-slash paths even on Windows installs.
    let parts: Vec<&str> = executable
        .split(['/', '\\'])
        .filter(|p| !p.is_empty())
        .collect();
    let mut path = dir.to_path_buf();
    for part in parts {
        path.push(part);
    }
    path
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_launch_uri() {
        let mut game = Game::new("epic:1", "Game", Source::Epic, LaunchMode::Epic);
        game.meta
            .insert(meta::EPIC_NAMESPACE.into(), Value::String("ns".into()));
        game.meta
            .insert(meta::EPIC_ITEM_ID.into(), Value::String("item".into()));
        game.meta
            .insert(meta::EPIC_APP_NAME.into(), Value::String("App".into()));
        assert_eq!(
            launch_uri(&game).as_deref(),
            Some("com.epicgames.launcher://apps/ns%3Aitem%3AApp?action=launch&silent=true")
        );
    }

    #[test]
    fn fake_install_log_imports_installed_games_and_skips_uninstalled_ones() {
        let temp = tempfile::tempdir().unwrap();
        let epic_dir = temp.path().join("epic");
        let game_dir = temp.path().join("Fake Epic Game");
        fs::create_dir_all(&game_dir).unwrap();
        fs::create_dir_all(&epic_dir).unwrap();
        let line = serde_json::json!({
            "installationId": "A",
            "dir": game_dir,
            "namespace": "ns",
            "itemId": "item",
            "artifactId": "App",
            "complete": true,
        })
        .to_string();
        fs::write(epic_dir.join("installations.jsonl"), line).unwrap();

        let settings = Settings {
            epic_data_dir: Some(epic_dir.clone()),
            ..Default::default()
        };
        let report = import(&settings).unwrap();
        assert_eq!(report.games.len(), 1);
        assert_eq!(report.games[0].id, "epic:ns:item");

        // Uninstalling the game deletes its folder; the launcher log remains,
        // but the importer must no longer report it.
        fs::remove_dir_all(&game_dir).unwrap();
        let report = import(&settings).unwrap();
        assert!(report.games.is_empty());
    }

    #[test]
    fn replay_uses_last_event_per_install() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("installations.jsonl");
        fs::write(
            &log,
            "{\"version\":1}\n\
             {\"installationId\":\"A\",\"dir\":\"/old\",\"namespace\":\"n\",\"itemId\":\"i\",\"artifactId\":\"App\",\"complete\":true}\n\
             {\"installationId\":\"A\",\"dir\":\"/new\",\"namespace\":\"n\",\"itemId\":\"i\",\"artifactId\":\"App\",\"complete\":true}\n\
             {\"installationId\":\"B\",\"dir\":\"/b\",\"deleted\":true}\n",
        )
        .unwrap();
        let installs = read_installations(&log).unwrap();
        assert_eq!(installs.len(), 1);
        assert_eq!(installs["A"].dir.as_deref(), Some(Path::new("/new")));
    }
}
