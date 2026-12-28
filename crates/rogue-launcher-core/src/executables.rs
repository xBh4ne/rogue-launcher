// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;
use std::path::{Path, PathBuf};

/// Directories that never contain the game's main executable.
const JUNK_DIRS: &[&str] = &[
    "_commonredist",
    "commonredist",
    "redist",
    "redistributables",
    "installers",
    "directx",
    "directx9",
    "dxsetup",
    "dotnet",
    "support",
    "easyanticheat",
    "battleye",
    "vcredist",
    "crashhandler",
    "unitycrashhandler",
    "node_modules",
    "__pycache__",
    "steamapps",
];

/// Folder names that are part of a game layout, not games themselves.
const STRUCTURAL_DIRS: &[&str] = &[
    "bin",
    "bin32",
    "bin64",
    "binaries",
    "win32",
    "win64",
    "x86",
    "x64",
    "engine",
    "content",
    "data",
    "assets",
    "redist",
    "support",
    "easyanticheat",
    "battleye",
    "lib",
    "lib64",
    "lib32",
];

/// File names that are never the game the user wants to launch.
const JUNK_EXE_PREFIXES: &[&str] = &[
    "unins",
    "uninstall",
    "vcredist",
    "vc_redist",
    "dxsetup",
    "dxwebsetup",
    "dotnet",
    "oalinst",
    "ue4prereq",
    "ue5prereq",
    "unitycrashhandler",
    "crashreport",
    "crashpad_handler",
    "setup",
    "install",
    "7za",
    "ffmpeg",
    "python",
    "pythonw",
];

/// Maximum entries inspected per game. The walk visits files in each directory
/// before descending into its subdirectories, so a huge asset tree cannot hide
/// an executable sitting next to it.
const WALK_BUDGET: usize = 20_000;

/// Exact technical names that are not game entry points even when they are the
/// only executable in a folder.
const JUNK_EXE_NAMES: &[&str] = &[
    "config",
    "settings",
    "options",
    "updater",
    "update",
    "crashreport",
    "crashhandler",
    "steam",
    "steamwebhelper",
    "helper",
    "benchmark",
    "editor",
    "server",
];

/// Technical words that make an executable a poor display-name source and a
/// weaker launch candidate. They are penalties, not hard filters: some games
/// genuinely use `Launcher.exe` as their entry point.
const TECHNICAL_WORDS: &[&str] = &[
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
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutableKind {
    Windows,
    Linux,
}

impl ExecutableKind {
    pub fn label(self) -> &'static str {
        match self {
            ExecutableKind::Windows => "Windows (.exe)",
            ExecutableKind::Linux => "Linux (native)",
        }
    }

    pub fn platform(self) -> &'static str {
        match self {
            ExecutableKind::Windows => "windows",
            ExecutableKind::Linux => "linux",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExecutableCandidate {
    pub path: PathBuf,
    pub size: u64,
    pub score: i64,
    pub kind: ExecutableKind,
}

impl ExecutableCandidate {
    pub fn display_name(&self) -> String {
        self.path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("executable")
            .to_string()
    }

    pub fn relative_to(&self, root: &Path) -> String {
        self.path
            .strip_prefix(root)
            .unwrap_or(&self.path)
            .display()
            .to_string()
    }
}

/// Finds likely game executables below `root`.
///
/// Windows `.exe` files are ranked above Linux ELF binaries. Installers,
/// crash handlers and redistributables are filtered out.
pub fn find_executables(root: &Path) -> Vec<ExecutableCandidate> {
    let mut candidates = Vec::new();
    let folder_name = normalized_name(
        root.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default(),
    );
    let mut budget = WALK_BUDGET;
    walk(root, 0, 4, &folder_name, &mut candidates, &mut budget);
    candidates.sort_by(|a, b| b.score.cmp(&a.score).then(b.size.cmp(&a.size)));
    candidates.truncate(50);
    candidates
}

pub fn best_executable(root: &Path) -> Option<ExecutableCandidate> {
    find_executables(root).into_iter().next()
}

/// Whether any plausible game executable sits directly inside `root`.
/// Cheap probe used by the local importer: a library root with no direct
/// executable cannot itself be a game, so the full recursive walk (which
/// would re-walk every game folder right after) can be skipped entirely.
pub fn has_direct_executable(root: &Path) -> bool {
    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry.file_type().is_ok_and(|kind| kind.is_file())
            && classify(&entry.path()).is_some()
            && !is_junk_executable(&entry.path())
    })
}

/// Result of scanning a folder for the game executable.
#[derive(Debug, Clone)]
pub enum ExecutableSelection {
    /// One candidate is clearly the best choice.
    Unique(ExecutableCandidate),
    /// Several plausible candidates remain; the user must choose.
    Ambiguous(Vec<ExecutableCandidate>),
    /// No usable executable was found.
    None,
}

impl ExecutableSelection {
    pub fn first(&self) -> Option<&ExecutableCandidate> {
        match self {
            ExecutableSelection::Unique(candidate) => Some(candidate),
            ExecutableSelection::Ambiguous(candidates) => candidates.first(),
            ExecutableSelection::None => None,
        }
    }

    pub fn candidates(&self) -> Vec<ExecutableCandidate> {
        match self {
            ExecutableSelection::Unique(candidate) => vec![candidate.clone()],
            ExecutableSelection::Ambiguous(candidates) => candidates.clone(),
            ExecutableSelection::None => Vec::new(),
        }
    }
}

/// Best native Linux candidate when the folder also contains a Windows exe.
fn preferred_native(
    candidates: &[ExecutableCandidate],
    folder: &str,
) -> Option<ExecutableCandidate> {
    if folder.is_empty() || !candidates.iter().any(|c| c.kind == ExecutableKind::Windows) {
        return None;
    }
    candidates
        .iter()
        .filter(|c| c.kind == ExecutableKind::Linux && c.score > 0)
        .filter(|c| {
            let stem = normalized_name(
                c.path
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default(),
            );
            stem == folder || stem.contains(folder) || folder.contains(&stem)
        })
        .max_by_key(|c| c.score)
        .cloned()
}

/// Picks the executable when the choice is unambiguous, otherwise returns the
/// plausible candidates so the UI can ask the user. The first executable in a
/// folder is never selected blindly.
pub fn select_executable(root: &Path) -> ExecutableSelection {
    let all = find_executables(root);
    let folder = normalized_name(
        root.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default(),
    );
    // A dual build must launch the native Linux binary, not its .exe. Only a
    // native candidate named after the game counts, so a helper ELF cannot
    // steal the game from the real Windows executable.
    if let Some(native) = preferred_native(&all, &folder) {
        return ExecutableSelection::Unique(native);
    }
    // Photon Launcher online-fix releases store their server selector in
    // Launcher.exe (next to OnlineFix.json/launch_data.of*); that is the game
    // entry point, not the inner exe it eventually starts.
    if let Some(launcher) = all
        .iter()
        .find(|candidate| crate::fixes::is_photon_launcher(&candidate.path))
    {
        return ExecutableSelection::Unique(launcher.clone());
    }
    let mut candidates: Vec<ExecutableCandidate> = all
        .into_iter()
        .filter(|candidate| candidate.score > 0)
        .take(8)
        .collect();
    if candidates.is_empty() {
        return ExecutableSelection::None;
    }
    if candidates.len() == 1 {
        return ExecutableSelection::Unique(candidates.remove(0));
    }
    let top = &candidates[0];
    let second = &candidates[1];
    let top_stem = normalized_name(
        top.path
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or_default(),
    );
    let second_stem = normalized_name(
        second
            .path
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or_default(),
    );
    let top_matches = !folder.is_empty()
        && (top_stem == folder || top_stem.contains(&folder) || folder.contains(&top_stem));
    let second_matches = !folder.is_empty()
        && (second_stem == folder
            || second_stem.contains(&folder)
            || folder.contains(&second_stem));
    if top_matches && !second_matches && top.score >= second.score + 40 {
        return ExecutableSelection::Unique(candidates.remove(0));
    }
    if top.score >= second.score + 300 {
        return ExecutableSelection::Unique(candidates.remove(0));
    }
    ExecutableSelection::Ambiguous(candidates)
}

/// Lowercase alphanumeric name used for fuzzy comparisons.
pub fn normalized_name(value: &str) -> String {
    value
        .to_ascii_lowercase()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("")
}

pub fn is_structural_dir(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    STRUCTURAL_DIRS.contains(&lower.as_str())
}

pub fn is_junk_dir(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with('.') || JUNK_DIRS.iter().any(|junk| lower.contains(junk))
}

fn walk(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    folder_name: &str,
    out: &mut Vec<ExecutableCandidate>,
    budget: &mut usize,
) {
    if depth > max_depth || *budget == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_file() {
            files.push(entry);
        } else if file_type.is_dir() {
            dirs.push(entry);
        }
    }
    // Check the executables of this directory before descending. Large asset
    // folders can contain thousands of files and must not consume the walk
    // budget before the actual game executable is seen.
    for entry in files {
        let path = entry.path();
        let Some(kind) = classify(&path) else {
            continue;
        };
        if is_junk_executable(&path) {
            continue;
        }
        let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
        out.push(ExecutableCandidate {
            path: path.clone(),
            size,
            score: score(&path, size, depth, folder_name, kind),
            kind,
        });
    }
    for entry in dirs {
        if *budget == 0 {
            return;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if is_junk_dir(&name) {
            continue;
        }
        walk(
            &entry.path(),
            depth + 1,
            max_depth,
            folder_name,
            out,
            budget,
        );
    }
}

fn classify(path: &Path) -> Option<ExecutableKind> {
    let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
    if name.ends_with(".exe") {
        return Some(ExecutableKind::Windows);
    }
    if name.ends_with(".so") || name.contains(".so.") || name.ends_with(".dll") {
        return None;
    }
    if path
        .parent()
        .and_then(|parent| parent.file_name())
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            matches!(
                name.to_ascii_lowercase().as_str(),
                "lib" | "lib64" | "lib32"
            )
        })
    {
        return None;
    }
    if !crate::util::is_executable(path) {
        return None;
    }
    let mut header = [0u8; 4];
    use std::io::Read;
    let mut file = fs::File::open(path).ok()?;
    file.read_exact(&mut header).ok()?;
    (header == *b"\x7fELF").then_some(ExecutableKind::Linux)
}

fn is_junk_executable(path: &Path) -> bool {
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    JUNK_EXE_NAMES.contains(&stem.as_str())
        || JUNK_EXE_PREFIXES
            .iter()
            .any(|prefix| stem.starts_with(prefix))
}

fn score(path: &Path, size: u64, depth: usize, folder_name: &str, kind: ExecutableKind) -> i64 {
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let stem_norm = normalized_name(&stem);
    let mut score = ((size as f64 + 1.0).ln() * 25.0) as i64;
    if !folder_name.is_empty() && stem_norm == folder_name {
        score += 320;
    } else if !folder_name.is_empty()
        && (stem_norm.contains(folder_name) || folder_name.contains(&stem_norm))
    {
        score += 140;
    }
    if matches!(stem.as_str(), "game" | "client" | "start" | "run") {
        score += 40;
    }
    if stem.contains("shipping") {
        score += 15;
    }
    if stem.contains("win64") || stem.contains("win32") || stem.contains("x64") {
        score += 5;
    }
    for word in TECHNICAL_WORDS {
        if stem.contains(word) {
            score -= if matches!(*word, "server" | "dedicated" | "anticheat" | "battleye") {
                140
            } else if matches!(*word, "crash" | "report" | "handler" | "helper") {
                200
            } else if *word == "launcher" {
                70
            } else {
                110
            };
        }
    }
    score += match kind {
        ExecutableKind::Windows => 25,
        ExecutableKind::Linux => 0,
    };
    score -= depth as i64 * 20;
    score
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steamworld_titles_are_not_steam_tools() {
        assert!(!is_junk_executable(Path::new("/games/SteamWorld Dig.exe")));
        assert!(!is_junk_executable(Path::new(
            "/games/SteamWorld Heist.exe"
        )));
        assert!(is_junk_executable(Path::new("/games/steam.exe")));
        assert!(is_junk_executable(Path::new("/games/steamwebhelper.exe")));
    }

    #[test]
    fn finds_main_exe_and_skips_redist() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("Among Us");
        fs::create_dir_all(game.join("_CommonRedist/DirectX")).unwrap();
        fs::write(game.join("Among Us.exe"), vec![0u8; 2_000_000]).unwrap();
        fs::write(game.join("UnityCrashHandler64.exe"), vec![0u8; 500_000]).unwrap();
        fs::write(
            game.join("_CommonRedist/DirectX/dxsetup.exe"),
            vec![0u8; 100],
        )
        .unwrap();
        let candidates = find_executables(&game);
        assert_eq!(
            candidates[0].path.file_name().unwrap().to_str().unwrap(),
            "Among Us.exe"
        );
        assert_eq!(candidates[0].kind, ExecutableKind::Windows);
    }

    #[test]
    fn large_asset_tree_does_not_hide_root_executable() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("Grand Theft Auto IV");
        let assets = game.join("common");
        fs::create_dir_all(&assets).unwrap();
        fs::write(game.join("GTAIV.exe"), vec![0u8; 2_000_000]).unwrap();
        for index in 0..4_100 {
            fs::write(assets.join(format!("asset{index}.dat")), b"").unwrap();
        }
        let candidates = find_executables(&game);
        assert!(candidates.iter().any(|candidate| {
            candidate
                .path
                .file_name()
                .is_some_and(|name| name == std::ffi::OsStr::new("GTAIV.exe"))
        }));
    }

    #[test]
    fn dual_build_prefers_the_native_linux_binary() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("Dual Game");
        fs::create_dir_all(game.join("BinLinux")).unwrap();
        fs::create_dir_all(game.join("Bin64")).unwrap();
        let exe = game.join("Bin64/Dual Game.x64.exe");
        fs::write(&exe, vec![0u8; 4_000_000]).unwrap();
        let native = game.join("BinLinux/Dual Game.x64");
        fs::write(&native, b"\x7fELF\x02\x01\x01\x00").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&native, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let selection = select_executable(&game);
        let chosen = selection.first().expect("a candidate");
        assert_eq!(chosen.kind, ExecutableKind::Linux);
        assert_eq!(chosen.path, native);
    }

    #[test]
    fn finds_native_elf() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("Native Game");
        fs::create_dir_all(&game).unwrap();
        let binary = game.join("native-game");
        fs::write(&binary, b"\x7fELF\x02\x01\x01\x00").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let candidates = find_executables(&game);
        assert_eq!(candidates[0].kind, ExecutableKind::Linux);
    }

    #[test]
    fn skips_redist_directories_at_any_depth() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("Game");
        fs::create_dir_all(game.join("_CommonRedist/DirectX")).unwrap();
        fs::write(game.join("Game.exe"), vec![0u8; 1000]).unwrap();
        fs::write(game.join("_CommonRedist/DirectX/dxsetup.exe"), b"x").unwrap();
        let candidates = find_executables(&game);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].display_name(), "Game.exe");
    }

    #[test]
    fn photon_launcher_is_selected_over_the_inner_game_exe() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("Crime Simulator");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join("Crime Simulator.exe"), vec![0u8; 2_000_000]).unwrap();
        fs::write(game.join("Launcher.exe"), vec![0u8; 1_000_000]).unwrap();
        fs::write(
            game.join("OnlineFix.json"),
            br#"{"exe":"Crime Simulator.exe"}"#,
        )
        .unwrap();
        match select_executable(&game) {
            ExecutableSelection::Unique(candidate) => {
                assert_eq!(candidate.display_name(), "Launcher.exe");
            }
            other => panic!("expected Launcher.exe, got {other:?}"),
        }
    }

    #[test]
    fn ambiguous_when_two_plausible_executables_exist() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("Some Game");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join("Some Game.exe"), vec![0u8; 2_000_000]).unwrap();
        fs::write(game.join("Some Game Launcher.exe"), vec![0u8; 1_900_000]).unwrap();
        fs::write(game.join("Updater.exe"), vec![0u8; 100]).unwrap();
        match select_executable(&game) {
            ExecutableSelection::Ambiguous(candidates) => {
                assert!(candidates.len() >= 2);
                assert!(
                    candidates
                        .iter()
                        .any(|c| c.display_name() == "Some Game.exe")
                );
            }
            other => panic!("expected ambiguity, got {other:?}"),
        }
    }

    #[test]
    fn picks_clear_main_executable_with_helpers_present() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("Some Game");
        fs::create_dir_all(game.join("bin")).unwrap();
        fs::write(game.join("Some Game.exe"), vec![0u8; 2_000_000]).unwrap();
        fs::write(game.join("config.exe"), vec![0u8; 500_000]).unwrap();
        fs::write(game.join("CrashReporter.exe"), vec![0u8; 500_000]).unwrap();
        match select_executable(&game) {
            ExecutableSelection::Unique(candidate) => {
                assert_eq!(candidate.display_name(), "Some Game.exe");
            }
            other => panic!("expected a unique executable, got {other:?}"),
        }
    }
}
