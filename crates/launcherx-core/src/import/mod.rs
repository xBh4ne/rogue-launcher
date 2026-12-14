// SPDX-License-Identifier: GPL-3.0-or-later

//! Game discovery for Steam, Epic Games and user selected folders.
//!
//! Every importer returns [`Game`] values that are merged into the library by
//! [`crate::library::Library`], which keeps user edits intact.

pub mod epic;
pub mod local;
pub mod steam;

use std::collections::HashSet;

use crate::model::Game;
use crate::settings::Settings;

#[derive(Debug, Clone, Default)]
pub struct ImportReport {
    pub games: Vec<Game>,
    pub warnings: Vec<String>,
}

impl ImportReport {
    pub fn extend(&mut self, other: ImportReport) {
        self.games.extend(other.games);
        self.warnings.extend(other.warnings);
    }
}

/// Same scan, reporting one step per enabled source. The number of games is
/// only known at the end, so the progress unit is the source, not a game.
pub fn scan_all_with_progress(
    settings: &Settings,
    mut progress: impl FnMut(usize, usize),
) -> ImportReport {
    let started = std::time::Instant::now();
    let total = usize::from(settings.scan_steam)
        + usize::from(settings.scan_epic)
        + usize::from(settings.scan_local);
    let mut done = 0usize;
    let mut report = ImportReport::default();
    if settings.scan_steam {
        match steam::import() {
            Ok(mut import) => {
                if import.games.is_empty() {
                    import
                        .warnings
                        .push("No installed Steam games were found".to_string());
                }
                report.extend(import);
            }
            Err(error) => report
                .warnings
                .push(format!("Steam import skipped: {error}")),
        }
        done += 1;
        progress(done, total);
    }
    if settings.scan_epic {
        match epic::import(settings) {
            Ok(import) => report.extend(import),
            Err(error) => report
                .warnings
                .push(format!("Epic import skipped: {error}")),
        }
        done += 1;
        progress(done, total);
    }
    if settings.scan_local {
        report.extend(local::import(&settings.local_library_dirs));
        done += 1;
        progress(done, total);
    }
    report.games = dedupe(report.games);
    tracing::info!(
        "scan finished in {:?} with {} games",
        started.elapsed(),
        report.games.len()
    );
    report
}

/// Removes duplicates that two importers may find (for example a local folder
/// inside another local library) keeping user-visible order stable.
pub(crate) fn dedupe(games: Vec<Game>) -> Vec<Game> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::with_capacity(games.len());
    for game in games {
        if seen.insert(game.id.clone()) {
            out.push(game);
        }
    }
    out
}
