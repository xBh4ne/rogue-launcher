// SPDX-License-Identifier: GPL-3.0-or-later

//! Folder based import for games that do not use a store launcher.
//!
//! The user picks one or more library folders. Every direct child folder is
//! treated as a game; the root itself is also considered when it contains an
//! executable. Rescanning keeps ids stable, so user edits survive.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::ImportReport;
use crate::executables::{self, ExecutableCandidate, ExecutableKind, ExecutableSelection};
use crate::fixes;
use crate::model::{Game, LaunchMode, Source, meta};
use crate::util::{fnv1a_hex, prettify_name};

/// Folder names that do not describe the game itself.
const GENERIC_FOLDERS: &[&str] = &[
    "game",
    "games",
    "bin",
    "bin32",
    "bin64",
    "binaries",
    "win32",
    "win64",
    "x86",
    "x64",
    "pc",
    "build",
    "release",
    "app",
    "application",
    "data",
    "content",
    "runtime",
    "client",
    "launcher",
    "steam",
    "steamapps",
    "common",
];

/// Technical words that must not become the display name.
const UNINFORMATIVE_EXE_WORDS: &[&str] = &[
    "launcher",
    "updater",
    "update",
    "config",
    "settings",
    "options",
    "crash",
    "report",
    "handler",
    "helper",
    "benchmark",
    "editor",
    "server",
    "dedicated",
    "tool",
    "patch",
    "anticheat",
    "easyanticheat",
    "battleye",
    "webhelper",
    "shipping",
    "win32",
    "win64",
    "x86",
    "x64",
];

/// Builds an ID that is stable for a given game folder.
pub fn game_id(root: &Path) -> String {
    let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    format!("local:{}", fnv1a_hex(&canonical.display().to_string()))
}

pub fn import(roots: &[PathBuf]) -> ImportReport {
    let mut report = ImportReport::default();
    for root in roots {
        if !root.is_dir() {
            report.warnings.push(format!(
                "local library folder does not exist: {}",
                root.display()
            ));
            continue;
        }
        let mut folders = Vec::new();
        match fs::read_dir(root) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                        folders.push(entry.path());
                    }
                }
            }
            Err(error) => {
                report
                    .warnings
                    .push(format!("cannot read {}: {error}", root.display()));
                continue;
            }
        }

        // The library root itself may be the game folder. Only accept it when
        // the best candidate is directly inside the root, so a library folder
        // containing several game folders is never mistaken for one game.
        // The full walk is only needed when a direct candidate exists at all;
        // otherwise it would burn its budget across every game folder and
        // then each folder would be walked again below.
        let root_selection = if executables::has_direct_executable(root) {
            executables::select_executable(root)
        } else {
            executables::ExecutableSelection::None
        };
        if let Some(first) = root_selection.first()
            && first.path.parent() == Some(root)
            && let Some(game) = game_from_folder(root, &root_selection)
        {
            report.games.push(game);
            continue;
        }

        folders.sort();
        for folder in folders {
            let selection = executables::select_executable(&folder);
            if selection.first().is_none() {
                report
                    .warnings
                    .push(format!("no executable found in {}", folder.display()));
                continue;
            }
            if let Some(game) = game_from_folder(&folder, &selection) {
                report.games.push(game);
            }
        }
    }
    report.games = super::dedupe(report.games);
    report
}

fn game_from_folder(root: &Path, selection: &ExecutableSelection) -> Option<Game> {
    let folder_name = root.file_name().and_then(|name| name.to_str())?;
    let best = selection.first();
    let (name, name_source) = display_name_for(folder_name, best);
    let name = name.filter(|name| !name.is_empty())?;
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut game = Game::new(game_id(&root), name, Source::Local, LaunchMode::Umu);
    game.meta
        .insert(meta::ROOT.into(), Value::String(root.display().to_string()));
    game.meta.insert(
        meta::NAME_SOURCE.into(),
        Value::String(name_source.to_string()),
    );

    match selection {
        ExecutableSelection::Unique(exe) => apply_executable(&mut game, &root, exe),
        ExecutableSelection::Ambiguous(candidates) => {
            // Store the candidates for the UI prompt and do not pick one.
            game.working_dir = Some(root.clone());
            game.meta
                .insert(meta::NEEDS_EXE_CHOICE.into(), Value::Bool(true));
            game.meta.insert(
                meta::EXE_CANDIDATES.into(),
                Value::Array(
                    candidates
                        .iter()
                        .map(|candidate| candidate_to_json(candidate, &root))
                        .collect(),
                ),
            );
        }
        ExecutableSelection::None => {
            game.working_dir = Some(root.clone());
        }
    }
    Some(game)
}

/// Applies a chosen executable and refreshes launch mode, platform and fix
/// detection. Also used by the UI after the user resolves an ambiguous scan.
pub fn apply_executable(game: &mut Game, root: &Path, exe: &ExecutableCandidate) {
    game.executable = Some(exe.path.clone());
    game.working_dir = Some(exe.path.parent().unwrap_or(root).to_path_buf());
    game.launch_mode = match exe.kind {
        ExecutableKind::Windows => LaunchMode::Umu,
        ExecutableKind::Linux => LaunchMode::Native,
    };
    game.meta.insert(
        meta::PLATFORM.into(),
        Value::String(exe.kind.platform().to_string()),
    );
    game.meta.remove(meta::NEEDS_EXE_CHOICE);
    game.meta.remove(meta::EXE_CANDIDATES);

    if exe.kind == ExecutableKind::Linux {
        // A native build has no Proton prefix and no Windows online fix.
        game.prefix = None;
        game.proton = None;
        game.winetricks_verbs = None;
        game.online_fix = false;
        game.overrides.clear();
        game.meta.remove(meta::FIX_DLLS);
        game.meta.remove(meta::FIX_MARKERS);
        game.meta.remove(meta::FIX_DIR);
        game.meta.remove("onlinefix_app_id");
        return;
    }

    let fix = fixes::detect(exe.path.parent().unwrap_or(root), Some(root));
    game.online_fix = fix.detected;
    if fix.detected {
        if let Some(appid) = fix.app_id {
            game.app_id = Some(appid.clone());
            game.meta
                .insert("onlinefix_app_id".into(), Value::String(appid));
        }
        game.meta.insert(
            meta::FIX_DLLS.into(),
            serde_json::to_value(&fix.dlls).unwrap_or_default(),
        );
        game.meta.insert(
            meta::FIX_MARKERS.into(),
            serde_json::to_value(&fix.markers).unwrap_or_default(),
        );
        if let Some(dir) = fix.fix_dir {
            game.meta.insert(
                meta::FIX_DIR.into(),
                Value::String(dir.display().to_string()),
            );
        }
    } else {
        let overrides = fixes::overrides_for(exe.path.parent().unwrap_or(root), Some(root));
        if !overrides.is_empty() {
            game.overrides = overrides;
        }
    }
}

/// Reads executable candidates stored by an ambiguous local scan.
pub fn candidates_from_meta(game: &Game) -> Vec<ExecutableCandidate> {
    game.meta
        .get(meta::EXE_CANDIDATES)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let path = PathBuf::from(item["path"].as_str()?);
                    let kind = match item["kind"].as_str() {
                        Some("linux") => ExecutableKind::Linux,
                        _ => ExecutableKind::Windows,
                    };
                    Some(ExecutableCandidate {
                        path,
                        size: item["size"].as_u64().unwrap_or(0),
                        score: item["score"].as_i64().unwrap_or(0),
                        kind,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn needs_executable_choice(game: &Game) -> bool {
    game.meta
        .get(meta::NEEDS_EXE_CHOICE)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn candidate_to_json(candidate: &ExecutableCandidate, root: &Path) -> Value {
    json!({
        "path": candidate.path.display().to_string(),
        "relative": candidate.relative_to(root),
        "size": candidate.size,
        "score": candidate.score,
        "kind": candidate.kind.platform(),
    })
}

/// Chooses a readable display name and records where it came from.
fn display_name_for(
    folder_name: &str,
    best: Option<&ExecutableCandidate>,
) -> (Option<String>, &'static str) {
    let folder = prettify_name(folder_name);
    let normalized_folder = executables::normalized_name(&folder);
    let generic = normalized_folder.is_empty()
        || normalized_folder.chars().all(|ch| ch.is_ascii_digit())
        || GENERIC_FOLDERS.contains(&normalized_folder.as_str());
    if !generic {
        return (Some(folder), "folder");
    }
    if let Some(stem) = best.and_then(|candidate| candidate.path.file_stem())
        && let Some(name) = humanize_executable(stem.to_string_lossy().as_ref())
    {
        return (Some(name), "executable");
    }
    (Some(folder), "folder")
}

/// Turns a technical executable stem into a readable provisional title.
fn humanize_executable(stem: &str) -> Option<String> {
    let lower = stem.to_ascii_lowercase();
    if GENERIC_FOLDERS.contains(&executables::normalized_name(&lower).as_str()) {
        return None;
    }
    // Split separators and simple CamelCase names ("SomeGame" -> "Some",
    // "Game"), then drop technical tokens such as Win64 or Shipping.
    let mut words: Vec<String> = Vec::new();
    for part in stem.split(['_', '.', '-', ' ']) {
        let mut word = String::new();
        let mut previous_lower = false;
        for ch in part.chars() {
            if ch.is_ascii_uppercase() && previous_lower && !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            previous_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
            word.push(ch);
        }
        if !word.is_empty() {
            words.push(word);
        }
    }
    words.retain(|word| {
        let lower = word.to_ascii_lowercase();
        !UNINFORMATIVE_EXE_WORDS.contains(&lower.as_str())
    });
    let cleaned = prettify_name(&words.join(" "));
    let normalized = cleaned
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    if normalized.len() < 3
        || GENERIC_FOLDERS.contains(&normalized.as_str())
        || normalized.chars().all(|ch| ch.is_ascii_digit())
    {
        None
    } else {
        Some(cleaned)
    }
}

/// Cheap fingerprint of the configured game folders: the roots, their direct
/// children and the names directly inside those children. A background
/// watcher compares it periodically, so a game copied into a folder is
/// noticed even on filesystems where filesystem events never arrive. This
/// only lists two directory levels; it never walks a game tree.
pub fn folder_signature(roots: &[PathBuf]) -> u64 {
    let mut hash = crate::util::fnv1a_seed();
    let mut update = |bytes: &[u8]| {
        hash = crate::util::fnv1a_update(hash, bytes);
    };
    for root in roots {
        update(b"root\0");
        update(root.display().to_string().as_bytes());
        update(b"\n");
        let Ok(entries) = fs::read_dir(root) else {
            update(b"missing\n");
            continue;
        };
        // `file_type` comes from the directory entry itself, so listing a
        // folder costs no extra stat per child.
        let mut children: Vec<(String, bool, PathBuf)> = entries
            .flatten()
            .map(|entry| {
                let file_type = entry.file_type().ok();
                let is_dir = file_type.as_ref().is_some_and(|kind| {
                    kind.is_dir() || (kind.is_symlink() && entry.path().is_dir())
                });
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    is_dir,
                    entry.path(),
                )
            })
            .collect();
        children.sort();
        for (name, is_dir, path) in children {
            update(if is_dir { b"d " } else { b"f " });
            update(name.as_bytes());
            update(b"\n");
            if is_dir && let Ok(inner) = fs::read_dir(&path) {
                let mut names: Vec<String> = inner
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect();
                names.sort();
                for name in names {
                    update(b"  ");
                    update(name.as_bytes());
                    update(b"\n");
                }
            }
        }
    }
    hash
}

/// Whether the folders on disk still match the imported local games: a new
/// direct child folder under a configured root, or a known game folder that
/// vanished. Used at startup so games added while the launcher was closed
/// are picked up without a manual rescan, while the common case (nothing
/// changed) costs only listing the configured roots.
pub fn local_layout_changed(roots: &[PathBuf], games: &[Game]) -> bool {
    // Stored roots are canonical (the importer canonicalizes), so only the
    // few configured roots are resolved here; listing a canonical root
    // yields canonical child paths without per-game `realpath` calls.
    let known: HashSet<PathBuf> = games
        .iter()
        .filter(|game| game.source == Source::Local)
        .filter_map(|game| game.meta_path(meta::ROOT))
        .collect();
    for root in roots {
        let canonical_root = root.canonicalize().unwrap_or_else(|_| root.clone());
        // The root itself is a game folder: its children are game internals.
        if known.contains(root) || known.contains(&canonical_root) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&canonical_root) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_dir() && !file_type.is_symlink() {
                continue;
            }
            let mut child = entry.path();
            if file_type.is_symlink() {
                child = child.canonicalize().unwrap_or(child);
                if !child.is_dir() {
                    continue;
                }
            }
            if !known.contains(&child) {
                return true;
            }
        }
        for game_root in &known {
            let parent = game_root.parent();
            if (parent == Some(root.as_path()) || parent == Some(canonical_root.as_path()))
                && !game_root.is_dir()
            {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_game(dir: &Path, name: &str) {
        let root = dir.join(name);
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::write(root.join("bin/game.exe"), vec![0u8; 100_000]).unwrap();
        fs::write(root.join("uninstall.exe"), vec![0u8; 100]).unwrap();
    }

    #[test]
    fn scans_child_folders_and_picks_main_exe() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("games");
        make_game(&root, "My_Game");
        let report = import(std::slice::from_ref(&root));
        assert_eq!(report.games.len(), 1);
        let game = &report.games[0];
        assert_eq!(game.name, "My Game");
        assert!(
            game.executable
                .as_ref()
                .unwrap()
                .ends_with("My_Game/bin/game.exe")
        );
        assert_eq!(game.launch_mode, LaunchMode::Umu);
    }

    #[test]
    fn ids_are_stable_and_unique_per_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("games");
        make_game(&root, "One");
        make_game(&root, "Two");
        let first = import(std::slice::from_ref(&root));
        let second = import(std::slice::from_ref(&root));
        assert_eq!(first.games.len(), 2);
        assert_eq!(
            first.games[0].id,
            second
                .games
                .iter()
                .find(|g| g.name == first.games[0].name)
                .unwrap()
                .id
        );
        assert_ne!(first.games[0].id, first.games[1].id);
    }

    #[test]
    fn detects_online_fix_in_local_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("games/Fixed Game");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("Fixed Game.exe"), b"x").unwrap();
        fs::write(root.join("OnlineFix64.dll"), b"x").unwrap();
        let report = import(&[dir.path().join("games")]);
        assert_eq!(report.games.len(), 1);
        assert!(report.games[0].online_fix);
        assert!(report.games[0].meta.contains_key(meta::FIX_DLLS));
    }

    #[test]
    fn ambiguous_folder_is_imported_without_guessing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("games");
        let game_dir = root.join("Some Game");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("Some Game.exe"), vec![0u8; 2_000_000]).unwrap();
        fs::write(
            game_dir.join("Some Game Launcher.exe"),
            vec![0u8; 1_900_000],
        )
        .unwrap();
        let report = import(std::slice::from_ref(&root));
        let game = &report.games[0];
        assert!(game.executable.is_none());
        assert!(needs_executable_choice(game));
        assert!(candidates_from_meta(game).len() >= 2);

        let candidates = candidates_from_meta(game);
        let root = game.meta_path(meta::ROOT).unwrap();
        let mut fixed = game.clone();
        apply_executable(&mut fixed, &root, &candidates[0]);
        assert!(fixed.executable.is_some());
        assert!(!needs_executable_choice(&fixed));
        assert_eq!(fixed.launch_mode, LaunchMode::Umu);
    }

    #[test]
    fn folder_signature_tracks_direct_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("games");
        make_game(&root, "One");
        let roots = vec![root.clone()];
        let signature = folder_signature(&roots);
        assert_eq!(signature, folder_signature(&roots));

        // A file appearing inside an existing game folder changes it.
        fs::write(root.join("One/late.exe"), b"x").unwrap();
        assert_ne!(signature, folder_signature(&roots));

        // And so does a brand-new game folder.
        let changed = folder_signature(&roots);
        make_game(&root, "Two");
        assert_ne!(changed, folder_signature(&roots));
    }

    #[test]
    fn layout_changed_detects_new_and_vanished_game_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("games");
        make_game(&root, "One");
        let roots = vec![root.clone()];
        let report = import(&roots);
        assert!(!local_layout_changed(&roots, &report.games));

        // A folder that is not an imported game yet: scan needed.
        let extra = root.join("Not imported yet");
        fs::create_dir_all(&extra).unwrap();
        assert!(local_layout_changed(&roots, &report.games));
        fs::remove_dir_all(&extra).unwrap();
        assert!(!local_layout_changed(&roots, &report.games));

        // A known game folder vanished: scan needed to prune it.
        fs::remove_dir_all(root.join("One")).unwrap();
        assert!(local_layout_changed(&roots, &report.games));
    }

    #[test]
    fn layout_changed_ignores_a_root_that_is_itself_a_game() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("single-game");
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::write(root.join("Game.exe"), vec![0u8; 100_000]).unwrap();
        fs::write(root.join("bin/helper.exe"), vec![0u8; 100_000]).unwrap();
        let roots = vec![root.clone()];
        let report = import(&roots);
        assert_eq!(report.games.len(), 1);
        // `bin` is game internals, not an unimported game.
        assert!(!local_layout_changed(&roots, &report.games));
    }

    #[test]
    fn generic_folder_uses_readable_executable_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("games");
        let game_dir = root.join("Game");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(
            game_dir.join("SomeGame-Win64-Shipping.exe"),
            vec![0u8; 2_000_000],
        )
        .unwrap();
        let report = import(std::slice::from_ref(&root));
        assert_eq!(report.games.len(), 1);
        // `-Win64-Shipping` is stripped; the meaningful part is used as a
        // provisional title instead of the generic folder name.
        assert_eq!(report.games[0].name, "Some Game");
        assert_eq!(
            report.games[0]
                .meta
                .get(meta::NAME_SOURCE)
                .and_then(Value::as_str),
            Some("executable")
        );
    }
}
