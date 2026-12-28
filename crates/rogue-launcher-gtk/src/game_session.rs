// SPDX-License-Identifier: GPL-3.0-or-later

//! Game session lifecycle monitor.
//!
//! The launcher must know when a launched game really starts and, more
//! importantly, when it really exits. Launching a game usually involves a
//! wrapper (Steam, Epic, umu-run, Proton) whose top-level process can exit long
//! before the game does. We therefore watch the game install tree (and, when
//! needed, a command-line marker such as Steam's `AppId=<id>`) on a background
//! thread and report transitions to the GTK main loop through the shared job
//! channel. The main thread never scans `/proc` itself.

use std::process::Child;
use std::time::{Duration, Instant};

use rogue_launcher_core::util::{self, ProcessRoot};

use crate::jobs::{Job, Sender};

/// How often the background monitor inspects `/proc`.
const POLL: Duration = Duration::from_secs(1);
/// A direct child that exits before the game appears is an immediate failure.
const EARLY_EXIT_GRACE: Duration = Duration::from_secs(5);
/// Store wrappers can take a long time before the real game appears.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(60);
/// Missing processes for two consecutive polls mean the game is gone.
const EXIT_CONFIRM_POLLS: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionFailure {
    /// The wrapper exited before the game appeared.
    EarlyExit,
    /// The game never appeared within the launch timeout.
    Timeout,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SessionEvent {
    Running {
        game_id: String,
    },
    Stopping {
        game_id: String,
    },
    Exited {
        game_id: String,
        code: Option<i32>,
    },
    Failed {
        game_id: String,
        reason: SessionFailure,
    },
}

/// Everything the monitor needs to know about one launch.
pub(crate) struct Session {
    pub(crate) game_id: String,
    /// Game install root, when known (local/UMU/Steam/Epic manifests).
    pub(crate) root: Option<ProcessRoot>,
    /// Extra command-line marker (`AppId=...` or the executable path).
    pub(crate) marker: Option<String>,
    /// Steam/Epic launches where the wrapper exits immediately by design.
    pub(crate) store_launch: bool,
    /// A native game whose own child is the game process.
    pub(crate) direct: bool,
}

/// Starts the background monitor and returns immediately.
pub(crate) fn start(session: Session, child: Child, tx: Sender) {
    std::thread::Builder::new()
        .name(format!("rogue-launcher-session-{}", session.game_id))
        .spawn(move || monitor(session, child, tx))
        .ok();
}

fn monitor(session: Session, mut child: Child, tx: Sender) {
    let started = Instant::now();
    let game_id = session.game_id.clone();
    let mut exit_code: Option<i32> = None;
    let mut seen_running = false;
    let mut gone_polls = 0u32;

    loop {
        if exit_code.is_none()
            && let Ok(Some(status)) = child.try_wait()
        {
            exit_code = Some(status.code().unwrap_or(-1));
        }

        let root_running = session
            .root
            .as_ref()
            .is_some_and(util::process_running_under_root);
        let marker_running = session
            .marker
            .as_deref()
            .is_some_and(util::process_running_with_marker);
        let child_alive = exit_code.is_none() && util::pid_alive(child.id());
        let running = root_running || marker_running || (session.direct && child_alive);

        if !seen_running {
            if running {
                seen_running = true;
                gone_polls = 0;
                if tx
                    .send(Job::GameSession(SessionEvent::Running {
                        game_id: game_id.clone(),
                    }))
                    .is_err()
                {
                    return;
                }
            } else if !session.store_launch
                && exit_code.is_some()
                && started.elapsed() >= EARLY_EXIT_GRACE
            {
                let _ = tx.send(Job::GameSession(SessionEvent::Failed {
                    game_id: game_id.clone(),
                    reason: SessionFailure::EarlyExit,
                }));
                return;
            } else if started.elapsed() >= LAUNCH_TIMEOUT {
                let _ = tx.send(Job::GameSession(SessionEvent::Failed {
                    game_id: game_id.clone(),
                    reason: SessionFailure::Timeout,
                }));
                return;
            }
        } else if running {
            gone_polls = 0;
        } else {
            gone_polls += 1;
            if gone_polls == 1 {
                let _ = tx.send(Job::GameSession(SessionEvent::Stopping {
                    game_id: game_id.clone(),
                }));
            }
            if gone_polls >= EXIT_CONFIRM_POLLS {
                let _ = tx.send(Job::GameSession(SessionEvent::Exited {
                    game_id: game_id.clone(),
                    code: exit_code,
                }));
                return;
            }
        }

        std::thread::sleep(POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::Job;

    #[test]
    fn direct_session_reports_running_and_exit() {
        let child = std::process::Command::new("sh")
            .args(["-c", "sleep 1"])
            .spawn()
            .expect("spawn test child");
        let (tx, rx) = crate::jobs::channel();
        start(
            Session {
                game_id: "test:session".into(),
                root: None,
                marker: None,
                store_launch: false,
                direct: true,
            },
            child,
            tx,
        );

        let mut running = false;
        let mut stopping = false;
        let mut exited = false;
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            let Ok(job) = rx.recv_timeout(Duration::from_millis(500)) else {
                continue;
            };
            match job {
                Job::GameSession(SessionEvent::Running { .. }) => running = true,
                Job::GameSession(SessionEvent::Stopping { .. }) => stopping = true,
                Job::GameSession(SessionEvent::Exited { .. }) => {
                    exited = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(running, "the monitor should report a running game");
        assert!(
            stopping,
            "the monitor should report the stopping transition"
        );
        assert!(exited, "the monitor should report the game exit");
    }

    #[test]
    fn wrapped_session_without_game_reports_early_exit() {
        let child = std::process::Command::new("sh")
            .args(["-c", "exit 3"])
            .spawn()
            .expect("spawn test child");
        let (tx, rx) = crate::jobs::channel();
        start(
            Session {
                game_id: "test:early-exit".into(),
                root: None,
                marker: Some("rogue-launcher-test-missing-marker".into()),
                store_launch: false,
                direct: false,
            },
            child,
            tx,
        );

        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let Ok(job) = rx.recv_timeout(Duration::from_millis(500)) else {
                continue;
            };
            if let Job::GameSession(SessionEvent::Failed { reason, .. }) = job {
                assert_eq!(reason, SessionFailure::EarlyExit);
                return;
            }
        }
        panic!("the monitor should report the early exit");
    }
}
