// SPDX-License-Identifier: GPL-3.0-or-later

//! Detection of online-fix.me style patches.
//!
//! Online-fix releases drop a set of native DLLs next to the game executable
//! and require Wine to load them instead of its builtins. The reference
//! implementation is <https://github.com/ZzEdovec/onlinefix-linux>: it scans
//! the fix directory, reads `dlllist.txt`/`winmm.txt` and builds
//! `WINEDLLOVERRIDES`. This module ports that behaviour to Rust.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const MAX_FILES: usize = 4000;
const MAX_DEPTH: usize = 2;
/// MIT-licensed fallback used by Photon Launcher online-fix releases when the
/// game itself does not ship `Newtonsoft.Json.dll` in a findable folder.
const NEWTONSOFT_FALLBACK: &[u8] =
    include_bytes!("../../../third_party/newtonsoft-json/Newtonsoft.Json.dll");

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OnlineFixInfo {
    /// At least one online-fix/steamfix marker was found.
    pub detected: bool,
    /// Real Steam appid from `steamfix.ini`/`steam_appid.txt`.
    pub app_id: Option<String>,
    /// Fake/emulated appid (usually 480, Spacewar) when present.
    pub fake_app_id: Option<String>,
    /// Prebuilt `WINEDLLOVERRIDES` fragment, empty when nothing is needed.
    pub overrides: String,
    /// DLL file names that will be overridden.
    pub dlls: Vec<String>,
    /// Files that identified the fix.
    pub markers: Vec<String>,
    pub fix_dir: Option<PathBuf>,
    /// The ini file holding RealAppId/FakeAppId, if any.
    pub ini_path: Option<PathBuf>,
    /// Executable of a Photon Launcher online-fix (`OnlineFix.json` or
    /// `launch_data.of*` next to `Launcher.exe`), needed to select a server.
    pub photon_launcher: Option<PathBuf>,
}

#[derive(Debug, Clone)]
struct FoundFile {
    path: PathBuf,
    name: String,
}

/// Scans the executable directory and, optionally, the game root for fix files.
pub fn detect(exe_dir: &Path, game_root: Option<&Path>) -> OnlineFixInfo {
    let mut files = Vec::new();
    let mut budget = MAX_FILES;
    collect_dir(exe_dir, 0, &mut files, &mut budget);
    if let Some(root) = game_root
        && root != exe_dir
    {
        collect_dir(root, 0, &mut files, &mut budget);
    }

    let names: BTreeSet<&str> = files.iter().map(|file| file.name.as_str()).collect();
    let has_steam_api = names.iter().any(|name| name.starts_with("steam_api"));

    let mut markers = Vec::new();
    let mut fix_dir = None;
    for file in &files {
        if is_marker(&file.name, has_steam_api) {
            markers.push(file.name.clone());
            if fix_dir.is_none() {
                fix_dir = file.path.parent().map(Path::to_path_buf);
            }
        }
    }
    let detected = !markers.is_empty();

    let mut dlls: BTreeSet<String> = BTreeSet::new();
    for file in &files {
        if !file.name.ends_with(".dll") {
            continue;
        }
        let keep = if detected {
            is_fix_dll(&file.name)
        } else {
            is_proxy_dll(&file.name)
        };
        if keep {
            dlls.insert(file.name.clone());
        }
    }

    // Some releases list additional DLLs in a plain text file.
    for file in &files {
        if (file.name == "dlllist.txt" || file.name == "winmm.txt")
            && let Ok(text) = fs::read_to_string(&file.path)
        {
            for line in text.lines() {
                let line = line.trim().replace('\\', "/");
                if !line.to_ascii_lowercase().ends_with(".dll") {
                    continue;
                }
                let name = line.rsplit('/').next().unwrap_or(&line);
                if !name.is_empty() {
                    dlls.insert(name.to_ascii_lowercase());
                }
            }
        }
    }

    let (app_id, fake_app_id, ini_path) = parse_app_ids(&files, exe_dir);
    let overrides = build_overrides(dlls.iter().map(String::as_str));
    let photon_launcher = files
        .iter()
        .find(|file| is_photon_launcher(&file.path))
        .map(|file| file.path.clone());

    OnlineFixInfo {
        detected,
        app_id,
        fake_app_id,
        overrides,
        dlls: dlls.into_iter().collect(),
        markers,
        fix_dir,
        ini_path,
        photon_launcher,
    }
}

/// True for an online-fix Photon Launcher (`Launcher.exe` next to
/// `OnlineFix.json` or `launch_data.of*`). These launches need
/// `Newtonsoft.Json.dll` beside the executable to resolve before the
/// launcher's embedded assembly resolver runs under Wine-Mono.
pub fn is_photon_launcher(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if !name.eq_ignore_ascii_case("launcher.exe") {
        return false;
    }
    let Some(dir) = path.parent() else {
        return false;
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        if !entry
            .file_type()
            .map(|kind| kind.is_file())
            .unwrap_or(false)
        {
            return false;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        name == "onlinefix.json" || name.starts_with("launch_data.of")
    })
}

fn find_file_named(
    dir: &Path,
    lowercase_name: &str,
    depth: usize,
    budget: &mut usize,
) -> Option<PathBuf> {
    if depth > 4 || *budget == 0 {
        return None;
    }
    let mut dirs = Vec::new();
    let entries = fs::read_dir(dir).ok()?;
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
            if entry
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case(lowercase_name)
            {
                return Some(entry.path());
            }
        } else if file_type.is_dir() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !name.starts_with('.') && !crate::executables::is_junk_dir(&name) {
                dirs.push(entry.path());
            }
        }
    }
    for dir in dirs {
        if let Some(found) = find_file_named(&dir, lowercase_name, depth + 1, budget) {
            return Some(found);
        }
    }
    None
}

/// Ensures a Photon Launcher release can start under Wine-Mono by placing
/// `Newtonsoft.Json.dll` next to `Launcher.exe`. The game's own managed copy is
/// preferred; the bundled MIT fallback covers releases that do not ship one.
/// Returns true when the DLL was written.
pub fn ensure_photon_launcher_runtime(info: &OnlineFixInfo) -> Result<bool, String> {
    let Some(launcher) = &info.photon_launcher else {
        return Ok(false);
    };
    let Some(dir) = launcher.parent() else {
        return Ok(false);
    };
    let target = dir.join("Newtonsoft.Json.dll");
    if target.is_file() {
        return Ok(false);
    }
    let mut budget = 4000;
    let bytes = match find_file_named(dir, "newtonsoft.json.dll", 0, &mut budget) {
        Some(source) => fs::read(&source)
            .map_err(|error| format!("could not read {}: {error}", source.display()))?,
        None => NEWTONSOFT_FALLBACK.to_vec(),
    };
    crate::fsutil::write_atomic(&target, &bytes, false)
        .map_err(|error| format!("could not write {}: {error}", target.display()))?;
    tracing::info!(
        "installed Newtonsoft.Json.dll for Photon Launcher in {}",
        dir.display()
    );
    Ok(true)
}

/// Convenience helper for launch time: only the override fragment is needed.
pub fn overrides_for(exe_dir: &Path, game_root: Option<&Path>) -> String {
    detect(exe_dir, game_root).overrides
}

fn collect_dir(dir: &Path, depth: usize, out: &mut Vec<FoundFile>, budget: &mut usize) {
    if depth > MAX_DEPTH || *budget == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let path = entry.path();
        if file_type.is_dir() {
            if depth > 0 && crate::executables::is_junk_dir(&name) {
                continue;
            }
            collect_dir(&path, depth + 1, out, budget);
        } else if file_type.is_file() {
            out.push(FoundFile { path, name });
        }
    }
}

fn is_marker(name: &str, has_steam_api: bool) -> bool {
    if name == "winmm.txt" || name == "dlllist.txt" || name.starts_with("launch_data.of") {
        return true;
    }
    if name.ends_with(".dll") || name.ends_with(".ini") || name.ends_with(".json") {
        for prefix in ["onlinefix", "steamfix", "eosfix", "epicfix"] {
            if name.starts_with(prefix) {
                return true;
            }
        }
    }
    has_steam_api && (name == "winmm.dll" || name == "winhttp.dll")
}

fn is_fix_dll(name: &str) -> bool {
    let stem = name.trim_end_matches(".dll");
    stem.starts_with("onlinefix")
        || stem.starts_with("steamfix")
        || stem.starts_with("eosfix")
        || stem.starts_with("epicfix")
        || stem.starts_with("steam_api")
        || stem.starts_with("steamclient")
        || stem.starts_with("win")
        || stem.starts_with("xinput")
        || matches!(stem, "version" | "dinput8" | "dsound" | "emp" | "custom")
}

fn is_proxy_dll(name: &str) -> bool {
    let stem = name.trim_end_matches(".dll");
    stem.starts_with("win")
        || stem.starts_with("xinput")
        || matches!(stem, "version" | "dinput8" | "dsound")
}

fn build_overrides<'a>(dlls: impl Iterator<Item = &'a str>) -> String {
    let mut entries = BTreeMap::new();
    for dll in dlls {
        let stem = dll.trim_end_matches(".dll").trim().to_ascii_lowercase();
        if stem.is_empty() {
            continue;
        }
        let flags = if stem.starts_with("win")
            || stem.starts_with("xinput")
            || matches!(stem.as_str(), "version" | "dinput8" | "dsound")
        {
            "n,b"
        } else {
            "n"
        };
        entries.insert(stem, flags);
    }
    entries
        .into_iter()
        .map(|(name, flags)| format!("{name}={flags}"))
        .collect::<Vec<_>>()
        .join(";")
}

/// Merges two `WINEDLLOVERRIDES` fragments. Entries from `extra` win, which
/// lets a game specific override beat the auto-detected one.
pub fn merge_overrides(existing: &str, extra: &str) -> String {
    let mut entries: BTreeMap<String, String> = BTreeMap::new();
    for fragment in [existing, extra] {
        for entry in fragment.split(';') {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            let name = entry
                .split('=')
                .next()
                .unwrap_or(entry)
                .trim()
                .to_ascii_lowercase();
            if name.is_empty() {
                continue;
            }
            entries.insert(name, entry.to_string());
        }
    }
    entries.into_values().collect::<Vec<_>>().join(";")
}

fn parse_app_ids(
    files: &[FoundFile],
    exe_dir: &Path,
) -> (Option<String>, Option<String>, Option<PathBuf>) {
    let mut real_id = None;
    let mut fake_id = None;
    let mut ini_path = None;

    for file in files {
        if !file.name.ends_with(".ini") {
            continue;
        }
        if !(file.name.contains("fix") || file.name == "onlinefix.ini") {
            continue;
        }
        let Ok(text) = fs::read_to_string(&file.path) else {
            continue;
        };
        let Ok(ini) = ini::Ini::load_from_str(&text) else {
            continue;
        };
        if ini_path.is_none()
            && ini
                .section(Some("Main"))
                .is_some_and(|section| section.get("FakeAppId").is_some())
        {
            ini_path = Some(file.path.clone());
        }
        for section in ["onlinefix linux", "main"] {
            if let Some(values) = find_section(&ini, section) {
                if real_id.is_none() {
                    real_id = values.0.clone();
                }
                if fake_id.is_none() {
                    fake_id = values.1.clone();
                }
            }
        }
        if real_id.is_none() || fake_id.is_none() {
            for (_, section) in ini.iter() {
                let values = read_ids_from_section(section);
                if real_id.is_none() {
                    real_id = values.0;
                }
                if fake_id.is_none() {
                    fake_id = values.1;
                }
            }
        }
    }

    if real_id.is_none() {
        for candidate in [
            exe_dir.join("steam_appid.txt"),
            exe_dir.join("steam_settings/steam_appid.txt"),
        ] {
            if let Ok(text) = fs::read_to_string(candidate) {
                let value = text.trim();
                if is_app_id(value) {
                    real_id = Some(value.to_string());
                    break;
                }
            }
        }
    }

    (real_id, fake_id, ini_path)
}

fn find_section(ini: &ini::Ini, section_name: &str) -> Option<(Option<String>, Option<String>)> {
    ini.iter()
        .find(|(name, _)| name.is_some_and(|name| name.eq_ignore_ascii_case(section_name)))
        .map(|(_, section)| read_ids_from_section(section))
}

fn read_ids_from_section(section: &ini::Properties) -> (Option<String>, Option<String>) {
    let mut real = None;
    let mut fake = None;
    for (key, value) in section.iter() {
        let cleaned = value.trim().trim_matches(['"', '\'']).trim();
        if !is_app_id(cleaned) {
            continue;
        }
        if key.eq_ignore_ascii_case("RealAppId") {
            real = Some(cleaned.to_string());
        } else if key.eq_ignore_ascii_case("FakeAppId") {
            fake = Some(cleaned.to_string());
        }
    }
    (real, fake)
}

fn is_app_id(value: &str) -> bool {
    !value.is_empty()
        && value != "0"
        && value.chars().all(|ch| ch.is_ascii_digit())
        && value.len() <= 10
}

/// Swaps `[Main] RealAppId` to the fake id before launch, exactly like
/// onlinefix-linux does. The original id is kept in `[OnlineFix Linux]` so
/// repeated launches stay stable.
pub fn patch_for_launch(info: &OnlineFixInfo) -> Result<bool, String> {
    let (Some(path), Some(fake_id), Some(real_id)) =
        (&info.ini_path, &info.fake_app_id, &info.app_id)
    else {
        return Ok(false);
    };
    if fake_id == real_id {
        return Ok(false);
    }
    // The reference launcher only patches steamfix.ini, never OnlineFix.ini.
    if !path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("steamfix.ini"))
    {
        return Ok(false);
    }
    let text = fs::read_to_string(path).map_err(|error| error.to_string())?;
    let mut ini = ini::Ini::load_from_str(&text).map_err(|error| error.to_string())?;
    let main_real = ini
        .section(Some("Main"))
        .and_then(|section| section.get("RealAppId"))
        .unwrap_or_default()
        .trim()
        .trim_matches(['\'', '"'])
        .to_string();
    let stored_real = ini
        .section(Some("OnlineFix Linux"))
        .and_then(|section| section.get("RealAppId"))
        .map(str::trim)
        .unwrap_or_default();
    if stored_real.is_empty() && !main_real.is_empty() {
        ini.set_to(Some("OnlineFix Linux"), "RealAppId".to_string(), main_real);
    }
    let current = ini
        .section(Some("Main"))
        .and_then(|section| section.get("RealAppId"))
        .map(str::trim)
        .unwrap_or_default();
    if current != fake_id {
        ini.set_to(Some("Main"), "RealAppId".to_string(), fake_id.clone());
        ini.write_to_file(path).map_err(|error| error.to_string())?;
        return Ok(true);
    }
    Ok(false)
}

/// Cheap shallow check used before walking a whole game directory.
/// Most games have no fix, so this avoids an expensive recursive scan.
pub fn has_fix_markers(root: &Path) -> bool {
    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };
    let mut steam_api = false;
    let mut proxy = false;
    for entry in entries.flatten() {
        if !entry
            .file_type()
            .map(|kind| kind.is_file())
            .unwrap_or(false)
        {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name == "dlllist.txt"
            || name == "winmm.txt"
            || name.starts_with("launch_data.of")
            || name.starts_with("onlinefix")
            || name.starts_with("steamfix")
            || name.starts_with("eosfix")
            || name.starts_with("epicfix")
        {
            return true;
        }
        if name.starts_with("steam_api") {
            steam_api = true;
        }
        if name == "winmm.dll" || name == "winhttp.dll" {
            proxy = true;
        }
    }
    steam_api && proxy
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_onlinefix_and_builds_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("Among Us");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join("Among Us.exe"), b"x").unwrap();
        fs::write(game.join("OnlineFix64.dll"), b"x").unwrap();
        fs::write(game.join("winmm.dll"), b"x").unwrap();
        fs::write(game.join("winmm.txt"), "steam_api64.dll\nfoo.dll\n").unwrap();
        fs::write(
            game.join("steamfix.ini"),
            "[Main]\nRealAppId=945360\nFakeAppId=480\n",
        )
        .unwrap();

        let info = detect(&game, Some(&game));
        assert!(info.detected);
        assert_eq!(info.app_id.as_deref(), Some("945360"));
        assert_eq!(info.fake_app_id.as_deref(), Some("480"));
        let overrides = info.overrides;
        assert!(overrides.contains("winmm=n,b"));
        assert!(overrides.contains("onlinefix64=n"));
        assert!(overrides.contains("steam_api64=n"));
        assert!(overrides.contains("foo=n"));
    }

    #[test]
    fn proxy_dlls_without_fix_still_need_overrides() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Game.exe"), b"x").unwrap();
        fs::write(dir.path().join("winhttp.dll"), b"x").unwrap();
        let info = detect(dir.path(), None);
        assert!(!info.detected);
        assert_eq!(info.overrides, "winhttp=n,b");
    }

    #[test]
    fn detects_fix_next_to_binaries() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("UE Game");
        let bin = root.join("Binaries/Win64");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("Game.exe"), b"x").unwrap();
        fs::write(root.join("OnlineFix64.dll"), b"x").unwrap();
        fs::write(root.join("steamfix.ini"), "[Main]\nRealAppId=1234\n").unwrap();
        let info = detect(&bin, Some(&root));
        assert!(info.detected);
        assert!(info.dlls.contains(&"onlinefix64.dll".to_string()));
        assert_eq!(info.app_id.as_deref(), Some("1234"));
    }

    #[test]
    fn merges_overrides_with_user_priority() {
        assert_eq!(
            merge_overrides("winmm=n,b;foo=n", "foo=n,b;bar=n"),
            "bar=n;foo=n,b;winmm=n,b"
        );
    }

    #[test]
    fn detects_and_prepares_photon_launcher_online_fix() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Crime Simulator");
        let managed = root.join("Crime Simulator_Data/Managed");
        fs::create_dir_all(&managed).unwrap();
        let launcher = root.join("Launcher.exe");
        fs::write(&launcher, b"launcher").unwrap();
        fs::write(root.join("OnlineFix.json"), br#"{"exe":"Game.exe"}"#).unwrap();
        fs::write(managed.join("Newtonsoft.Json.dll"), b"nested-newtonsoft").unwrap();
        let info = detect(&root, Some(&root));
        assert!(info.detected);
        assert_eq!(info.photon_launcher.as_ref(), Some(&launcher));

        // The nested managed copy is found and copied beside Launcher.exe.
        assert!(ensure_photon_launcher_runtime(&info).unwrap());
        assert_eq!(
            fs::read(root.join("Newtonsoft.Json.dll")).unwrap(),
            b"nested-newtonsoft"
        );
        // Subsequent launches are a no-op.
        assert!(!ensure_photon_launcher_runtime(&info).unwrap());

        // Without a game-local copy the bundled MIT fallback is used.
        let other = tempfile::tempdir().unwrap();
        fs::write(other.path().join("Launcher.exe"), b"launcher").unwrap();
        fs::write(other.path().join("launch_data.of1"), b"").unwrap();
        let info = detect(other.path(), Some(other.path()));
        assert!(ensure_photon_launcher_runtime(&info).unwrap());
        assert_eq!(
            fs::read(other.path().join("Newtonsoft.Json.dll")).unwrap(),
            NEWTONSOFT_FALLBACK
        );
    }
}
