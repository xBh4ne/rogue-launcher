// SPDX-License-Identifier: GPL-3.0-or-later

//! winetricks integration for Windows game prefixes.
//!
//! The launcher ships winetricks itself (see `third_party/winetricks`) and runs
//! it against the selected Proton installation, so every user can install the
//! common Windows runtimes into a game's WINEPREFIX without preparing the
//! prefix by hand. The actual Microsoft redistributables are downloaded by
//! winetricks at runtime; they are never stored in this repository.

use std::collections::BTreeSet;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::fsutil::write_atomic;
use crate::launch;
use crate::model::{Game, LaunchMode};
use crate::paths::AppDirs;
use crate::proton;
use crate::settings::Settings;
use crate::util;

/// Verbs are installed once per prefix. This marker also records which verbs
/// succeeded, so adding a verb later only installs the new one.
const MARKER: &str = ".rogue-launcher-winetricks";
const FAILED: &str = ".rogue-launcher-winetricks-failed";
const TIMEOUT: Duration = Duration::from_secs(30 * 60);
const POLL: Duration = Duration::from_millis(250);

/// Verb set used by the built-in Common preset and by a fresh configuration.
pub const DEFAULT_VERBS: &str = "vcrun2022 d3dx9 d3dcompiler_47";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Minimal,
    Common,
    Moderate,
    Aggressive,
}

impl Preset {
    pub const ALL: [Self; 4] = [
        Self::Minimal,
        Self::Common,
        Self::Moderate,
        Self::Aggressive,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Common => "common",
            Self::Moderate => "moderate",
            Self::Aggressive => "aggressive",
        }
    }

    pub fn verbs(self) -> &'static str {
        match self {
            Self::Minimal => "vcrun2022",
            Self::Common => DEFAULT_VERBS,
            Self::Moderate => {
                "vcrun2022 vcrun2013 vcrun2010 d3dx9 d3dx10 d3dcompiler_43 d3dcompiler_47 xact xinput msxml6 openal"
            }
            Self::Aggressive => {
                // wmp10 is 32-bit only and always fails in the win64 prefixes
                // used by Proton; leaving it in aborted the batch and made the
                // preset look stuck.
                "vcrun2022 vcrun2013 vcrun2012 vcrun2010 vcrun2008 vcrun2005 d3dx9 d3dx10 d3dcompiler_43 d3dcompiler_47 xact xinput msxml3 msxml6 openal physx quartz dotnet48 xna40"
            }
        }
    }
}

/// Returns the preset whose verb list matches `text`, when there is one.
pub fn preset_for_text(text: &str) -> Option<Preset> {
    let parsed = parse_verbs(text);
    if parsed.is_empty() {
        return None;
    }
    Preset::ALL
        .into_iter()
        .find(|preset| parse_verbs(preset.verbs()) == parsed)
}

/// Resolves a per-game override, then the global setting. An empty value means
/// no components at all: there is no hidden fallback, so the global selector
/// (None, a preset or a custom list) is exactly what gets installed.
pub fn effective_verbs_text(game_override: Option<&str>, global: &str) -> Vec<String> {
    let game_text = game_override.map(str::trim).filter(|text| !text.is_empty());
    let text = game_text.unwrap_or_else(|| global.trim());
    parse_verbs(text)
}

pub fn effective_verbs(game: &Game, settings: &Settings) -> Vec<String> {
    effective_verbs_text(game.winetricks_verbs.as_deref(), &settings.winetricks_verbs)
}

#[derive(Debug, Default)]
pub struct WinetricksReport {
    /// At least one verb was attempted.
    pub ran: bool,
    /// Verbs that were attempted and succeeded.
    pub verbs: Vec<String>,
    /// Verbs that failed; the others were still attempted.
    pub failed: Vec<String>,
    /// Verbs already present in the prefix.
    pub skipped: usize,
    /// Verbs removed by rebuilding the prefix because the selected set no
    /// longer includes them.
    pub removed: Vec<String>,
    /// The prefix was rebuilt to remove components.
    pub reset: bool,
    pub error: Option<String>,
}

/// The work a sync would do for one game: what is selected, what still has to
/// be installed, and which recorded verbs are no longer selected.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SyncPlan {
    pub desired: Vec<String>,
    pub pending: Vec<String>,
    pub stale: Vec<String>,
}

/// Finds the bundled winetricks script. `WINETRICKS` overrides it; then the
/// system tool; then the copy shipped next to the binary or in the source
/// checkout.
pub fn find() -> Option<PathBuf> {
    if let Some(path) = env::var_os("WINETRICKS").map(PathBuf::from)
        && path.is_file()
    {
        return Some(path);
    }
    if let Some(path) = util::which("winetricks") {
        return Some(path);
    }
    let mut candidates = Vec::new();
    if let Some(appdir) = env::var_os("APPDIR") {
        candidates.push(PathBuf::from(appdir).join("usr/share/rogue-launcher/winetricks"));
    }
    if let Ok(exe) = env::current_exe()
        && let Some(bin) = exe.parent()
    {
        // Installed tree: ~/.local/bin -> ~/.local/share/rogue-launcher.
        candidates.push(bin.join("../share/rogue-launcher/winetricks"));
        // Source checkout: target/release -> <repo>/third_party.
        candidates.push(bin.join("../../third_party/winetricks/winetricks"));
    }
    if let Some(data) = dirs::data_local_dir() {
        candidates.push(data.join("rogue-launcher/tools/winetricks"));
    }
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .map(|path| fs::canonicalize(&path).unwrap_or(path))
}

/// Splits a space separated verb list, dropping duplicates and anything that
/// is not a plausible verb name.
pub fn parse_verbs(text: &str) -> Vec<String> {
    const RESERVED: &[&str] = &["winetricks", "wine", "proton", "-q", "-f", "--force"];
    let mut verbs = Vec::new();
    for verb in text.split_whitespace() {
        if !verb
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '+' | '.'))
        {
            continue;
        }
        if RESERVED.contains(&verb.to_ascii_lowercase().as_str()) {
            continue;
        }
        if !verbs.iter().any(|existing| existing == verb) {
            verbs.push(verb.to_string());
        }
    }
    verbs
}

/// Verbs that still need to be installed in the game's prefix.
pub fn pending_verbs(
    game: &Game,
    settings: &Settings,
    dirs: &AppDirs,
    verbs: &[String],
    retry_failed: bool,
) -> Vec<String> {
    let prefix = launch::prefix_for(game, settings, dirs);
    let wine_prefix = wine_prefix(&prefix);
    let installed = read_marker(&wine_prefix.join(MARKER));
    let failed = if retry_failed {
        BTreeSet::new()
    } else {
        read_marker(&wine_prefix.join(FAILED))
    };
    verbs
        .iter()
        .filter(|verb| !installed.contains(*verb) && !failed.contains(*verb))
        .cloned()
        .collect()
}

/// Computes the work a sync would do. Installed verbs are skipped, verbs that
/// are no longer selected are marked stale, and a stale verb means the prefix
/// will be rebuilt (so every desired verb must be installed again).
///
/// An interrupted prefix rebuild is recovered first; an error here means the
/// prefix could not be returned to a safe state.
pub fn sync_plan(
    game: &Game,
    settings: &Settings,
    dirs: &AppDirs,
    retry_failed: bool,
) -> Result<SyncPlan, String> {
    let prefix = launch::prefix_for(game, settings, dirs);
    recover_prefix(&prefix)?;
    let wine_prefix = wine_prefix(&prefix);

    let desired = effective_verbs(game, settings);
    let installed = read_marker(&wine_prefix.join(MARKER));
    let failed = if retry_failed {
        BTreeSet::new()
    } else {
        read_marker(&wine_prefix.join(FAILED))
    };
    let stale: Vec<String> = installed
        .iter()
        .filter(|verb| !desired.contains(*verb))
        .cloned()
        .collect();
    let pending = if stale.is_empty() {
        desired
            .iter()
            .filter(|verb| !installed.contains(*verb) && !failed.contains(*verb))
            .cloned()
            .collect()
    } else {
        // The rebuild removes the marker and the failure list, so everything
        // selected has to be installed into the fresh prefix.
        desired.clone()
    };
    Ok(SyncPlan {
        desired,
        pending,
        stale,
    })
}

/// Brings a game's prefix in line with its selected verbs: installs missing
/// components and, when the selection shrank, rebuilds the prefix to remove
/// the difference while preserving the user profile and HKCU registry.
///
/// winetricks has no command to uninstall a verb, so rebuilding is the only
/// reliable way to remove native DLLs and registry entries it installed.
pub fn sync(
    game: &Game,
    settings: &Settings,
    dirs: &AppDirs,
    retry_failed: bool,
) -> WinetricksReport {
    let mut report = WinetricksReport::default();
    if game.launch_mode != LaunchMode::Umu || !game.is_windows() {
        return report;
    }
    let plan = match sync_plan(game, settings, dirs, retry_failed) {
        Ok(plan) => plan,
        Err(error) => {
            report.error = Some(error);
            return report;
        }
    };
    if !plan.stale.is_empty() {
        match reset_prefix(game, settings, dirs) {
            Ok(()) => {
                report.reset = true;
                report.removed = plan.stale.clone();
                tracing::info!(
                    "rebuilt the prefix for {} to remove: {}",
                    game.name,
                    plan.stale.join(" ")
                );
            }
            Err(error) => {
                report.error = Some(format!(
                    "could not remove the old Windows components for {}: {error}",
                    game.name
                ));
                return report;
            }
        }
    }
    let pending: Vec<String> = if report.reset {
        plan.desired
    } else {
        plan.pending
    };
    if pending.is_empty() {
        return report;
    }
    let installed = install(game, settings, dirs, &pending, retry_failed, false);
    report.ran = installed.ran;
    report.verbs = installed.verbs;
    report.failed = installed.failed;
    report.skipped = installed.skipped;
    report.error = installed.error;
    report
}

fn verbs_to_install(
    verbs: &[String],
    installed: &BTreeSet<String>,
    failed: &BTreeSet<String>,
    retry_failed: bool,
    force: bool,
) -> Vec<String> {
    verbs
        .iter()
        .filter(|verb| {
            (force || !installed.contains(*verb)) && (retry_failed || !failed.contains(*verb))
        })
        .cloned()
        .collect()
}

/// Installs the pending verbs into the game's prefix. Blocks until winetricks
/// exits or the timeout expires; call it from a worker thread.
pub fn install(
    game: &Game,
    settings: &Settings,
    dirs: &AppDirs,
    verbs: &[String],
    retry_failed: bool,
    force: bool,
) -> WinetricksReport {
    let mut report = WinetricksReport::default();
    if game.launch_mode != LaunchMode::Umu || !game.is_windows() {
        return report;
    }
    let verbs = parse_verbs(&verbs.join(" "));
    if verbs.is_empty() {
        return report;
    }
    let prefix = launch::prefix_for(game, settings, dirs);
    let wine_prefix = wine_prefix(&prefix);
    let marker = wine_prefix.join(MARKER);
    let failed_marker = wine_prefix.join(FAILED);
    let installed = read_marker(&marker);
    let mut failed_set = read_marker(&failed_marker);
    let pending = verbs_to_install(&verbs, &installed, &failed_set, retry_failed, force);
    report.skipped = verbs.len() - pending.len();
    if pending.is_empty() {
        return report;
    }

    let Some(script) = find() else {
        report.error = Some("winetricks was not found".to_string());
        return report;
    };
    if needs_cabextract(&pending) && util::which("cabextract").is_none() {
        report.error = Some(
            "cabextract is required by winetricks; install it (for example with your package manager) and try again"
                .to_string(),
        );
        return report;
    }
    if util::which("curl").is_none() && util::which("wget").is_none() {
        report.error = Some("winetricks needs curl or wget to download components".to_string());
        return report;
    }
    let installation = match proton::resolve(settings, game) {
        Ok(installation) => installation,
        Err(error) => {
            report.error = Some(format!("could not resolve Proton: {error}"));
            return report;
        }
    };
    let wine_bin = installation.path.join("files/bin");
    let wine = wine_bin.join("wine");
    if !wine.is_file() {
        report.error = Some(format!(
            "the selected Proton installation has no wine binary: {}",
            wine.display()
        ));
        return report;
    }
    if let Err(error) = fs::create_dir_all(&wine_prefix) {
        report.error = Some(format!("could not create the prefix: {error}"));
        return report;
    }
    let _ = fs::create_dir_all(dirs.logs_dir());

    let mut done = installed;
    let mut failed_verbs = Vec::new();
    install_group(
        &script,
        &pending,
        &prefix,
        &wine_prefix,
        &installation,
        dirs,
        game,
        &marker,
        &failed_marker,
        &mut done,
        &mut failed_set,
        &mut failed_verbs,
        &mut report,
    );
    if !failed_verbs.is_empty() {
        report.error = Some(format!("failed: {}", failed_verbs.join(", ")));
    }
    report.failed = failed_verbs;
    report
}

/// winetricks has no uninstall command, so the only reliable way to remove a
/// verb is to rebuild the prefix. The user profile (Documents, Saved Games,
/// AppData, ProgramData) and HKCU registry are copied into the fresh prefix,
/// so saves and per-user game settings survive.
fn reset_prefix(game: &Game, settings: &Settings, dirs: &AppDirs) -> Result<(), String> {
    let prefix = launch::prefix_for(game, settings, dirs);
    recover_prefix(&prefix)?;
    let wine_prefix = wine_prefix(&prefix);
    if !wine_prefix.exists() {
        return Ok(());
    }
    let metadata = fs::symlink_metadata(&wine_prefix)
        .map_err(|error| format!("could not inspect {}: {error}", wine_prefix.display()))?;
    if metadata.file_type().is_symlink() {
        return Err(format!(
            "refusing to rebuild the symlinked prefix {}",
            wine_prefix.display()
        ));
    }
    if !metadata.is_dir() {
        return Err(format!(
            "the prefix {} is not a directory",
            wine_prefix.display()
        ));
    }
    if !wine_prefix.join("drive_c").is_dir() && !wine_prefix.join("system.reg").is_file() {
        return Err(format!(
            "{} does not look like a Wine prefix",
            wine_prefix.display()
        ));
    }
    if wine_prefix == Path::new("/") || wine_prefix.parent().is_none() {
        return Err("refusing to rebuild a system path".to_string());
    }
    if let Some(location) = game.location()
        && let (Ok(location), Ok(prefix_real)) =
            (fs::canonicalize(&location), fs::canonicalize(&wine_prefix))
        && location.starts_with(&prefix_real)
    {
        return Err(format!(
            "the game folder {} is inside its Wine prefix; use Reset prefix manually instead",
            location.display()
        ));
    }

    let installation = proton::resolve(settings, game)
        .map_err(|error| format!("could not resolve Proton: {error}"))?;
    let wine_bin = installation.path.join("files/bin");
    if !wine_bin.join("wine").is_file() {
        return Err(format!(
            "the selected Proton installation has no wine binary: {}",
            wine_bin.join("wine").display()
        ));
    }
    // Plain prefixes use a `pfx -> .` compatibility link; recreate it after the
    // rebuild so the layout stays the same for other tools.
    let recreate_pfx_link = fs::symlink_metadata(prefix.join("pfx"))
        .is_ok_and(|metadata| metadata.file_type().is_symlink());
    let backup = reset_backup_path(&wine_prefix);
    if backup.exists() {
        return Err(format!(
            "a previous prefix backup already exists: {}",
            backup.display()
        ));
    }
    let journal = reset_journal_path(&wine_prefix);
    let backup_text = backup.display().to_string();
    write_atomic(&journal, backup_text.as_bytes(), false)
        .map_err(|error| format!("could not write the prefix reset journal: {error}"))?;
    if let Err(error) = fs::rename(&wine_prefix, &backup) {
        let _ = fs::remove_file(&journal);
        return Err(format!("could not move the old prefix aside: {error}"));
    }
    if let Some(parent) = wine_prefix.parent()
        && let Err(error) = fs::create_dir_all(parent)
    {
        let _ = fs::remove_file(&journal);
        let _ = fs::rename(&backup, &wine_prefix);
        return Err(format!("could not create the prefix parent: {error}"));
    }

    let result = initialize_prefix(&wine_prefix, &prefix, &installation, dirs, game)
        .and_then(|()| restore_user_data(&backup, &wine_prefix));
    match result {
        Ok(()) => {
            if wine_prefix == prefix {
                // The root of a WINEPREFIX-style prefix also holds Proton/umu
                // metadata. Keep it; only the Wine prefix inside was rebuilt.
                for name in [
                    "config_info",
                    "version",
                    "tracked_files",
                    ".update-timestamp",
                ] {
                    let source = backup.join(name);
                    let target = wine_prefix.join(name);
                    if source.is_file()
                        && let Err(error) = fs::copy(&source, &target)
                    {
                        tracing::warn!(
                            "could not restore prefix metadata {}: {error}",
                            source.display()
                        );
                    }
                }
            }
            if recreate_pfx_link && wine_prefix == prefix {
                let link = prefix.join("pfx");
                if fs::symlink_metadata(&link).is_err()
                    && let Err(error) = std::os::unix::fs::symlink(".", &link)
                {
                    tracing::warn!(
                        "could not recreate the pfx compatibility link {}: {error}",
                        link.display()
                    );
                }
            }
            // The journal goes first: a crash after this point leaves an
            // orphan backup, never an undo of a successful rebuild.
            let _ = fs::remove_file(&journal);
            if let Err(error) = fs::remove_dir_all(&backup) {
                tracing::warn!(
                    "could not delete the old prefix backup {}: {error}",
                    backup.display()
                );
            }
            Ok(())
        }
        Err(error) => match rollback_reset(&wine_prefix, &backup, &journal) {
            Ok(()) => Err(error),
            Err(rollback) => Err(format!(
                "{error}; restoring the old prefix failed: {rollback}"
            )),
        },
    }
}

fn reset_journal_path(wine_prefix: &Path) -> PathBuf {
    let name = wine_prefix
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("prefix");
    wine_prefix.with_file_name(format!(".{name}.reset-journal"))
}

fn reset_backup_path(wine_prefix: &Path) -> PathBuf {
    let name = wine_prefix
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("prefix");
    wine_prefix.with_file_name(format!(
        ".{name}.reset-backup-{}-{}",
        std::process::id(),
        crate::util::now_unix()
    ))
}

/// Recovers either supported prefix layout: a plain prefix at the root or a
/// umu/Proton compat data root whose real prefix is `pfx`.
fn recover_prefix(prefix: &Path) -> Result<(), String> {
    recover_interrupted_reset(prefix)?;
    recover_interrupted_reset(&prefix.join("pfx"))
}

/// Restores the old prefix if a previous rebuild was interrupted (for example
/// because the launcher was closed while wineboot was running).
fn recover_interrupted_reset(wine_prefix: &Path) -> Result<(), String> {
    if fs::symlink_metadata(wine_prefix).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        // A `pfx -> .` compatibility link is not a separate prefix.
        return Ok(());
    }
    let journal = reset_journal_path(wine_prefix);
    let text = match fs::read_to_string(&journal) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(format!(
                "could not read the prefix reset journal {}: {error}",
                journal.display()
            ));
        }
    };
    let backup = PathBuf::from(text.trim());
    let safe = backup.parent() == wine_prefix.parent()
        && backup
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.contains(".reset-backup-"));
    if !safe {
        let _ = fs::remove_file(&journal);
        return Err("the prefix reset journal is invalid".to_string());
    }
    if backup.is_dir() {
        if wine_prefix.exists() {
            fs::remove_dir_all(wine_prefix).map_err(|error| {
                format!(
                    "could not remove the incomplete prefix {}: {error}",
                    wine_prefix.display()
                )
            })?;
        }
        fs::rename(&backup, wine_prefix).map_err(|error| {
            format!(
                "could not restore the old prefix from {}: {error}",
                backup.display()
            )
        })?;
        tracing::warn!(
            "restored {} after an interrupted prefix rebuild",
            wine_prefix.display()
        );
    }
    let _ = fs::remove_file(&journal);
    Ok(())
}

fn rollback_reset(wine_prefix: &Path, backup: &Path, journal: &Path) -> Result<(), String> {
    if wine_prefix.exists() {
        fs::remove_dir_all(wine_prefix).map_err(|error| {
            format!(
                "could not remove the incomplete prefix {}: {error}",
                wine_prefix.display()
            )
        })?;
    }
    fs::rename(backup, wine_prefix).map_err(|error| {
        format!(
            "could not put the old prefix back at {}: {error}",
            wine_prefix.display()
        )
    })?;
    let _ = fs::remove_file(journal);
    Ok(())
}

fn initialize_prefix(
    wine_prefix: &Path,
    compat_root: &Path,
    installation: &proton::ProtonInstallation,
    dirs: &AppDirs,
    game: &Game,
) -> Result<(), String> {
    let wine_bin = installation.path.join("files/bin");
    let _ = fs::create_dir_all(dirs.logs_dir());
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dirs.logs_dir().join("prefix-reset.log"))
        .ok();
    if let Some(log) = log.as_mut() {
        let _ = writeln!(
            log,
            "\n== rebuild {} for {}",
            wine_prefix.display(),
            game.name
        );
    }
    let log_err = log.as_ref().and_then(|log| log.try_clone().ok());

    let mut command = Command::new(wine_bin.join("wine"));
    command.args(["wineboot", "-u"]);
    prepare_wine_command(&mut command, wine_prefix, compat_root, installation);
    // Do not let wineboot prompt for Wine Mono/Gecko on a fresh prefix.
    command.env("WINEDLLOVERRIDES", "mscoree,mshtml=");
    command.stdin(Stdio::null());
    if let Some(log) = log {
        command.stdout(Stdio::from(log));
    } else {
        command.stdout(Stdio::null());
    }
    if let Some(log) = log_err {
        command.stderr(Stdio::from(log));
    } else {
        command.stderr(Stdio::null());
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not initialize the new prefix: {error}"))?;
    if let Err(error) = wait_with_timeout(&mut child, Duration::from_secs(120), "wineboot") {
        kill_wineserver(&wine_bin, wine_prefix);
        return Err(error);
    }

    let wineserver = wine_bin.join("wineserver");
    if wineserver.is_file() {
        let mut wait = Command::new(&wineserver);
        wait.arg("-w")
            .env("WINEPREFIX", wine_prefix)
            .env("WINEDEBUG", "-all")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = wait
            .spawn()
            .map_err(|error| format!("could not wait for wineserver: {error}"))?;
        if let Err(error) = wait_with_timeout(&mut child, Duration::from_secs(30), "wineserver") {
            kill_wineserver(&wine_bin, wine_prefix);
            return Err(error);
        }
    }
    Ok(())
}

fn kill_wineserver(wine_bin: &Path, wine_prefix: &Path) {
    let wineserver = wine_bin.join("wineserver");
    if wineserver.is_file() {
        let _ = Command::new(&wineserver)
            .arg("-k")
            .env("WINEPREFIX", wine_prefix)
            .env("WINEDEBUG", "-all")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn restore_user_data(backup: &Path, wine_prefix: &Path) -> Result<(), String> {
    for relative in ["drive_c/users", "drive_c/ProgramData", "dosdevices"] {
        let source = backup.join(relative);
        if source.is_dir() {
            copy_dir_all(&source, &wine_prefix.join(relative)).map_err(|error| {
                format!(
                    "could not copy {} into the new prefix: {error}",
                    source.display()
                )
            })?;
        }
    }
    for file in ["user.reg", "userdef.reg"] {
        let source = backup.join(file);
        if source.is_file() {
            let target = wine_prefix.join(file);
            match fs::read_to_string(&source) {
                Ok(text) => {
                    // The profile keeps game settings, but component DLL
                    // overrides must not survive the rebuild: the native DLLs
                    // they point at are gone. Winetricks writes them to this
                    // one global key.
                    let cleaned = strip_dll_overrides(&text);
                    write_atomic(&target, cleaned.as_bytes(), false).map_err(|error| {
                        format!(
                            "could not write {} into the new prefix: {error}",
                            target.display()
                        )
                    })?;
                }
                Err(_) => {
                    fs::copy(&source, &target).map_err(|error| {
                        format!(
                            "could not copy {} into the new prefix: {error}",
                            source.display()
                        )
                    })?;
                }
            }
        }
    }
    Ok(())
}

/// Removes the global `HKCU\Software\Wine\DllOverrides` section from a Wine
/// registry file. Other sections, including per-app settings, are kept.
fn strip_dll_overrides(text: &str) -> String {
    const HEADER: &str = r"[Software\\Wine\\DllOverrides]";
    let mut output = String::with_capacity(text.len());
    let mut skipping = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            skipping = trimmed.starts_with(HEADER);
        }
        if !skipping {
            output.push_str(line);
        }
    }
    output
}

fn copy_dir_all(source: &Path, destination: &Path) -> std::io::Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let target = destination.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else if file_type.is_file() {
            fs::copy(entry.path(), &target)?;
        } else if file_type.is_symlink() {
            let link = fs::read_link(entry.path())?;
            let _ = fs::remove_file(&target);
            std::os::unix::fs::symlink(link, &target)?;
        }
    }
    Ok(())
}

/// Installs a group in one winetricks process. A failing batch is split in
/// halves so one bad verb cannot abort the rest of the preset; a singleton
/// failure is recorded exactly like before.
#[allow(clippy::too_many_arguments)]
fn install_group(
    script: &Path,
    verbs: &[String],
    prefix: &Path,
    wine_prefix: &Path,
    installation: &proton::ProtonInstallation,
    dirs: &AppDirs,
    game: &Game,
    marker: &Path,
    failed_marker: &Path,
    done: &mut BTreeSet<String>,
    failed_set: &mut BTreeSet<String>,
    failed_verbs: &mut Vec<String>,
    report: &mut WinetricksReport,
) {
    if verbs.is_empty() {
        return;
    }
    report.ran = true;
    match run_winetricks(script, verbs, prefix, wine_prefix, installation, dirs, game) {
        Ok(()) => {
            for verb in verbs {
                done.insert(verb.clone());
                failed_set.remove(verb);
                report.verbs.push(verb.clone());
            }
            if let Err(error) = write_marker(marker, done) {
                tracing::warn!("could not write the winetricks marker: {error}");
            }
            if let Err(error) = write_marker(failed_marker, failed_set) {
                tracing::warn!("could not write the winetricks failure marker: {error}");
            }
        }
        Err(error) if verbs.len() > 1 => {
            tracing::warn!(
                "winetricks batch for {} failed: {error}; isolating the failing verb",
                game.name
            );
            let mid = verbs.len() / 2;
            install_group(
                script,
                &verbs[..mid],
                prefix,
                wine_prefix,
                installation,
                dirs,
                game,
                marker,
                failed_marker,
                done,
                failed_set,
                failed_verbs,
                report,
            );
            install_group(
                script,
                &verbs[mid..],
                prefix,
                wine_prefix,
                installation,
                dirs,
                game,
                marker,
                failed_marker,
                done,
                failed_set,
                failed_verbs,
                report,
            );
        }
        Err(error) => {
            let verb = &verbs[0];
            tracing::warn!("winetricks {verb} for {}: {error}", game.name);
            failed_set.insert(verb.clone());
            if let Err(error) = write_marker(failed_marker, failed_set) {
                tracing::warn!("could not write the winetricks failure marker: {error}");
            }
            failed_verbs.push(verb.clone());
        }
    }
}

fn prepare_wine_command(
    command: &mut Command,
    wine_prefix: &Path,
    compat_root: &Path,
    installation: &proton::ProtonInstallation,
) {
    let wine_bin = installation.path.join("files/bin");
    let wine = wine_bin.join("wine");
    command
        .env("WINEPREFIX", wine_prefix)
        .env("WINE", &wine)
        .env("WINESERVER", wine_bin.join("wineserver"))
        .env("WINELOADER", &wine)
        .env("WINEDEBUG", "-all")
        .env("STEAM_COMPAT_DATA_PATH", compat_root);
    if let Some(home) = dirs::home_dir() {
        command.env(
            "STEAM_COMPAT_CLIENT_INSTALL_PATH",
            home.join(".steam/steam"),
        );
    }
    if let Some(path) = winetricks_path(&wine_bin) {
        command.env("PATH", path);
    }
    if let Some(dll_path) = wine_dll_path(&installation.path) {
        command.env("WINEDLLPATH", dll_path);
    }
    if let Some(library_path) = wine_library_path(&installation.path) {
        command.env("LD_LIBRARY_PATH", library_path);
    }
    command.process_group(0);
}

fn wait_with_timeout(
    child: &mut std::process::Child,
    timeout: Duration,
    label: &str,
) -> Result<(), String> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                return Err(format!(
                    "{label} exited with status {}",
                    status.code().unwrap_or(-1)
                ));
            }
            Ok(None) if started.elapsed() < timeout => std::thread::sleep(POLL),
            Ok(None) => {
                terminate(child);
                return Err(format!("{label} timed out"));
            }
            Err(error) => {
                terminate(child);
                return Err(format!("could not wait for {label}: {error}"));
            }
        }
    }
}

fn run_winetricks(
    script: &Path,
    verbs: &[String],
    prefix: &Path,
    wine_prefix: &Path,
    installation: &proton::ProtonInstallation,
    dirs: &AppDirs,
    game: &Game,
) -> Result<(), String> {
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dirs.logs_dir().join("winetricks.log"))
        .map_err(|error| format!("could not open logs/winetricks.log: {error}"))?;
    writeln!(
        log,
        "\n== winetricks {} for {} in {}",
        verbs.join(" "),
        game.name,
        wine_prefix.display()
    )
    .map_err(|error| format!("could not write logs/winetricks.log: {error}"))?;
    let log_err = log
        .try_clone()
        .map_err(|error| format!("could not open logs/winetricks.log: {error}"))?;

    let mut command = Command::new(script);
    command.arg("-q");
    for verb in verbs {
        command.arg(verb);
    }
    prepare_wine_command(&mut command, wine_prefix, prefix, installation);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));

    let mut child = command
        .spawn()
        .map_err(|error| format!("could not start winetricks: {error}"))?;
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() < TIMEOUT => std::thread::sleep(POLL),
            Ok(None) => {
                terminate(&mut child);
                break None;
            }
            Err(error) => {
                terminate(&mut child);
                return Err(format!("could not wait for winetricks: {error}"));
            }
        }
    };

    match status {
        Some(status) if status.success() => Ok(()),
        Some(status) => Err(format!("exit status {}", status.code().unwrap_or(-1))),
        None => Err(format!(
            "timed out after {} minutes",
            TIMEOUT.as_secs() / 60
        )),
    }
}

fn wine_prefix(root: &Path) -> PathBuf {
    let pfx = root.join("pfx");
    if pfx.is_dir() {
        // Plain prefixes use a `pfx -> .` compatibility symlink. Treat those as
        // the root so a rebuild renames the real prefix, not the link.
        if let (Ok(target), Ok(base)) = (fs::canonicalize(&pfx), fs::canonicalize(root))
            && target == base
        {
            return root.to_path_buf();
        }
        return pfx;
    }
    if root.join("system.reg").is_file() || root.join("drive_c").is_dir() {
        return root.to_path_buf();
    }
    // umu and Proton compat data store the real Wine prefix in `pfx`; create it
    // there so the game and winetricks share the same prefix.
    pfx
}

fn needs_cabextract(verbs: &[String]) -> bool {
    verbs.iter().any(|verb| {
        let verb = verb.to_ascii_lowercase();
        verb.starts_with("vcrun")
            || verb.starts_with("d3dx")
            || verb.starts_with("d3dcompiler")
            || verb.starts_with("dotnet")
            || verb.starts_with("msxml")
            || verb.starts_with("wmp")
            || matches!(verb.as_str(), "xact" | "xinput" | "physx" | "quartz")
    })
}

fn winetricks_path(wine_bin: &Path) -> Option<std::ffi::OsString> {
    let existing = env::var_os("PATH").unwrap_or_default();
    let mut paths: Vec<PathBuf> = env::split_paths(&existing).collect();
    paths.insert(0, wine_bin.to_path_buf());
    env::join_paths(paths).ok()
}

fn wine_dll_path(proton: &Path) -> Option<std::ffi::OsString> {
    let root = proton.join("files/lib/wine");
    let mut paths = Vec::new();
    for arch in ["x86_64-unix", "i386-unix", "x86_64-windows", "i386-windows"] {
        let path = root.join(arch);
        if path.is_dir() {
            paths.push(path);
        }
    }
    if paths.is_empty() {
        return None;
    }
    env::join_paths(paths).ok()
}

fn wine_library_path(proton: &Path) -> Option<std::ffi::OsString> {
    let existing = env::var_os("LD_LIBRARY_PATH").unwrap_or_default();
    let mut paths: Vec<PathBuf> = env::split_paths(&existing).collect();
    for dir in ["files/lib64", "files/lib"] {
        let path = proton.join(dir);
        if path.is_dir() {
            paths.insert(0, path);
        }
    }
    env::join_paths(paths).ok()
}

fn terminate(child: &mut std::process::Child) {
    let pid = child.id() as i32;
    unsafe {
        libc::kill(-pid, libc::SIGTERM);
    }
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(POLL);
    }
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
    }
    let _ = child.wait();
}

fn read_marker(path: &Path) -> BTreeSet<String> {
    fs::read_to_string(path)
        .map(|text| {
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn write_marker(path: &Path, verbs: &BTreeSet<String>) -> std::io::Result<()> {
    let mut text = String::new();
    for verb in verbs {
        text.push_str(verb);
        text.push('\n');
    }
    write_atomic(path, text.as_bytes(), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verb_list_is_cleaned_and_deduplicated() {
        assert_eq!(
            parse_verbs("winetricks -q vcrun2022  d3dx9\tvcrun2022 bad;verb dotnet48"),
            vec![
                "vcrun2022".to_string(),
                "d3dx9".to_string(),
                "dotnet48".to_string()
            ]
        );
    }

    #[test]
    fn marker_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(MARKER);
        let mut verbs = BTreeSet::new();
        verbs.insert("vcrun2022".to_string());
        verbs.insert("d3dx9".to_string());
        write_marker(&path, &verbs).unwrap();
        assert_eq!(read_marker(&path), verbs);
    }

    #[test]
    fn cabextract_is_required_for_common_verbs() {
        assert!(needs_cabextract(&["vcrun2022".to_string()]));
        assert!(needs_cabextract(&["d3dx9".to_string()]));
        assert!(!needs_cabextract(&["corefonts".to_string()]));
    }

    #[test]
    fn manual_install_can_reinstall_an_installed_verb() {
        let verbs = vec!["vcrun2022".to_string()];
        let installed = BTreeSet::from(["vcrun2022".to_string()]);
        let failed = BTreeSet::new();
        assert!(verbs_to_install(&verbs, &installed, &failed, true, false).is_empty());
        assert_eq!(
            verbs_to_install(&verbs, &installed, &failed, true, true),
            verbs
        );
    }

    #[test]
    fn effective_verbs_follow_game_then_global_without_hidden_defaults() {
        assert_eq!(
            effective_verbs_text(Some("dotnet48"), "vcrun2022"),
            vec!["dotnet48".to_string()]
        );
        assert_eq!(
            effective_verbs_text(None, "vcrun2010"),
            vec!["vcrun2010".to_string()]
        );
        assert!(effective_verbs_text(None, "").is_empty());
        assert!(effective_verbs_text(None, "   ").is_empty());
        assert_eq!(
            effective_verbs_text(Some("  "), "vcrun2010"),
            vec!["vcrun2010".to_string()]
        );
    }

    #[test]
    fn presets_are_recognized_by_their_verb_list() {
        assert_eq!(
            preset_for_text(Preset::Common.verbs()),
            Some(Preset::Common)
        );
        assert_eq!(
            preset_for_text(Preset::Aggressive.verbs()),
            Some(Preset::Aggressive)
        );
        assert_eq!(preset_for_text("dotnet48"), None);
    }

    #[test]
    fn failed_verbs_are_skipped_automatically_but_retried_manually() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = AppDirs::from_root(&dir.path().join("data"));
        let prefix = dir.path().join("prefix");
        fs::create_dir_all(prefix.join("pfx")).unwrap();
        let mut game = Game::new(
            "local:test",
            "Test",
            crate::model::Source::Local,
            LaunchMode::Umu,
        );
        game.prefix = Some(prefix.clone());
        let verbs = vec![
            "vcrun2022".to_string(),
            "dotnet40".to_string(),
            "d3dx9".to_string(),
        ];
        let mut installed = BTreeSet::new();
        installed.insert("vcrun2022".to_string());
        write_marker(&prefix.join("pfx").join(MARKER), &installed).unwrap();
        let mut failed = BTreeSet::new();
        failed.insert("dotnet40".to_string());
        write_marker(&prefix.join("pfx").join(FAILED), &failed).unwrap();
        let settings = Settings::default();
        assert_eq!(
            pending_verbs(&game, &settings, &dirs, &verbs, false),
            vec!["d3dx9".to_string()]
        );
        assert_eq!(
            pending_verbs(&game, &settings, &dirs, &verbs, true),
            vec!["dotnet40".to_string(), "d3dx9".to_string()]
        );
    }

    #[test]
    fn compat_data_uses_the_pfx_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("compat");
        fs::create_dir_all(root.join("pfx")).unwrap();
        fs::create_dir_all(root.join("drive_c")).unwrap();
        assert_eq!(wine_prefix(&root), root.join("pfx"));

        let plain = dir.path().join("plain");
        fs::create_dir_all(plain.join("drive_c")).unwrap();
        assert_eq!(wine_prefix(&plain), plain);

        let fresh = dir.path().join("fresh");
        assert_eq!(wine_prefix(&fresh), fresh.join("pfx"));
    }

    #[test]
    fn plain_prefix_symlink_is_treated_as_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("plain");
        fs::create_dir_all(root.join("drive_c")).unwrap();
        fs::write(root.join("system.reg"), b"").unwrap();
        std::os::unix::fs::symlink(".", root.join("pfx")).unwrap();
        assert_eq!(wine_prefix(&root), root);
    }

    #[test]
    fn dll_override_section_is_removed_from_the_restored_registry() {
        let text = "WINE REGISTRY Version 2\n\
                    [Software\\\\Wine\\\\DllOverrides] 123\n\
                    \"d3dx9_43\"=\"native\"\n\
                    \"vcrun2022\"=\"native,builtin\"\n\
                    \n\
                    [Software\\\\Game\\\\Settings] 456\n\
                    \"save\"=\"keep\"\n";
        let cleaned = strip_dll_overrides(text);
        assert!(!cleaned.contains("DllOverrides"));
        assert!(!cleaned.contains("d3dx9_43"));
        assert!(cleaned.contains("[Software\\\\Game\\\\Settings]"));
        assert!(cleaned.contains("\"save\"=\"keep\""));
    }

    #[test]
    fn sync_plan_skips_installed_verbs_and_marks_the_removed_ones() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = AppDirs::from_root(&dir.path().join("data"));
        let prefix = dir.path().join("prefix");
        fs::create_dir_all(prefix.join("pfx").join("drive_c")).unwrap();
        let mut game = Game::new(
            "local:test",
            "Test",
            crate::model::Source::Local,
            LaunchMode::Umu,
        );
        game.prefix = Some(prefix.clone());
        game.executable = Some(dir.path().join("game/Test.exe"));
        let installed = BTreeSet::from(["vcrun2022".to_string(), "d3dx9".to_string()]);
        write_marker(&prefix.join("pfx").join(MARKER), &installed).unwrap();
        let failed = BTreeSet::from(["d3dcompiler_47".to_string()]);
        write_marker(&prefix.join("pfx").join(FAILED), &failed).unwrap();

        let mut settings = Settings {
            winetricks_verbs: String::new(),
            ..Default::default()
        };
        let plan = sync_plan(&game, &settings, &dirs, false).unwrap();
        assert!(plan.pending.is_empty());
        assert_eq!(
            plan.stale,
            vec!["d3dx9".to_string(), "vcrun2022".to_string()]
        );

        settings.winetricks_verbs = "vcrun2022".to_string();
        let plan = sync_plan(&game, &settings, &dirs, false).unwrap();
        assert_eq!(plan.stale, vec!["d3dx9".to_string()]);
        // A rebuild clears the marker, so the selected verb is installed again.
        assert_eq!(plan.pending, vec!["vcrun2022".to_string()]);

        settings.winetricks_verbs = "vcrun2022 d3dx9 d3dcompiler_47".to_string();
        let plan = sync_plan(&game, &settings, &dirs, false).unwrap();
        assert!(plan.stale.is_empty());
        assert!(plan.pending.is_empty());
        assert!(plan.desired.contains(&"d3dcompiler_47".to_string()));

        settings.winetricks_verbs = "vcrun2022 d3dx9 d3dcompiler_47 dotnet48".to_string();
        let plan = sync_plan(&game, &settings, &dirs, false).unwrap();
        assert!(plan.stale.is_empty());
        assert_eq!(plan.pending, vec!["dotnet48".to_string()]);
        let retry = sync_plan(&game, &settings, &dirs, true).unwrap();
        assert_eq!(
            retry.pending,
            vec!["d3dcompiler_47".to_string(), "dotnet48".to_string()]
        );
    }

    #[test]
    fn sync_rebuilds_the_prefix_and_preserves_user_data() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = AppDirs::from_root(&dir.path().join("data"));
        let prefix = dir.path().join("prefix");
        let old_prefix = prefix.join("pfx");
        let documents = old_prefix.join("drive_c/users/steamuser/Documents");
        fs::create_dir_all(&documents).unwrap();
        fs::create_dir_all(old_prefix.join("drive_c/windows/system32")).unwrap();
        fs::write(documents.join("save.dat"), b"progress").unwrap();
        fs::write(old_prefix.join("drive_c/windows/system32/junk.dll"), b"old").unwrap();
        fs::write(
            old_prefix.join("user.reg"),
            "WINE REGISTRY Version 2\n\
             [Software\\\\Wine\\\\DllOverrides] 123\n\
             \"d3dx9_43\"=\"native\"\n\
             \n\
             [Software\\\\Game\\\\Settings] 456\n\
             \"save\"=\"keep\"\n",
        )
        .unwrap();
        let installed = BTreeSet::from(["vcrun2022".to_string(), "d3dx9".to_string()]);
        write_marker(&old_prefix.join(MARKER), &installed).unwrap();

        let exe = dir.path().join("game/Test.exe");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, b"").unwrap();
        let mut game = Game::new(
            "local:test",
            "Test",
            crate::model::Source::Local,
            LaunchMode::Umu,
        );
        game.prefix = Some(prefix.clone());
        game.executable = Some(exe);

        let proton = dir.path().join("proton");
        fake_proton(&proton, 0);
        let settings = Settings {
            proton_path: Some(proton),
            winetricks_verbs: String::new(),
            ..Default::default()
        };

        let report = sync(&game, &settings, &dirs, false);
        assert_eq!(report.error, None);
        assert!(report.reset);
        assert_eq!(
            report.removed,
            vec!["d3dx9".to_string(), "vcrun2022".to_string()]
        );
        assert_eq!(
            fs::read(prefix.join("pfx/drive_c/users/steamuser/Documents/save.dat")).unwrap(),
            b"progress"
        );
        let registry = fs::read_to_string(prefix.join("pfx/user.reg")).unwrap();
        assert!(registry.contains("\"save\"=\"keep\""));
        assert!(!registry.contains("d3dx9_43"));
        assert!(
            !prefix
                .join("pfx/drive_c/windows/system32/junk.dll")
                .exists()
        );
        assert!(read_marker(&prefix.join("pfx").join(MARKER)).is_empty());
    }

    #[test]
    fn sync_rebuilds_a_plain_prefix_and_keeps_its_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = AppDirs::from_root(&dir.path().join("data"));
        let prefix = dir.path().join("plain");
        fs::create_dir_all(prefix.join("drive_c/users/steamuser/Documents")).unwrap();
        fs::create_dir_all(prefix.join("drive_c/windows/system32")).unwrap();
        fs::write(
            prefix.join("drive_c/users/steamuser/Documents/save.dat"),
            b"progress",
        )
        .unwrap();
        fs::write(prefix.join("drive_c/windows/system32/junk.dll"), b"old").unwrap();
        fs::write(prefix.join("system.reg"), b"OLD").unwrap();
        fs::write(prefix.join("user.reg"), b"WINE REGISTRY Version 2\n").unwrap();
        fs::write(prefix.join("config_info"), b"CachyOS-11.0").unwrap();
        fs::write(prefix.join("version"), b"CachyOS-11.0").unwrap();
        std::os::unix::fs::symlink(".", prefix.join("pfx")).unwrap();
        let installed = BTreeSet::from(["vcrun2022".to_string()]);
        write_marker(&prefix.join(MARKER), &installed).unwrap();

        let exe = dir.path().join("game/Test.exe");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, b"").unwrap();
        let mut game = Game::new(
            "local:test",
            "Test",
            crate::model::Source::Local,
            LaunchMode::Umu,
        );
        game.prefix = Some(prefix.clone());
        game.executable = Some(exe);
        let proton = dir.path().join("proton");
        fake_proton(&proton, 0);
        let settings = Settings {
            proton_path: Some(proton),
            winetricks_verbs: String::new(),
            ..Default::default()
        };

        let report = sync(&game, &settings, &dirs, false);
        assert_eq!(report.error, None);
        assert!(report.reset);
        assert_eq!(
            fs::read(prefix.join("drive_c/users/steamuser/Documents/save.dat")).unwrap(),
            b"progress"
        );
        assert_eq!(
            fs::read(prefix.join("config_info")).unwrap(),
            b"CachyOS-11.0"
        );
        assert_eq!(fs::read(prefix.join("version")).unwrap(), b"CachyOS-11.0");
        assert!(!prefix.join("drive_c/windows/system32/junk.dll").exists());
        assert!(prefix.join("pfx").is_symlink());
        assert!(read_marker(&prefix.join(MARKER)).is_empty());
    }

    #[test]
    fn a_failed_rebuild_restores_the_old_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = AppDirs::from_root(&dir.path().join("data"));
        let prefix = dir.path().join("prefix");
        let old_prefix = prefix.join("pfx");
        fs::create_dir_all(old_prefix.join("drive_c/users/steamuser")).unwrap();
        fs::write(
            old_prefix.join("drive_c/users/steamuser/save.dat"),
            b"progress",
        )
        .unwrap();
        fs::write(old_prefix.join("system.reg"), b"OLD").unwrap();

        let exe = dir.path().join("game/Test.exe");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, b"").unwrap();
        let mut game = Game::new(
            "local:test",
            "Test",
            crate::model::Source::Local,
            LaunchMode::Umu,
        );
        game.prefix = Some(prefix.clone());
        game.executable = Some(exe);

        let proton = dir.path().join("proton");
        fake_proton(&proton, 1);
        let settings = Settings {
            proton_path: Some(proton),
            winetricks_verbs: String::new(),
            ..Default::default()
        };

        assert!(reset_prefix(&game, &settings, &dirs).is_err());
        assert_eq!(
            fs::read(old_prefix.join("drive_c/users/steamuser/save.dat")).unwrap(),
            b"progress"
        );
        assert_eq!(fs::read(old_prefix.join("system.reg")).unwrap(), b"OLD");
    }

    #[test]
    fn interrupted_rebuild_is_recovered() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("prefix");
        let backup = dir.path().join(".prefix.reset-backup-1-2");
        fs::create_dir_all(backup.join("drive_c")).unwrap();
        fs::write(backup.join("drive_c/save.dat"), b"progress").unwrap();
        fs::write(backup.join("system.reg"), b"OLD").unwrap();
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("partial"), b"new").unwrap();
        let journal = reset_journal_path(&root);
        fs::write(&journal, backup.display().to_string()).unwrap();

        recover_prefix(&root).unwrap();
        assert_eq!(
            fs::read(root.join("drive_c/save.dat")).unwrap(),
            b"progress"
        );
        assert!(!root.join("partial").exists());
        assert!(!journal.exists());
    }

    fn fake_proton(root: &Path, exit_code: i32) {
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir_all(root.join("files/bin")).unwrap();
        fs::write(root.join("proton"), b"").unwrap();
        let wine = root.join("files/bin/wine");
        fs::write(
            &wine,
            format!(
                "#!/bin/sh\n\
                 if [ {exit_code} -ne 0 ]; then exit {exit_code}; fi\n\
                 mkdir -p \"$WINEPREFIX/drive_c/users/steamuser/Documents\"\n\
                 printf NEW > \"$WINEPREFIX/user.reg\"\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&wine, fs::Permissions::from_mode(0o755)).unwrap();
        let wineserver = root.join("files/bin/wineserver");
        fs::write(&wineserver, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&wineserver, fs::Permissions::from_mode(0o755)).unwrap();
    }
}
