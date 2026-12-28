// SPDX-License-Identifier: GPL-3.0-or-later

//! Turns a [`Game`] into an executable command.
//!
//! Steam and Epic games are handed to their official clients by default.
//! Windows games that use umu get a fresh online-fix scan at launch time, so
//! DLL overrides always match the files currently on disk.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use thiserror::Error;

use crate::fixes::{self, OnlineFixInfo};
use crate::import::epic;
use crate::model::{Game, LaunchMode, Source, meta};
use crate::paths::AppDirs;
use crate::proton;
use crate::settings::Settings;
use crate::util::{self, slugify};

#[derive(Debug, Error)]
pub enum LaunchError {
    #[error("game has no executable configured")]
    MissingExecutable,
    #[error("game has no Steam app id")]
    MissingAppId,
    #[error(transparent)]
    Proton(#[from] proton::ProtonError),
    #[error("\"{0}\" was not found; install it or set its path in Settings")]
    MissingTool(String),
    #[error(
        "Steam was not found. Install the Steam package or set the Steam path in Settings. Flatpak and Snap installs are detected automatically"
    )]
    MissingSteam,
    #[error("invalid launch arguments: {0}")]
    Arguments(String),
    #[error("could not create the log file: {0}")]
    Log(String),
    #[error("could not start the game: {0}")]
    Spawn(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    pub game_id: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub working_dir: Option<PathBuf>,
    pub mode: LaunchMode,
    /// Online-fix metadata used to patch the ini right before spawning.
    pub fix: Option<OnlineFixInfo>,
}

/// WINEPREFIX used for a Windows game. A per-game override wins; local games
/// otherwise use the configured parent folder, and everything else uses the
/// application data directory.
///
/// The automatic directory is derived from the stable game id, not the
/// display name: renaming a game must not silently move it to a fresh empty
/// prefix, and two games sharing a display name must not share one prefix.
/// Prefixes created before this change (named after the display name) are
/// still found when they already exist on disk.
pub fn prefix_for(game: &Game, settings: &Settings, dirs: &AppDirs) -> PathBuf {
    if let Some(prefix) = &game.prefix {
        return prefix.clone();
    }
    let parent = if game.source == Source::Local
        && let Some(root) = &settings.local_prefix_dir
    {
        root.clone()
    } else {
        dirs.prefixes_dir()
    };
    let by_id = parent.join(slugify(&game.id));
    if by_id.is_dir() {
        return by_id;
    }
    let legacy = parent.join(slugify(&game.name));
    if legacy.is_dir() {
        return legacy;
    }
    by_id
}

impl LaunchPlan {
    /// Builds the command without starting it. Useful for a "show command"
    /// feature and for tests.
    pub fn build(game: &Game, settings: &Settings, dirs: &AppDirs) -> Result<Self, LaunchError> {
        let mut env = settings.global_env.clone();
        for (key, value) in &game.env {
            env.insert(key.clone(), value.clone());
        }

        // Online-fix data must reflect the current files; a rescan of the
        // install folder can happen between library scans and launching.
        let fix_info = match &game.executable {
            Some(exe) if exe.is_file() => {
                let exe_dir = exe.parent().unwrap_or(Path::new("."));
                let root = game.meta_path(meta::ROOT).or_else(|| game.location());
                Some(fixes::detect(exe_dir, root.as_deref()))
            }
            _ => None,
        };
        // A fix found on disk is always applied: the files are the source of
        // truth, not a stored flag the user could turn off. When an executable
        // exists the fresh scan wins, so deleting the fix files also clears
        // the native-only D3D overrides on the next launch.
        let online_fix = fix_info
            .as_ref()
            .map_or(game.online_fix, |info| info.detected);
        // Photon Launcher releases (`OnlineFix.json`/`launch_data.of*` next to
        // Launcher.exe) must start Launcher.exe so the user can select a
        // server; launching the game exe directly skips that step.
        let effective_executable = if online_fix && game.is_windows() {
            fix_info
                .as_ref()
                .and_then(|info| info.photon_launcher.clone())
                .or_else(|| game.executable.clone())
        } else {
            game.executable.clone()
        };
        if let Some(launcher) = fix_info
            .as_ref()
            .and_then(|info| info.photon_launcher.as_ref())
            && game.executable.as_deref() != Some(launcher.as_path())
        {
            tracing::info!(
                "online-fix Photon Launcher detected; launching {}",
                launcher.display()
            );
        }
        // Steam/Epic imports with an online fix must leave the store client and
        // run through Proton, exactly like local fixes. This also repairs
        // libraries imported before the importer stored the right mode.
        let mode = if online_fix
            && game.is_windows()
            && effective_executable
                .as_ref()
                .is_some_and(|path| path.is_file())
        {
            LaunchMode::Umu
        } else {
            game.launch_mode
        };
        let fix_overrides = fix_info
            .as_ref()
            .map(|info| info.overrides.clone())
            .unwrap_or_default();
        // Only the game process may see DLL overrides. Passing them to the
        // Steam/Epic client process has no effect on the game and can break
        // the client itself.
        if !matches!(mode, LaunchMode::Steam | LaunchMode::Epic) {
            let current = env.get("WINEDLLOVERRIDES").cloned().unwrap_or_default();
            let merged = fixes::merge_overrides(&fix_overrides, &current);
            let merged = fixes::merge_overrides(&merged, &game.overrides);
            if !merged.is_empty() {
                env.insert("WINEDLLOVERRIDES".to_string(), merged);
            }
        }

        if online_fix && mode == LaunchMode::Umu {
            // Matches onlinefix-linux: disable Wine's DXVK builtins so the
            // fix's native DLLs are used, and keep Proton quiet.
            const DX_OVERRIDES: &str = "d3d11=n;d3d10=n;d3d10core=n;dxgi=n;openvr_api_dxvk=n;d3d12=n;d3d12core=n;d3d9=n;d3d8=n;";
            let current = env.get("WINEDLLOVERRIDES").cloned().unwrap_or_default();
            env.insert(
                "WINEDLLOVERRIDES".to_string(),
                fixes::merge_overrides(DX_OVERRIDES, &current),
            );
            env.entry("WINEDEBUG".into()).or_insert("-all".into());
            if let Some(home) = dirs::home_dir() {
                let steam = home.join(".steam/steam");
                env.entry("STEAM_COMPAT_CLIENT_INSTALL_PATH".into())
                    .or_insert_with(|| steam.display().to_string());
                let fix_app_id = fix_info
                    .as_ref()
                    .and_then(|info| info.fake_app_id.as_deref())
                    .unwrap_or("480");
                env.entry("STEAM_COMPAT_APP_ID".into())
                    .or_insert_with(|| fix_app_id.to_string());
                env.entry("SteamAppId".into())
                    .or_insert_with(|| fix_app_id.to_string());
                if settings.use_steam_overlay {
                    let preload = format!(
                        ":{}:{}{}",
                        steam.join("ubuntu12_32/gameoverlayrenderer.so").display(),
                        steam.join("ubuntu12_64/gameoverlayrenderer.so").display(),
                        env.get("LD_PRELOAD")
                            .map(|value| format!(":{value}"))
                            .unwrap_or_default()
                    );
                    env.insert("LD_PRELOAD".into(), preload);
                    env.insert("ENABLE_VK_LAYER_VALVE_steam_overlay_1".into(), "1".into());
                    let overlay_id = fix_info
                        .as_ref()
                        .and_then(|info| info.fake_app_id.as_deref())
                        .unwrap_or("480");
                    env.insert("SteamOverlayGameId".into(), overlay_id.to_string());
                }
            }
        }

        let arguments = split_arguments(&game.arguments)?;
        let plan = match mode {
            LaunchMode::Steam => {
                let app_id = game
                    .app_id
                    .clone()
                    .filter(|id| !id.is_empty())
                    .ok_or(LaunchError::MissingAppId)?;
                let (steam, prefix_args) = steam_command(settings)?;
                let mut args = prefix_args;
                args.push("-applaunch".to_string());
                args.push(app_id);
                args.extend(arguments);
                Self {
                    game_id: game.id.clone(),
                    program: steam,
                    args,
                    env,
                    working_dir: game.working_dir.clone(),
                    mode,
                    fix: fix_info.clone(),
                }
            }
            LaunchMode::Epic => {
                let uri = epic::launch_uri(game).ok_or(LaunchError::MissingAppId)?;
                let opener = tool_path(None, "xdg-open")
                    .or_else(|_| tool_path(None, "gio"))
                    .map_err(|_| LaunchError::MissingTool("xdg-open or gio".into()))?;
                let mut args = Vec::new();
                if opener
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name == "gio")
                {
                    args.push("open".to_string());
                }
                args.push(uri);
                Self {
                    game_id: game.id.clone(),
                    program: opener,
                    args,
                    env,
                    working_dir: None,
                    mode,
                    fix: fix_info.clone(),
                }
            }
            LaunchMode::Umu => {
                let executable = effective_executable
                    .clone()
                    .filter(|path| path.is_file())
                    .ok_or(LaunchError::MissingExecutable)?;
                let installation = proton::resolve(settings, game)?;
                let prefix = prefix_for(game, settings, dirs);
                let mut args = Vec::new();
                let program = if online_fix {
                    // Mirror onlinefix-linux: call Proton directly instead of
                    // going through umu, with the exact environment it uses.
                    let proton_exe = installation.path.join("proton");
                    if !proton_exe.is_file() {
                        return Err(LaunchError::Proton(proton::ProtonError::InvalidConfigured(
                            installation.path.clone(),
                        )));
                    }
                    let _ = fs::create_dir_all(&prefix);
                    env.remove("GAMEID");
                    env.remove("PROTONPATH");
                    env.remove("WINEPREFIX");
                    env.entry("STEAM_COMPAT_DATA_PATH".into())
                        .or_insert_with(|| prefix.display().to_string());
                    // Leave PROTON_USE_WINED3D and PROTON_ENABLE_WAYLAND unset.
                    // Proton treats any non-empty value, including "false", as
                    // enabled: that selected WineD3D (whose builtin d3d11/dxgi
                    // cannot be used with the native-only overrides below) and
                    // the native Wayland driver, and online-fix games closed
                    // before showing a window. onlinefix-linux passes empty
                    // values for both.
                    args.push("run".to_string());
                    args.push(executable.display().to_string());
                    if settings.use_steam_runtime
                        && let Some(runtime) = proton::find_steam_runtime(&installation.path)
                    {
                        let mut wrapped = vec!["--".to_string(), proton_exe.display().to_string()];
                        wrapped.extend(args);
                        args = wrapped;
                        runtime
                    } else {
                        proton_exe
                    }
                } else {
                    // An online-fix launch calls Proton directly and must not
                    // require umu-run to be installed.
                    let umu = tool_path(settings.umu_run.as_deref(), "umu-run")?;
                    let fix_id = fix_info
                        .as_ref()
                        .and_then(|info| info.fake_app_id.as_deref())
                        .map(str::to_string);
                    let game_id = format!(
                        "umu-{}",
                        slugify(&fix_id.unwrap_or_else(|| {
                            game.app_id.clone().unwrap_or_else(|| game.id.clone())
                        }))
                    );
                    env.entry("PROTONPATH".into())
                        .or_insert_with(|| installation.path.display().to_string());
                    env.entry("WINEPREFIX".into())
                        .or_insert_with(|| prefix.display().to_string());
                    env.entry("GAMEID".into()).or_insert(game_id);
                    args.push(executable.display().to_string());
                    umu
                };
                args.extend(arguments);
                Self {
                    game_id: game.id.clone(),
                    program,
                    args,
                    env,
                    working_dir: Some(
                        game.working_dir
                            .clone()
                            .or_else(|| executable.parent().map(Path::to_path_buf))
                            .unwrap_or_else(|| dirs.data_dir.clone()),
                    ),
                    mode,
                    fix: fix_info.clone(),
                }
            }
            LaunchMode::Native => {
                let executable = game
                    .executable
                    .clone()
                    .filter(|path| path.is_file())
                    .ok_or(LaunchError::MissingExecutable)?;
                let mut args = Vec::new();
                args.extend(arguments);
                Self {
                    game_id: game.id.clone(),
                    program: executable.clone(),
                    args,
                    env,
                    working_dir: Some(
                        game.working_dir
                            .clone()
                            .or_else(|| executable.parent().map(Path::to_path_buf))
                            .unwrap_or_else(|| dirs.data_dir.clone()),
                    ),
                    mode,
                    fix: fix_info.clone(),
                }
            }
        };
        if let Some(prefix) = plan.env.get("WINEPREFIX")
            && let Some(parent) = Path::new(prefix).parent()
        {
            let _ = fs::create_dir_all(parent);
        }
        Ok(plan)
    }

    /// Starts the process, redirecting its output to the launcher log file.
    /// The child is returned to the caller, which owns the lifecycle monitor;
    /// it is placed in its own process group so a cancelled direct launch can
    /// be terminated together with its Proton/Wine children.
    pub fn spawn(&self, dirs: &AppDirs) -> Result<(u32, std::process::Child), LaunchError> {
        if let Some(fix) = &self.fix {
            match fixes::patch_for_launch(fix) {
                Ok(true) => tracing::info!("patched online-fix ini: swapped RealAppId to fake id"),
                Ok(false) => {}
                Err(error) => tracing::warn!("could not patch online-fix ini: {error}"),
            }
            match fixes::ensure_photon_launcher_runtime(fix) {
                Ok(true) => {}
                Ok(false) => {}
                Err(error) => tracing::warn!("could not prepare Photon Launcher runtime: {error}"),
            }
        }
        let log_dir = dirs.logs_dir();
        fs::create_dir_all(&log_dir).map_err(|error| LaunchError::Log(error.to_string()))?;
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_dir.join("games.log"))
            .map_err(|error| LaunchError::Log(error.to_string()))?;
        let stderr = log
            .try_clone()
            .map_err(|error| LaunchError::Log(error.to_string()))?;
        let mut command = Command::new(&self.program);
        // The launcher inherits its own environment. Remove variables that
        // would change Proton's behaviour for a game: a "false" value still
        // counts as enabled, and a stale WINEPREFIX/GAMEID would override the
        // plan. Explicit values in `self.env` are applied afterwards.
        for name in [
            "WINEPREFIX",
            "GAMEID",
            "PROTONPATH",
            "PROTON_USE_WINED3D",
            "PROTON_ENABLE_WAYLAND",
        ] {
            command.env_remove(name);
        }
        command
            .args(&self.args)
            .envs(&self.env)
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(stderr))
            .process_group(0);
        if let Some(dir) = &self.working_dir
            && dir.is_dir()
        {
            command.current_dir(dir);
        }
        let child = command
            .spawn()
            .map_err(|error| LaunchError::Spawn(format!("{}: {error}", self.program.display())))?;
        let pid = child.id();
        Ok((pid, child))
    }

    /// Human readable command, for the game editor preview.
    pub fn command_line(&self) -> String {
        let mut parts = vec![shell_quote(&self.program.display().to_string())];
        parts.extend(self.args.iter().map(|arg| shell_quote(arg)));
        parts.join(" ")
    }
}

/// Splits a launch argument string using shell-style quoting.
pub fn split_arguments(arguments: &str) -> Result<Vec<String>, LaunchError> {
    shlex::split(arguments).ok_or_else(|| LaunchError::Arguments(arguments.to_string()))
}

fn shell_quote(value: &str) -> String {
    if value
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '/' | '.' | '_' | '-' | ':' | '='))
    {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

fn tool_path(configured: Option<&Path>, binary: &str) -> Result<PathBuf, LaunchError> {
    if let Some(path) = configured {
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
        return Err(LaunchError::MissingTool(path.display().to_string()));
    }
    if let Some(path) = util::which(binary) {
        return Ok(path);
    }
    for fallback in ["/usr/bin", "/usr/local/bin", "/bin", "/usr/games"] {
        let candidate = Path::new(fallback).join(binary);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(LaunchError::MissingTool(binary.to_string()))
}

/// Public entry point for diagnostics: which Steam client the launcher would
/// use, and with which wrapper arguments.
pub fn resolve_steam() -> Result<(PathBuf, Vec<String>), LaunchError> {
    steam_command(&Settings::default())
}

/// Locates the Steam client and the arguments that must come before
/// `-applaunch`.
///
/// Steam is not always a plain `steam` binary: Flatpak and Snap installs only
/// provide a wrapper through their own runner, and a self-updating install can
/// live entirely under the home directory. A fresh system that installed Steam
/// through Flatpak otherwise reported "steam was not found".
fn steam_command(settings: &Settings) -> Result<(PathBuf, Vec<String>), LaunchError> {
    if let Some(path) = settings.steam_binary.as_deref() {
        if path.is_file() {
            return Ok((path.to_path_buf(), Vec::new()));
        }
        return Err(LaunchError::MissingTool(path.display().to_string()));
    }
    if let Some(path) = util::which("steam").or_else(steam_fallback) {
        return Ok((path, Vec::new()));
    }
    if let Some(runner) = flatpak_steam() {
        return Ok(runner);
    }
    Err(LaunchError::MissingSteam)
}

/// Well known locations used when `steam` is not in `PATH` (a desktop entry
/// started with a minimal environment, or a self-contained install).
fn steam_fallback() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = vec![
        // A desktop entry or a compositor keybind can start the launcher with
        // a minimal PATH. Check the standard binary directories explicitly so
        // an installed Steam is still found in that case.
        PathBuf::from("/usr/bin/steam"),
        PathBuf::from("/usr/local/bin/steam"),
        PathBuf::from("/usr/games/steam"),
        PathBuf::from("/snap/bin/steam"),
    ];
    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join(".local/bin/steam"));
        candidates.push(home.join(".steam/steam/steam.sh"));
        candidates.push(home.join(".local/share/Steam/steam.sh"));
    }
    candidates.into_iter().find(|path| path.is_file())
}

/// Flatpak Steam: `flatpak run com.valvesoftware.Steam <args>`.
fn flatpak_steam() -> Option<(PathBuf, Vec<String>)> {
    let flatpak = tool_path(None, "flatpak").ok()?;
    if !flatpak_steam_dir_exists()
        && !Command::new(&flatpak)
            .args(["info", "com.valvesoftware.Steam"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    {
        return None;
    }
    Some((
        flatpak,
        vec!["run".to_string(), "com.valvesoftware.Steam".to_string()],
    ))
}

/// Cheap check for a Flatpak Steam install before spawning `flatpak info`.
fn flatpak_steam_dir_exists() -> bool {
    let mut roots = vec![PathBuf::from(
        "/var/lib/flatpak/app/com.valvesoftware.Steam",
    )];
    if let Some(home) = dirs::home_dir() {
        roots.push(home.join(".local/share/flatpak/app/com.valvesoftware.Steam"));
    }
    roots.into_iter().any(|path| path.is_dir())
}

/// Starts Steam when needed for an online-fix game.
pub fn ensure_steam(settings: &Settings) -> Result<bool, LaunchError> {
    if !settings.ensure_steam_for_onlinefix || util::process_running("steam") {
        return Ok(false);
    }
    let (steam, mut args) = steam_command(settings)?;
    args.push("-silent".to_string());
    Command::new(steam)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| LaunchError::Spawn(error.to_string()))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs() -> AppDirs {
        AppDirs::from_root(Path::new("/tmp/rogue-launcher-test"))
    }

    #[test]
    fn steam_plan_uses_app_id() {
        let mut game = Game::new(
            "steam:10",
            "Game",
            crate::model::Source::Steam,
            LaunchMode::Steam,
        );
        game.app_id = Some("10".into());
        // Tests must not depend on Steam being installed on the host.
        let dir = tempfile::tempdir().unwrap();
        let steam = dir.path().join("steam");
        fs::write(&steam, b"").unwrap();
        let settings = Settings {
            steam_binary: Some(steam),
            ..Default::default()
        };
        let plan = LaunchPlan::build(&game, &settings, &dirs()).unwrap();
        assert_eq!(plan.args, ["-applaunch", "10"]);
        assert!(plan.command_line().contains("-applaunch 10"));
    }

    #[test]
    fn a_missing_steam_path_never_falls_back_to_the_host() {
        let mut game = Game::new(
            "steam:10",
            "Game",
            crate::model::Source::Steam,
            LaunchMode::Steam,
        );
        game.app_id = Some("10".into());
        let settings = Settings {
            steam_binary: Some(PathBuf::from("/nonexistent/steam")),
            ..Default::default()
        };
        let error = LaunchPlan::build(&game, &settings, &dirs()).unwrap_err();
        assert!(matches!(error, LaunchError::MissingTool(_)), "{error:?}");
    }

    #[test]
    fn local_games_can_use_custom_prefix_root() {
        let root = tempfile::tempdir().unwrap();
        let proton = root.path().join("Proton");
        fs::create_dir_all(&proton).unwrap();
        fs::write(proton.join("proton"), b"").unwrap();
        let exe = root.path().join("Game.exe");
        fs::write(&exe, b"x").unwrap();
        let umu = root.path().join("umu-run");
        fs::write(&umu, b"").unwrap();
        let mut game = Game::new(
            "local:1",
            "Game",
            crate::model::Source::Local,
            LaunchMode::Umu,
        );
        game.executable = Some(exe);
        let prefixes = root.path().join("custom-prefixes");
        let settings = Settings {
            proton_path: Some(proton),
            umu_run: Some(umu),
            local_prefix_dir: Some(prefixes.clone()),
            ..Default::default()
        };
        let plan = LaunchPlan::build(&game, &settings, &dirs()).unwrap();
        assert_eq!(
            plan.env["WINEPREFIX"],
            prefixes.join("local-1").display().to_string()
        );
    }

    #[test]
    fn prefix_ignores_the_display_name_but_finds_legacy_prefixes() {
        let root = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::from_root(root.path());
        let settings = Settings::default();
        let mut game = Game::new(
            "local:1",
            "Original Name",
            crate::model::Source::Local,
            LaunchMode::Umu,
        );
        let by_id = dirs.prefixes_dir().join("local-1");
        assert_eq!(prefix_for(&game, &settings, &dirs), by_id);
        // Renaming must not move the prefix.
        game.name = "Renamed Game".into();
        assert_eq!(prefix_for(&game, &settings, &dirs), by_id);
        // A pre-existing legacy (name-based) prefix is still used.
        let legacy = dirs.prefixes_dir().join("renamed-game");
        fs::create_dir_all(&legacy).unwrap();
        assert_eq!(prefix_for(&game, &settings, &dirs), legacy);
        // Once the id-based prefix exists it wins over the legacy one.
        fs::create_dir_all(&by_id).unwrap();
        assert_eq!(prefix_for(&game, &settings, &dirs), by_id);
    }

    #[test]
    fn online_fix_overrides_a_store_mode_and_needs_no_umu() {
        let root = tempfile::tempdir().unwrap();
        let proton = root.path().join("Proton");
        fs::create_dir_all(&proton).unwrap();
        fs::write(proton.join("proton"), b"").unwrap();
        let exe = root.path().join("Game.exe");
        fs::write(&exe, b"x").unwrap();
        fs::write(root.path().join("OnlineFix64.dll"), b"x").unwrap();
        fs::write(
            root.path().join("OnlineFix.ini"),
            b"[Main]\nRealAppId=123\nFakeAppId=480\n",
        )
        .unwrap();
        let mut game = Game::new(
            "steam:123",
            "Game",
            crate::model::Source::Steam,
            LaunchMode::Steam,
        );
        game.app_id = Some("123".into());
        game.executable = Some(exe.clone());
        game.arguments = "-windowed".into();
        let dirs = AppDirs::from_root(&root.path().join("app"));
        let settings = Settings {
            proton_path: Some(proton.clone()),
            use_steam_runtime: false,
            // Deliberately no umu-run: the online-fix path calls Proton.
            umu_run: None,
            ..Default::default()
        };
        let plan = LaunchPlan::build(&game, &settings, &dirs).unwrap();
        assert_eq!(plan.mode, LaunchMode::Umu);
        assert_eq!(plan.program, proton.join("proton"));
        assert_eq!(plan.args[0], "run");
        assert!(plan.args.iter().any(|arg| arg == "-windowed"));
        assert!(!plan.args.iter().any(|arg| arg == "-applaunch"));
        assert_eq!(plan.env["SteamOverlayGameId"], "480");
        assert_eq!(plan.env["SteamAppId"], "480");
        assert!(plan.env["WINEDLLOVERRIDES"].contains("onlinefix64=n"));
    }

    #[test]
    fn photon_launcher_online_fix_launches_launcher_exe() {
        let root = tempfile::tempdir().unwrap();
        let proton = root.path().join("Proton");
        fs::create_dir_all(&proton).unwrap();
        fs::write(proton.join("proton"), b"").unwrap();
        let game_dir = root.path().join("Crime Simulator");
        fs::create_dir_all(&game_dir).unwrap();
        let inner = game_dir.join("Crime Simulator.exe");
        let launcher = game_dir.join("Launcher.exe");
        fs::write(&inner, b"x").unwrap();
        fs::write(&launcher, b"x").unwrap();
        fs::write(
            game_dir.join("OnlineFix.json"),
            br#"{"exe":"Crime Simulator.exe"}"#,
        )
        .unwrap();
        fs::write(game_dir.join("winmm.dll"), b"x").unwrap();
        let mut game = Game::new(
            "local:1",
            "Crime Simulator",
            crate::model::Source::Local,
            LaunchMode::Umu,
        );
        game.executable = Some(inner);
        game.meta.insert(
            crate::model::meta::ROOT.to_string(),
            serde_json::Value::String(game_dir.display().to_string()),
        );
        game.meta.insert(
            crate::model::meta::PLATFORM.to_string(),
            serde_json::Value::String("windows".into()),
        );
        let dirs = AppDirs::from_root(&root.path().join("app"));
        let settings = Settings {
            proton_path: Some(proton.clone()),
            use_steam_runtime: false,
            umu_run: None,
            ..Default::default()
        };
        let plan = LaunchPlan::build(&game, &settings, &dirs).unwrap();
        assert_eq!(plan.mode, LaunchMode::Umu);
        assert_eq!(plan.program, proton.join("proton"));
        assert_eq!(plan.args[0], "run");
        assert_eq!(plan.args[1], launcher.display().to_string());
        assert!(plan.env["WINEDLLOVERRIDES"].contains("winmm=n,b"));
    }

    #[test]
    fn a_removed_fix_no_longer_forces_the_proton_path() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("Game.exe");
        fs::write(&exe, b"x").unwrap();
        let steam = root.path().join("steam");
        fs::write(&steam, b"").unwrap();
        let mut game = Game::new(
            "steam:123",
            "Game",
            crate::model::Source::Steam,
            LaunchMode::Steam,
        );
        game.app_id = Some("123".into());
        game.executable = Some(exe);
        game.online_fix = true;
        game.arguments = "-windowed".into();
        let settings = Settings {
            steam_binary: Some(steam.clone()),
            ..Default::default()
        };
        let plan = LaunchPlan::build(&game, &settings, &dirs()).unwrap();
        assert_eq!(plan.mode, LaunchMode::Steam);
        assert_eq!(plan.program, steam);
        assert_eq!(plan.args.last().map(String::as_str), Some("-windowed"));
        assert!(!plan.env.contains_key("WINEDLLOVERRIDES"));
        assert!(!plan.env.contains_key("SteamAppId"));
    }

    #[test]
    fn splits_quoted_arguments() {
        assert_eq!(
            split_arguments("-windowed -name \"My Game\"").unwrap(),
            ["-windowed", "-name", "My Game"]
        );
        assert!(split_arguments("\"unclosed").is_err());
    }

    #[test]
    fn umu_plan_sets_umu_variables() {
        let root = tempfile::tempdir().unwrap();
        let proton = root.path().join("Proton");
        fs::create_dir_all(&proton).unwrap();
        fs::write(proton.join("proton"), b"").unwrap();
        let exe = root.path().join("Game.exe");
        fs::write(&exe, b"x").unwrap();
        let mut game = Game::new(
            "local:1",
            "Game",
            crate::model::Source::Local,
            LaunchMode::Umu,
        );
        game.executable = Some(exe.clone());
        game.arguments = "-windowed".into();
        let settings = Settings {
            proton_path: Some(proton.clone()),
            umu_run: Some(root.path().join("umu-run")),
            ..Default::default()
        };
        fs::write(settings.umu_run.as_ref().unwrap(), b"").unwrap();
        let plan = LaunchPlan::build(&game, &settings, &dirs()).unwrap();
        assert_eq!(plan.env["PROTONPATH"], proton.display().to_string());
        assert_eq!(plan.env["GAMEID"], "umu-local-1");
        assert_eq!(plan.args[1], "-windowed");
    }
}
