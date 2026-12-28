// SPDX-License-Identifier: GPL-3.0-or-later

//! Messages sent from background threads to the GTK main loop.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use rogue_launcher_core::artwork::ArtworkPaths;
use rogue_launcher_core::import::ImportReport;
use rogue_launcher_core::sgdb::GridType;

use crate::game_session::SessionEvent;

/// One decoded animation frame, ready to become a `GdkMemoryTexture`.
#[derive(Debug, Clone)]
pub struct CoverFrame {
    pub game_id: String,
    /// Tile generation that produced the frame; stale frames are ignored.
    pub generation: u64,
    pub width: i32,
    pub height: i32,
    pub stride: usize,
    pub has_alpha: bool,
    /// RGBA/RGB pixels shared with the decoded frame cache; cloning the bytes
    /// only bumps a reference count, so playback copies no pixel data.
    pub bytes: glib::Bytes,
}

/// Live state of a cover update, sent after every meaningful step.
#[derive(Debug, Clone)]
pub struct CoverProgress {
    pub done: usize,
    pub total: usize,
}

/// Final report of a cover update.
#[derive(Debug, Clone)]
pub struct CoverSummary {
    pub total: usize,
    pub processed: usize,
    pub found: usize,
    pub not_found: usize,
    pub errors: usize,
    /// Number of covers downloaded from each source, in display order.
    pub sources: BTreeMap<String, usize>,
    /// Games that ended without a cover, as `(game id, title)`.
    pub missing: Vec<(String, String)>,
    pub duration: Duration,
    pub cancelled: bool,
}

/// Which view requested a cover thumbnail.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CoverTarget {
    /// Grid tile, identified by game id.
    Grid(String),
    /// Big Picture card or detail artwork, identified by game id.
    BigPicture(String),
}

#[derive(Debug)]
pub enum Job {
    /// Library scan finished.
    Scanned(ImportReport),
    /// The background folder watcher noticed a change under a configured
    /// local root that filesystem events did not deliver.
    LibraryFoldersChanged,
    /// One enabled import source finished (source-based progress).
    ScanProgress { done: usize, total: usize },
    /// An animated cover frame was decoded in a worker thread.
    CoverFrame(CoverFrame),
    /// A frame worker finished preparing its frames and started playback.
    /// Used to bound how many covers are decoded at the same time while all
    /// visible ones keep playing.
    AnimationReady { token: u64 },
    /// A scaled cover thumbnail was produced (or failed) in a worker thread.
    CoverThumb {
        target: CoverTarget,
        generation: u64,
        path: Option<PathBuf>,
    },
    /// An animation worker exited and released its frame budget slot.
    AnimationEnded { token: u64 },
    /// A cover was downloaded or removed; `path` and `error` both `None` with
    /// a `kind` removes only that cover kind, without one it clears both.
    Cover {
        game_id: String,
        kind: Option<GridType>,
        path: Option<PathBuf>,
        error: Option<String>,
    },
    /// A blurred contextual backdrop was prepared (or failed).
    Backdrop {
        game_id: String,
        generation: u64,
        path: Option<PathBuf>,
    },
    /// A heavily blurred copy of the hero, used by the Home glass panel.
    HomeBlur {
        game_id: String,
        generation: u64,
        path: Option<PathBuf>,
    },
    /// Per-game Big Picture palette sampled from its cover.
    CoverColors {
        game_id: String,
        generation: u64,
        palette: Option<crate::dynamic_theme::Palette>,
    },
    /// SteamGridDB hero/logo/icon assets were resolved (or failed).
    Artwork {
        game_id: String,
        paths: ArtworkPaths,
        error: Option<String>,
    },
    /// Live cover update state.
    CoverProgress(CoverProgress),
    /// Final cover update report.
    CoverSummary(CoverSummary),
    /// A local game folder was removed (or failed to be removed). The library
    /// entry is updated on the main thread only after the files are gone.
    GameRemoved {
        game_id: String,
        name: String,
        folder_error: Option<String>,
        prefix_error: Option<String>,
    },
    /// A game process was started (or failed to start).
    Launched {
        game_id: String,
        error: Option<String>,
        pid: Option<u32>,
    },
    /// Background game-session monitor transition.
    GameSession(SessionEvent),
    /// One-line desktop status event from any thread.
    Status(crate::status::StatusEvent),
    /// Progress text for a launch that is still preparing (component install).
    LaunchStatus { game_id: String, message: String },
}

/// Producer side of the job channel. Cloning shares the wakeup pipe.
#[derive(Clone)]
pub struct Sender {
    tx: std::sync::mpsc::Sender<Job>,
    wake: Option<std::sync::Arc<std::os::fd::OwnedFd>>,
}

/// Consumer side, drained by the main loop when the wakeup pipe is readable.
pub struct Receiver {
    rx: std::sync::mpsc::Receiver<Job>,
    wakeup: Option<crate::wakeup::Wakeup>,
}

impl Sender {
    /// Sends a job and wakes the main loop. The `mpsc` result is preserved so
    /// callers keep their current error handling.
    #[allow(clippy::result_large_err)]
    pub fn send(&self, job: Job) -> Result<(), std::sync::mpsc::SendError<Job>> {
        let result = self.tx.send(job);
        if result.is_ok()
            && let Some(wake) = &self.wake
        {
            crate::wakeup::write_byte(std::os::fd::AsRawFd::as_raw_fd(wake.as_ref()));
        }
        result
    }
}

impl Receiver {
    pub fn try_recv(&self) -> Result<Job, std::sync::mpsc::TryRecvError> {
        self.rx.try_recv()
    }

    /// Blocking receive with timeout, used by tests that drive the monitor
    /// directly.
    #[cfg(test)]
    pub fn recv_timeout(
        &self,
        timeout: std::time::Duration,
    ) -> Result<Job, std::sync::mpsc::RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }

    /// Watches the wakeup pipe on the main loop. `None` when the pipe could
    /// not be created and the caller must keep polling.
    pub fn watch(&self, mut callback: impl FnMut() + 'static) -> Option<crate::wakeup::Watch> {
        self.wakeup.as_ref().and_then(|wakeup| {
            wakeup.watch(move || {
                callback();
                true
            })
        })
    }

    /// Discards pending wakeups. Call before draining `try_recv`.
    pub fn clear_wakeup(&self) {
        if let Some(wakeup) = &self.wakeup {
            wakeup.clear();
        }
    }
}

pub fn channel() -> (Sender, Receiver) {
    let (tx, rx) = std::sync::mpsc::channel();
    match crate::wakeup::Wakeup::new() {
        Some(wakeup) => {
            let sender = Sender {
                tx,
                wake: Some(wakeup.writer()),
            };
            (
                sender,
                Receiver {
                    rx,
                    wakeup: Some(wakeup),
                },
            )
        }
        // Out of file descriptors: keep the channel and let the caller poll.
        None => (Sender { tx, wake: None }, Receiver { rx, wakeup: None }),
    }
}
