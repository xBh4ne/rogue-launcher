// SPDX-License-Identifier: GPL-3.0-or-later

//! One-line desktop status service.
//!
//! Background workers send [`StatusEvent`]s through the existing job channel;
//! the GTK main loop applies them to [`StatusModel`]. The module contains no
//! GTK code, so the priority/expiry/throttling rules are unit-testable.
//!
//! Big Picture consumes the same events (so a task never gets stuck) but the
//! pill lives only in the desktop page and is never shown there.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rogue_launcher_core::i18n::{self, Lang};

use crate::jobs;

pub const COMPLETION_TTL: Duration = Duration::from_secs(4);
pub const ERROR_TTL: Duration = Duration::from_secs(8);
/// A task that does not update for this long is assumed dead and disappears.
pub const TASK_TIMEOUT: Duration = Duration::from_secs(5 * 60);
pub const PROGRESS_THROTTLE: Duration = Duration::from_millis(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Scan,
    Covers,
    Launch,
    Components,
    Remove,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusLevel {
    Info,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusView {
    pub text: String,
    pub level: StatusLevel,
    /// True while a background task is active: the pill shows a spinner.
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusEvent {
    Begin {
        id: u64,
        kind: StatusKind,
        label: String,
        total: Option<usize>,
    },
    Progress {
        id: u64,
        done: usize,
        total: Option<usize>,
    },
    Label {
        id: u64,
        label: String,
    },
    Finish {
        id: u64,
        message: String,
    },
    Fail {
        id: u64,
        message: String,
    },
    Notify {
        level: StatusLevel,
        message: String,
    },
    Cancel {
        id: u64,
    },
}

/// Thread-safe producer. Cloning it is cheap and safe from worker threads.
#[derive(Clone)]
pub struct StatusService {
    tx: jobs::Sender,
    next_id: Arc<AtomicU64>,
}

impl StatusService {
    pub fn new(tx: jobs::Sender) -> Self {
        Self {
            tx,
            next_id: Arc::new(AtomicU64::new(1)),
        }
    }

    pub fn begin(
        &self,
        kind: StatusKind,
        label: impl Into<String>,
        total: Option<usize>,
    ) -> TaskHandle {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.send(StatusEvent::Begin {
            id,
            kind,
            label: label.into(),
            total,
        });
        TaskHandle {
            id,
            tx: self.tx.clone(),
            finished: false,
        }
    }

    pub fn notify(&self, level: StatusLevel, message: impl Into<String>) {
        self.send(StatusEvent::Notify {
            level,
            message: message.into(),
        });
    }

    fn send(&self, event: StatusEvent) {
        let _ = self.tx.send(jobs::Job::Status(event));
    }
}

/// RAII handle for a long operation. Dropping it without `finish`/`fail`
/// cancels the task so no stale row can remain on screen.
pub struct TaskHandle {
    id: u64,
    tx: jobs::Sender,
    finished: bool,
}

impl TaskHandle {
    pub fn progress(&self, done: usize, total: Option<usize>) {
        let _ = self.tx.send(jobs::Job::Status(StatusEvent::Progress {
            id: self.id,
            done,
            total,
        }));
    }

    pub fn label(&self, label: impl Into<String>) {
        let _ = self.tx.send(jobs::Job::Status(StatusEvent::Label {
            id: self.id,
            label: label.into(),
        }));
    }

    pub fn finish(mut self, message: impl Into<String>) {
        self.finished = true;
        let _ = self.tx.send(jobs::Job::Status(StatusEvent::Finish {
            id: self.id,
            message: message.into(),
        }));
    }

    pub fn fail(mut self, message: impl Into<String>) {
        self.finished = true;
        let _ = self.tx.send(jobs::Job::Status(StatusEvent::Fail {
            id: self.id,
            message: message.into(),
        }));
    }
}

impl Drop for TaskHandle {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self
                .tx
                .send(jobs::Job::Status(StatusEvent::Cancel { id: self.id }));
        }
    }
}

#[derive(Debug)]
struct ActiveTask {
    id: u64,
    kind: StatusKind,
    label: String,
    done: usize,
    total: Option<usize>,
    started: Instant,
    updated: Instant,
}

#[derive(Debug)]
struct TimedMessage {
    text: String,
    level: StatusLevel,
    expires: Instant,
}

/// Pure row model: priority, counts, expiries and progress coalescing.
#[derive(Debug, Default)]
pub struct StatusModel {
    tasks: Vec<ActiveTask>,
    error: Option<TimedMessage>,
    completion: Option<TimedMessage>,
    display: Option<StatusView>,
    progress_dirty: bool,
    last_progress_refresh: Option<Instant>,
    force_refresh: bool,
}

impl StatusModel {
    pub fn apply(&mut self, event: StatusEvent, now: Instant) {
        match event {
            StatusEvent::Begin {
                id,
                kind,
                label,
                total,
            } => {
                self.tasks.retain(|task| task.id != id);
                self.tasks.push(ActiveTask {
                    id,
                    kind,
                    label,
                    done: 0,
                    total,
                    started: now,
                    updated: now,
                });
                self.force_refresh = true;
            }
            StatusEvent::Progress { id, done, total } => {
                if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) {
                    task.done = done;
                    if total.is_some() {
                        task.total = total;
                    }
                    task.updated = now;
                    self.progress_dirty = true;
                    // New active tasks are immediate; progress text is
                    // coalesced by `view`.
                    self.force_refresh = false;
                }
            }
            StatusEvent::Label { id, label } => {
                if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) {
                    task.label = label;
                    self.force_refresh = true;
                }
            }
            StatusEvent::Finish { id, message } => {
                self.tasks.retain(|task| task.id != id);
                self.completion = Some(TimedMessage {
                    text: message,
                    level: StatusLevel::Info,
                    expires: now + COMPLETION_TTL,
                });
                self.force_refresh = true;
            }
            StatusEvent::Fail { id, message } => {
                self.tasks.retain(|task| task.id != id);
                self.error = Some(TimedMessage {
                    text: message,
                    level: StatusLevel::Error,
                    expires: now + ERROR_TTL,
                });
                self.force_refresh = true;
            }
            StatusEvent::Notify { level, message } => {
                let timed = TimedMessage {
                    text: message,
                    level,
                    expires: now
                        + if level == StatusLevel::Error {
                            ERROR_TTL
                        } else {
                            COMPLETION_TTL
                        },
                };
                if level == StatusLevel::Error {
                    self.error = Some(timed);
                } else {
                    self.completion = Some(timed);
                }
                self.force_refresh = true;
            }
            StatusEvent::Cancel { id } => {
                self.tasks.retain(|task| task.id != id);
                self.force_refresh = true;
            }
        }
    }

    pub fn view(&mut self, lang: Lang, now: Instant) -> Option<StatusView> {
        self.expire(now);
        let progress_due = self
            .last_progress_refresh
            .map(|last| now.saturating_duration_since(last) >= PROGRESS_THROTTLE)
            .unwrap_or(true);
        let must_recompute =
            self.force_refresh || self.display.is_none() || (self.progress_dirty && progress_due);
        if must_recompute {
            let next = self.compose(lang);
            if next != self.display {
                self.display = next;
            }
            self.last_progress_refresh = Some(now);
            self.progress_dirty = false;
            self.force_refresh = false;
        }
        self.display.clone()
    }

    /// Earliest instant at which `view` may change again. `None` means the pill
    /// is at rest and the UI must keep no timer alive.
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let mut deadlines = Vec::new();
        if let Some(error) = &self.error
            && error.expires > now
        {
            deadlines.push(error.expires);
        }
        if let Some(completion) = &self.completion
            && completion.expires > now
        {
            deadlines.push(completion.expires);
        }
        for task in &self.tasks {
            deadlines.push(task.updated + TASK_TIMEOUT);
        }
        if self.progress_dirty
            && let Some(last) = self.last_progress_refresh
        {
            deadlines.push(last + PROGRESS_THROTTLE);
        }
        deadlines
            .into_iter()
            .filter(|deadline| *deadline > now)
            .min()
    }

    fn expire(&mut self, now: Instant) {
        let before = self.tasks.len();
        self.tasks
            .retain(|task| now.saturating_duration_since(task.updated) < TASK_TIMEOUT);
        if self.tasks.len() != before {
            self.force_refresh = true;
        }
        if self.error.as_ref().is_some_and(|msg| msg.expires <= now) {
            self.error = None;
            self.force_refresh = true;
        }
        if self
            .completion
            .as_ref()
            .is_some_and(|msg| msg.expires <= now)
        {
            self.completion = None;
            self.force_refresh = true;
        }
    }

    fn compose(&self, lang: Lang) -> Option<StatusView> {
        if let Some(error) = &self.error {
            return Some(StatusView {
                text: error.text.clone(),
                level: StatusLevel::Error,
                active: false,
            });
        }
        if let Some(task) = self.tasks.iter().max_by_key(|task| (task.started, task.id)) {
            let text = task_text(lang, task, self.tasks.len().saturating_sub(1));
            return Some(StatusView {
                text,
                level: StatusLevel::Info,
                active: true,
            });
        }
        self.completion.as_ref().map(|message| StatusView {
            text: message.text.clone(),
            level: message.level,
            active: false,
        })
    }
}

fn task_text(lang: Lang, task: &ActiveTask, others: usize) -> String {
    let base = match task.kind {
        StatusKind::Scan => match task.total.filter(|total| *total > 0) {
            Some(total) => i18n::fill(
                lang,
                "status_scan_progress",
                &[
                    ("done", &task.done.to_string()),
                    ("total", &total.to_string()),
                ],
            ),
            None => task.label.clone(),
        },
        StatusKind::Covers => match task.total.filter(|total| *total > 0) {
            Some(total) => i18n::fill(
                lang,
                "status_covers_progress",
                &[
                    ("done", &task.done.to_string()),
                    ("total", &total.to_string()),
                ],
            ),
            None => task.label.clone(),
        },
        _ => task.label.clone(),
    };
    if others == 0 {
        base
    } else {
        format!("{base} · +{others}")
    }
}

/// Localized helpers shared by the call sites, so no message is hardcoded.
pub fn scanning(lang: Lang) -> String {
    i18n::tr(lang, "status_scanning").to_string()
}

pub fn covers(lang: Lang) -> String {
    i18n::tr(lang, "status_covers").to_string()
}

pub fn launching(lang: Lang, name: &str) -> String {
    i18n::fill(lang, "status_launching", &[("name", name)])
}

pub fn running(lang: Lang, name: &str) -> String {
    i18n::fill(lang, "status_running", &[("name", name)])
}

pub fn exited(lang: Lang, name: &str) -> String {
    i18n::fill(lang, "status_exited", &[("name", name)])
}

pub fn launch_failed(lang: Lang, name: &str) -> String {
    i18n::fill(lang, "status_launch_failed", &[("name", name)])
}

pub fn launch_cancelled(lang: Lang, name: &str) -> String {
    i18n::fill(lang, "status_launch_cancelled", &[("name", name)])
}

pub fn scan_done(lang: Lang, added: usize, updated: usize, removed: usize) -> String {
    i18n::fill(
        lang,
        "status_scan_done",
        &[
            ("added", &added.to_string()),
            ("updated", &updated.to_string()),
            ("removed", &removed.to_string()),
        ],
    )
}

pub fn covers_done(lang: Lang, found: usize) -> String {
    i18n::fill(lang, "status_covers_done", &[("found", &found.to_string())])
}

pub fn covers_missing(lang: Lang, missing: usize) -> String {
    let key = if missing == 1 {
        "status_cover_missing_one"
    } else {
        "status_cover_missing_many"
    };
    i18n::fill(lang, key, &[("n", &missing.to_string())])
}

pub fn components_installing_list(lang: Lang, name: &str, verbs: &str) -> String {
    i18n::fill(
        lang,
        "status_components_installing_list",
        &[("name", name), ("verbs", verbs)],
    )
}

pub fn components_rebuilding(lang: Lang, name: &str, verbs: &str) -> String {
    i18n::fill(
        lang,
        "status_components_rebuilding",
        &[("name", name), ("verbs", verbs)],
    )
}

pub fn components_reset_ready(lang: Lang, name: &str) -> String {
    i18n::fill(lang, "status_components_reset_ready", &[("name", name)])
}

pub fn components_nothing(lang: Lang) -> String {
    i18n::tr(lang, "status_no_components").to_string()
}

pub fn removing_game(lang: Lang, name: &str) -> String {
    i18n::fill(lang, "status_removing_game", &[("name", name)])
}

pub fn remove_failed(lang: Lang, name: &str, error: &str) -> String {
    i18n::fill(
        lang,
        "status_remove_failed",
        &[("name", name), ("error", error)],
    )
}

pub fn remove_not_allowed(lang: Lang, name: &str) -> String {
    i18n::fill(lang, "status_remove_not_allowed", &[("name", name)])
}

pub fn prefix_reset_failed(lang: Lang, name: &str, error: &str) -> String {
    i18n::fill(
        lang,
        "status_prefix_reset_failed",
        &[("name", name), ("error", error)],
    )
}

pub fn game_running(lang: Lang, name: &str) -> String {
    i18n::fill(lang, "status_game_running", &[("name", name)])
}

pub fn components_missing(lang: Lang, name: &str) -> String {
    i18n::fill(lang, "status_components_missing_tool", &[("name", name)])
}

pub fn components_ready(lang: Lang, name: &str) -> String {
    i18n::fill(lang, "status_components_ready", &[("name", name)])
}

pub fn components_error(lang: Lang, name: &str, error: &str) -> String {
    i18n::fill(
        lang,
        "status_components_error",
        &[("name", name), ("error", error)],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> Instant {
        Instant::now() + Duration::from_millis(ms)
    }

    fn begin(model: &mut StatusModel, id: u64, label: &str, total: Option<usize>, now: Instant) {
        model.apply(
            StatusEvent::Begin {
                id,
                kind: StatusKind::Covers,
                label: label.into(),
                total,
            },
            now,
        );
    }

    #[test]
    fn an_empty_pill_has_no_deadline() {
        let mut model = StatusModel::default();
        let now = at(0);
        assert!(model.view(Lang::En, now).is_none());
        assert!(model.next_deadline(now).is_none());
    }

    #[test]
    fn priority_error_then_active_then_completion() {
        let mut model = StatusModel::default();
        let t0 = at(0);
        begin(&mut model, 1, "Scarico copertine", Some(10), t0);
        assert_eq!(
            model.view(Lang::En, t0).unwrap().text,
            "Downloading covers 0/10"
        );

        model.apply(
            StatusEvent::Finish {
                id: 1,
                message: "Done".into(),
            },
            t0,
        );
        assert_eq!(model.view(Lang::En, t0).unwrap().text, "Done");

        model.apply(
            StatusEvent::Notify {
                level: StatusLevel::Error,
                message: "Network error".into(),
            },
            t0,
        );
        assert_eq!(model.view(Lang::En, t0).unwrap().level, StatusLevel::Error);

        begin(&mut model, 2, "Scanning", None, t0);
        // An error outranks an active task.
        assert_eq!(model.view(Lang::En, t0).unwrap().text, "Network error");
    }

    #[test]
    fn more_than_one_active_task_shows_the_latest_and_a_counter() {
        let mut model = StatusModel::default();
        let t0 = at(0);
        begin(&mut model, 1, "Older", None, t0);
        begin(&mut model, 2, "Newer", None, t0 + Duration::from_millis(1));
        assert_eq!(
            model
                .view(Lang::En, t0 + Duration::from_millis(2))
                .unwrap()
                .text,
            "Newer · +1"
        );
    }

    #[test]
    fn a_task_label_can_be_updated_while_it_runs() {
        let mut model = StatusModel::default();
        let t0 = at(0);
        begin(&mut model, 1, "Starting", None, t0);
        assert_eq!(model.view(Lang::En, t0).unwrap().text, "Starting");
        model.apply(
            StatusEvent::Label {
                id: 1,
                label: "Installing components".into(),
            },
            t0 + Duration::from_millis(1),
        );
        assert_eq!(
            model
                .view(Lang::En, t0 + Duration::from_millis(2))
                .unwrap()
                .text,
            "Installing components"
        );
    }

    #[test]
    fn only_active_tasks_turn_on_the_spinner() {
        let mut model = StatusModel::default();
        let t0 = at(0);
        begin(&mut model, 1, "Installing components", None, t0);
        assert!(model.view(Lang::En, t0).unwrap().active);
        model.apply(
            StatusEvent::Finish {
                id: 1,
                message: "Ready".into(),
            },
            t0,
        );
        assert!(!model.view(Lang::En, t0).unwrap().active);
        model.apply(
            StatusEvent::Notify {
                level: StatusLevel::Error,
                message: "Failed".into(),
            },
            t0,
        );
        assert!(!model.view(Lang::En, t0).unwrap().active);
    }

    #[test]
    fn completion_and_error_expire_after_their_ttl() {
        let mut model = StatusModel::default();
        let t0 = at(0);
        model.apply(
            StatusEvent::Notify {
                level: StatusLevel::Info,
                message: "Saved".into(),
            },
            t0,
        );
        assert_eq!(model.view(Lang::En, t0).unwrap().text, "Saved");
        assert!(
            model
                .view(Lang::En, t0 + COMPLETION_TTL + Duration::from_millis(1))
                .is_none()
        );

        model.apply(
            StatusEvent::Notify {
                level: StatusLevel::Error,
                message: "Broken".into(),
            },
            t0,
        );
        assert!(
            model
                .view(Lang::En, t0 + ERROR_TTL + Duration::from_millis(1))
                .is_none()
        );
    }

    #[test]
    fn progress_is_throttled_but_never_lost() {
        let mut model = StatusModel::default();
        let t0 = at(0);
        begin(&mut model, 1, "Covers", Some(10), t0);
        assert_eq!(
            model.view(Lang::En, t0).unwrap().text,
            "Downloading covers 0/10"
        );
        model.progress_dirty = false;

        model.apply(
            StatusEvent::Progress {
                id: 1,
                done: 1,
                total: Some(10),
            },
            t0 + Duration::from_millis(10),
        );
        assert_eq!(
            model
                .view(Lang::En, t0 + Duration::from_millis(20))
                .unwrap()
                .text,
            "Downloading covers 0/10"
        );
        assert!(
            model
                .next_deadline(t0 + Duration::from_millis(20))
                .is_some()
        );
        assert_eq!(
            model.view(Lang::En, t0 + PROGRESS_THROTTLE).unwrap().text,
            "Downloading covers 1/10"
        );
    }

    #[test]
    fn stale_tasks_disappear_at_the_safety_timeout() {
        let mut model = StatusModel::default();
        let t0 = at(0);
        begin(&mut model, 1, "Covers", Some(10), t0);
        assert!(model.view(Lang::En, t0).is_some());
        assert!(
            model
                .view(Lang::En, t0 + TASK_TIMEOUT + Duration::from_millis(1))
                .is_none()
        );
        assert!(
            model
                .next_deadline(t0 + TASK_TIMEOUT + Duration::from_millis(2))
                .is_none()
        );
    }

    #[test]
    fn a_finished_task_does_not_linger_in_the_active_list() {
        let mut model = StatusModel::default();
        let t0 = at(0);
        begin(&mut model, 1, "Covers", Some(10), t0);
        model.apply(
            StatusEvent::Finish {
                id: 1,
                message: "Done".into(),
            },
            t0,
        );
        assert_eq!(model.view(Lang::En, t0).unwrap().text, "Done");
        assert!(model.tasks.is_empty());
    }

    #[test]
    fn notifications_replace_instead_of_queueing() {
        let mut model = StatusModel::default();
        let t0 = at(0);
        for index in 0..100 {
            model.apply(
                StatusEvent::Notify {
                    level: StatusLevel::Info,
                    message: format!("message {index}"),
                },
                t0 + Duration::from_millis(index),
            );
        }
        assert_eq!(
            model
                .view(Lang::En, t0 + Duration::from_millis(100))
                .unwrap()
                .text,
            "message 99"
        );
        assert!(
            model
                .next_deadline(t0 + Duration::from_millis(100))
                .is_some()
        );
    }

    #[test]
    fn missing_covers_use_the_translated_plural() {
        assert!(covers_missing(Lang::En, 1).contains("1 cover"));
        assert!(covers_missing(Lang::En, 3).contains("3 covers"));
        assert!(covers_missing(Lang::It, 1).contains("1 copertina"));
    }

    #[test]
    fn dropping_a_task_handle_cancels_it() {
        let (tx, rx) = jobs::channel();
        let service = StatusService::new(tx);
        let handle = service.begin(StatusKind::Scan, "Scan", None);
        drop(handle);
        let first = rx.try_recv().unwrap();
        let second = rx.try_recv().unwrap();
        assert!(matches!(
            first,
            jobs::Job::Status(StatusEvent::Begin { .. })
        ));
        assert!(matches!(
            second,
            jobs::Job::Status(StatusEvent::Cancel { .. })
        ));
    }
}
