// SPDX-License-Identifier: GPL-3.0-or-later

//! Read-only game information for the per-game editor.
//!
//! The derivation is deliberately independent from GTK: the same table can be
//! tested headlessly and the UI only has to render the result.

use std::path::Path;

use crate::model::{Game, LaunchMode, Source, meta};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Steam,
    Epic,
    Local,
}

impl Origin {
    pub fn icon_name(self) -> &'static str {
        match self {
            Origin::Steam => "steam-symbolic",
            Origin::Epic => "epic-symbolic",
            Origin::Local => "folder-symbolic",
        }
    }

    pub fn i18n_key(self) -> &'static str {
        match self {
            Origin::Steam => "steam",
            Origin::Epic => "epic",
            Origin::Local => "local_single",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System {
    Windows,
    Linux,
}

impl System {
    pub fn i18n_key(self) -> &'static str {
        match self {
            System::Windows => "windows",
            System::Linux => "linux",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Proton,
    EpicGames,
    Native,
}

impl Engine {
    pub fn i18n_key(self) -> &'static str {
        match self {
            Engine::Proton => "engine_proton",
            Engine::EpicGames => "engine_epic",
            Engine::Native => "engine_native",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Runtime {
    pub system: System,
    pub engine: Engine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attention {
    ExecutableMissing,
    PlatformUnknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InfoView {
    pub origin: Origin,
    pub runtime: Option<Runtime>,
    pub online_fix: bool,
    pub attention: Option<Attention>,
}

#[derive(Debug, Clone, Copy)]
pub struct GameInfoInput<'a> {
    pub source: Source,
    pub platform: Option<&'a str>,
    pub executable: Option<&'a Path>,
    pub online_fix: bool,
    pub launch_mode: LaunchMode,
}

impl<'a> GameInfoInput<'a> {
    pub fn from_game(game: &'a Game) -> Self {
        Self {
            source: game.source,
            platform: game.meta_str(meta::PLATFORM),
            executable: game.executable.as_deref(),
            online_fix: game.online_fix,
            launch_mode: game.effective_launch_mode(),
        }
    }
}

/// Derives the read-only info card model. Incoherent stored data never panics;
/// it is logged and resolved to the most useful literal value.
pub fn info_view(input: &GameInfoInput) -> InfoView {
    let origin = match input.source {
        Source::Steam => Origin::Steam,
        Source::Epic => Origin::Epic,
        Source::Local => Origin::Local,
    };
    let mut view = InfoView {
        origin,
        runtime: None,
        online_fix: false,
        attention: None,
    };

    match input.source {
        Source::Steam => {
            if input.platform != Some("windows") {
                tracing::debug!(
                    platform = ?input.platform,
                    "Steam info: using canonical Windows runtime"
                );
            }
            // Steam can only run through its own client, which uses Proton for
            // our Windows imports. Online-fix is intentionally not a badge for
            // store games.
            view.runtime = Some(Runtime {
                system: System::Windows,
                engine: Engine::Proton,
            });
        }
        Source::Epic => {
            if input.platform != Some("windows") {
                tracing::debug!(
                    platform = ?input.platform,
                    "Epic info: using canonical Windows runtime"
                );
            }
            let engine = match input.launch_mode {
                LaunchMode::Umu => Engine::Proton,
                _ => Engine::EpicGames,
            };
            view.runtime = Some(Runtime {
                system: System::Windows,
                engine,
            });
        }
        Source::Local => {
            let Some(executable) = input.executable else {
                view.attention = Some(if input.platform.is_none() {
                    Attention::PlatformUnknown
                } else {
                    Attention::ExecutableMissing
                });
                return view;
            };
            let exe_windows = is_windows_executable(executable);
            let platform_windows = input.platform == Some("windows");
            let platform_linux = input.platform == Some("linux");
            if (platform_windows && !exe_windows) || (platform_linux && exe_windows) {
                tracing::debug!(
                    platform = ?input.platform,
                    executable = %executable.display(),
                    "Local info: executable kind conflicts with stored platform; using executable"
                );
            }
            let system = if exe_windows {
                System::Windows
            } else {
                System::Linux
            };
            let engine = if exe_windows {
                Engine::Proton
            } else {
                Engine::Native
            };
            view.runtime = Some(Runtime { system, engine });
            view.online_fix = input.online_fix && exe_windows;
            if input.online_fix && !exe_windows {
                tracing::debug!(
                    executable = %executable.display(),
                    "Local info: ignoring online-fix on a Linux executable"
                );
            }
        }
    }

    view
}

fn is_windows_executable(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn input<'a>(
        source: Source,
        platform: Option<&'a str>,
        executable: Option<&str>,
        online_fix: bool,
        launch_mode: LaunchMode,
    ) -> GameInfoInput<'a> {
        // The returned executable path must outlive the input; tests use a
        // leaked boxed path because they are short-lived and self-contained.
        let executable = executable.map(|path| &*Box::leak(PathBuf::from(path).into_boxed_path()));
        GameInfoInput {
            source,
            platform,
            executable,
            online_fix,
            launch_mode,
        }
    }

    fn runtime(system: System, engine: Engine) -> Option<Runtime> {
        Some(Runtime { system, engine })
    }

    #[test]
    fn table_steam_windows_proton() {
        let view = info_view(&input(
            Source::Steam,
            Some("windows"),
            None,
            true,
            LaunchMode::Steam,
        ));
        assert_eq!(view.origin, Origin::Steam);
        assert_eq!(view.runtime, runtime(System::Windows, Engine::Proton));
        assert!(!view.online_fix);
        assert_eq!(view.attention, None);
    }

    #[test]
    fn table_epic_windows_epic_games() {
        let view = info_view(&input(
            Source::Epic,
            Some("windows"),
            None,
            false,
            LaunchMode::Epic,
        ));
        assert_eq!(view.origin, Origin::Epic);
        assert_eq!(view.runtime, runtime(System::Windows, Engine::EpicGames));
        assert!(!view.online_fix);
        assert_eq!(view.attention, None);
    }

    #[test]
    fn table_epic_windows_proton() {
        let view = info_view(&input(
            Source::Epic,
            Some("windows"),
            None,
            true,
            LaunchMode::Umu,
        ));
        assert_eq!(view.origin, Origin::Epic);
        assert_eq!(view.runtime, runtime(System::Windows, Engine::Proton));
        assert!(!view.online_fix);
        assert_eq!(view.attention, None);
    }

    #[test]
    fn table_local_windows_proton_without_fix() {
        let view = info_view(&input(
            Source::Local,
            Some("windows"),
            Some("/games/Game.exe"),
            false,
            LaunchMode::Umu,
        ));
        assert_eq!(view.origin, Origin::Local);
        assert_eq!(view.runtime, runtime(System::Windows, Engine::Proton));
        assert!(!view.online_fix);
        assert_eq!(view.attention, None);
    }

    #[test]
    fn table_local_windows_proton_with_fix() {
        let view = info_view(&input(
            Source::Local,
            Some("windows"),
            Some("/games/Game.exe"),
            true,
            LaunchMode::Umu,
        ));
        assert_eq!(view.runtime, runtime(System::Windows, Engine::Proton));
        assert!(view.online_fix);
        assert_eq!(view.attention, None);
    }

    #[test]
    fn table_local_windows_missing_executable() {
        let view = info_view(&input(
            Source::Local,
            Some("windows"),
            None,
            false,
            LaunchMode::Umu,
        ));
        assert_eq!(view.origin, Origin::Local);
        assert_eq!(view.runtime, None);
        assert_eq!(view.attention, Some(Attention::ExecutableMissing));
    }

    #[test]
    fn table_local_linux_native() {
        let view = info_view(&input(
            Source::Local,
            Some("linux"),
            Some("/games/game"),
            false,
            LaunchMode::Native,
        ));
        assert_eq!(view.origin, Origin::Local);
        assert_eq!(view.runtime, runtime(System::Linux, Engine::Native));
        assert!(!view.online_fix);
        assert_eq!(view.attention, None);
    }

    #[test]
    fn table_local_unknown_missing() {
        let view = info_view(&input(Source::Local, None, None, false, LaunchMode::Umu));
        assert_eq!(view.origin, Origin::Local);
        assert_eq!(view.runtime, None);
        assert_eq!(view.attention, Some(Attention::PlatformUnknown));
    }

    #[test]
    fn incoherent_store_platform_falls_back_to_windows() {
        let steam = info_view(&input(
            Source::Steam,
            Some("linux"),
            None,
            true,
            LaunchMode::Umu,
        ));
        assert_eq!(steam.runtime, runtime(System::Windows, Engine::Proton));
        assert!(!steam.online_fix);

        let epic = info_view(&input(
            Source::Epic,
            Some("linux"),
            None,
            true,
            LaunchMode::Umu,
        ));
        assert_eq!(epic.runtime, runtime(System::Windows, Engine::Proton));
        assert!(!epic.online_fix);
    }

    #[test]
    fn incoherent_local_binary_kind_wins() {
        let linux_with_exe = info_view(&input(
            Source::Local,
            Some("linux"),
            Some("/games/Game.exe"),
            true,
            LaunchMode::Umu,
        ));
        assert_eq!(
            linux_with_exe.runtime,
            runtime(System::Windows, Engine::Proton)
        );
        assert!(linux_with_exe.online_fix);

        let windows_with_elf = info_view(&input(
            Source::Local,
            Some("windows"),
            Some("/games/game"),
            true,
            LaunchMode::Native,
        ));
        assert_eq!(
            windows_with_elf.runtime,
            runtime(System::Linux, Engine::Native)
        );
        assert!(!windows_with_elf.online_fix);
    }
}
