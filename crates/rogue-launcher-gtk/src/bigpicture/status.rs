// SPDX-License-Identifier: GPL-3.0-or-later

//! Shared presentation of a game's lifecycle state.
//!
//! Home, Detail and the grid cards all show the same launching/running/stopping
//! state with different labels. Keeping the mapping in one place guarantees the
//! three surfaces can never disagree about the text, colour or play availability.

use rogue_launcher_core::i18n::{self, Lang};

use crate::app::GameStatus;

/// Every CSS class a status overlay can carry, in one place so switching state
/// always replaces the previous one.
pub(crate) const CLASSES: [&str; 5] = [
    "bp-status-idle",
    "bp-status-launching",
    "bp-status-running",
    "bp-status-stopping",
    "bp-status-error",
];

pub(crate) struct StatusVisual {
    pub(crate) text: &'static str,
    /// CSS class that carries the status colour.
    pub(crate) class: &'static str,
    pub(crate) play_label: &'static str,
    pub(crate) play_enabled: bool,
    pub(crate) idle: bool,
}

pub(crate) fn visual(lang: Lang, status: GameStatus) -> StatusVisual {
    match status {
        GameStatus::Idle => StatusVisual {
            text: i18n::tr(lang, "bp_status_idle"),
            class: "bp-status-idle",
            play_label: i18n::tr(lang, "bp_play"),
            play_enabled: true,
            idle: true,
        },
        GameStatus::Launching => StatusVisual {
            text: i18n::tr(lang, "bp_status_launching"),
            class: "bp-status-launching",
            play_label: i18n::tr(lang, "bp_launching"),
            play_enabled: false,
            idle: false,
        },
        GameStatus::Running => StatusVisual {
            text: i18n::tr(lang, "bp_status_running"),
            class: "bp-status-running",
            play_label: i18n::tr(lang, "bp_running"),
            play_enabled: false,
            idle: false,
        },
        GameStatus::Stopping => StatusVisual {
            text: i18n::tr(lang, "bp_status_stopping"),
            class: "bp-status-stopping",
            play_label: i18n::tr(lang, "bp_stopping"),
            play_enabled: false,
            idle: false,
        },
        GameStatus::Error => StatusVisual {
            text: i18n::tr(lang, "bp_status_error"),
            class: "bp-status-error",
            play_label: i18n::tr(lang, "bp_play"),
            play_enabled: true,
            idle: false,
        },
    }
}
