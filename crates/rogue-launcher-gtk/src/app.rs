// SPDX-License-Identifier: GPL-3.0-or-later

//! Main window, game grid and background job handling.

use gio::prelude::*;
use gtk::prelude::*;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use adw::prelude::*;

use rogue_launcher_core::APP_NAME;
use rogue_launcher_core::artwork::ArtworkPaths;
use rogue_launcher_core::cover_sources::CoverState;
use rogue_launcher_core::covers;
use rogue_launcher_core::i18n::{self, Lang};
use rogue_launcher_core::import;
use rogue_launcher_core::launch::{self, LaunchPlan};
use rogue_launcher_core::library::Library;
use rogue_launcher_core::model::{Game, LaunchMode, Source, meta};
use rogue_launcher_core::paths::AppDirs;
use rogue_launcher_core::proton::{self, ProtonInstallation};
use rogue_launcher_core::settings::{self, CoverSize, Settings};
use rogue_launcher_core::sgdb::GridType;
use rogue_launcher_core::util::{self, ProcessRoot};
use rogue_launcher_core::winetricks;

use crate::animated;
use crate::artwork_fetch::ArtworkFetcher;
use crate::bigpicture::{self, BigPicture};
use crate::card_grid;
use crate::cover_index::{CoverIndex, cover_for_display, cover_path_for};
use crate::cursors;
use crate::dialogs;
use crate::game_session;
use crate::gamepad;
use crate::jobs::{self, CoverProgress, CoverSummary, CoverTarget, Job};
use crate::thumbs;
use crate::widgets::{cover_dims, icon_name, make_tile};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    All,
    Steam,
    Epic,
    Local,
    Fixed,
}

/// Lifecycle state of a launched game, driven by real process checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameStatus {
    Idle,
    Launching,
    Running,
    Stopping,
    Error,
}

impl Filter {
    fn name(self) -> &'static str {
        match self {
            Filter::All => "all",
            Filter::Steam => "steam",
            Filter::Epic => "epic",
            Filter::Local => "local",
            Filter::Fixed => "fixed",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "all" => Some(Filter::All),
            "steam" => Some(Filter::Steam),
            "epic" => Some(Filter::Epic),
            "local" => Some(Filter::Local),
            "fixed" => Some(Filter::Fixed),
            _ => None,
        }
    }

    fn title(self, lang: Lang) -> &'static str {
        match self {
            Filter::All => i18n::tr(lang, "all_games"),
            Filter::Steam => i18n::tr(lang, "steam"),
            Filter::Epic => i18n::tr(lang, "epic"),
            Filter::Local => i18n::tr(lang, "local"),
            Filter::Fixed => i18n::tr(lang, "online_fix"),
        }
    }
}

/// Number of visible games behind each sidebar category.
#[derive(Debug, Clone, Copy, Default)]
struct CategoryCounts {
    all: usize,
    steam: usize,
    epic: usize,
    local: usize,
    fixed: usize,
}

impl CategoryCounts {
    fn new(library: &Library) -> Self {
        let mut counts = Self::default();
        for game in library.games().iter().filter(|game| !game.hidden) {
            counts.all += 1;
            match game.source {
                Source::Steam => counts.steam += 1,
                Source::Epic => counts.epic += 1,
                Source::Local => counts.local += 1,
            }
            if game.online_fix {
                counts.fixed += 1;
            }
        }
        counts
    }

    fn for_filter(self, filter: Filter) -> usize {
        match filter {
            Filter::All => self.all,
            Filter::Steam => self.steam,
            Filter::Epic => self.epic,
            Filter::Local => self.local,
            Filter::Fixed => self.fixed,
        }
    }
}

struct TrackedGame {
    status: GameStatus,
}

pub(crate) struct TileHandle {
    pub(crate) child: gtk::Widget,
    /// Small pencil shown on hover; opens the game editor.
    pub(crate) edit: gtk::Button,
    pub(crate) picture: gtk::Picture,
    pub(crate) name: gtk::Label,
    pub(crate) status_overlay: gtk::Overlay,
    pub(crate) status_label: gtk::Label,
    pub(crate) status_spinner: crate::widgets::SpinWheel,
    pub(crate) status_fade: Rc<RefCell<Option<glib::SourceId>>>,
    pub(crate) generation: Arc<AtomicU64>,
    pub(crate) cover_path: RefCell<Option<PathBuf>>,
    /// The current cover is animated and should play.
    pub(crate) animated: Cell<bool>,
    /// A frame worker currently owns a slot in the animation budget.
    pub(crate) animating: Cell<bool>,
}

/// A live animated preview inside the cover manager. Frames arrive through the
/// shared job channel and are painted on the same picture until the manager
/// closes or rebuilds the carousel.
pub(crate) struct PreviewAnimation {
    picture: gtk::Picture,
    generation: Arc<AtomicU64>,
}

struct PreviewTask {
    key: String,
    picture: gtk::Picture,
    source: PathBuf,
    width: i32,
    height: i32,
}

/// Sort key and visibility of one game, computed once per rebuild.
struct ViewEntry {
    visible: bool,
    last_played: i64,
    added: i64,
    /// Lowercased name, reused across rebuilds while `raw_name` is unchanged.
    name: String,
    raw_name: String,
}

impl ViewEntry {
    fn order(&self, other: &Self) -> std::cmp::Ordering {
        other
            .last_played
            .cmp(&self.last_played)
            .then_with(|| other.added.cmp(&self.added))
            .then_with(|| self.name.cmp(&other.name))
    }
}

#[derive(Debug)]
struct PendingCover {
    target: CoverTarget,
    path: PathBuf,
    animated: bool,
}

#[derive(Debug)]
struct AnimTask {
    key: String,
    path: PathBuf,
    generation: Arc<AtomicU64>,
    my_generation: u64,
    width: i32,
    height: i32,
    fps: u32,
    token: u64,
}

#[derive(Default)]
struct AnimScheduler {
    queue: VecDeque<AnimTask>,
    /// Workers still decoding/caching their frames, with their tile key.
    starting: HashMap<u64, String>,
    /// Workers playing already decoded frames (unbounded: everything visible
    /// plays).
    playing: HashMap<u64, String>,
}

/// Maximum number of covers being decoded at the same time. Playback has no
/// limit, so every visible cover animates; decoding is staged to avoid a burst
/// of dozens of heavy decoders after the window appears.
const MAX_ANIMATION_PREPARES: usize = 8;
/// Covers handed to GTK per main loop tick; keeps scrolling responsive during
/// startup with large libraries.
const COVERS_PER_TICK: usize = 4;

pub struct AppState {
    pub dirs: AppDirs,
    pub settings: Settings,
    pub library: Library,
    pub proton: Vec<ProtonInstallation>,
    pub filter: Filter,
    pub search: String,
    /// File monitors are kept alive here.
    pub monitors: Vec<gio::FileMonitor>,
    /// Path set the current monitors (and folder watcher) were built for;
    /// an unchanged set after a scan keeps the existing monitors instead of
    /// tearing down and recreating every watch on the main thread.
    pub monitor_paths: Vec<PathBuf>,
    pub monitor_scan_local: bool,
    /// Running games, keyed by game id, with their process state.
    running: BTreeMap<String, TrackedGame>,
}

pub struct Ui {
    pub state: RefCell<AppState>,
    pub window: adw::ApplicationWindow,
    /// Swaps the desktop view and the Big Picture presentation layer in the
    /// same window, so both share every backend and every process.
    pub app_stack: gtk::Stack,
    pub grid: card_grid::CardGrid,
    pub grid_scroller: gtk::ScrolledWindow,
    pub stack: gtk::Stack,
    pub status: adw::StatusPage,
    /// Shown only when the library has no local games: opens the folder picker
    /// from the empty state instead of the toolbar.
    pub empty_add: gtk::Button,
    pub search: gtk::SearchEntry,
    pub search_button: gtk::ToggleButton,
    pub search_revealer: gtk::Revealer,
    pub sidebar_toggle: gtk::Button,
    /// Reopens the sidebar from the header while it is collapsed.
    pub sidebar_open: gtk::Button,
    pub sidebar_revealer: gtk::Revealer,
    pub filter_label: gtk::Label,
    pub category_list: gtk::ListBox,
    /// Suffix count labels of the sidebar rows, keyed by filter name.
    category_count_labels: RefCell<HashMap<&'static str, gtk::Label>>,
    pub scan_button: gtk::Button,
    pub big_picture_button: gtk::Button,
    pub preferences_button: gtk::Button,
    pub(crate) status_service: crate::status::StatusService,
    status_model: Rc<RefCell<crate::status::StatusModel>>,
    status_pill: gtk::Box,
    status_label: gtk::Label,
    status_spinner: crate::widgets::SpinWheel,
    /// One-shot expiry/throttle timer; `None` whenever the pill is at rest.
    status_timer: Rc<RefCell<Option<glib::SourceId>>>,
    status_fade: Rc<RefCell<Option<adw::TimedAnimation>>>,
    /// Prevents a progress tick every 120 ms from flooding a screen reader.
    status_announced: Cell<Option<Instant>>,
    scan_task: RefCell<Option<crate::status::TaskHandle>>,
    /// Generation of the polling folder watcher; bumping it retires the
    /// previous watcher thread (see `spawn_folder_watcher`).
    folder_watcher_generation: Arc<AtomicU64>,
    cover_task: RefCell<Option<crate::status::TaskHandle>>,
    launch_tasks: RefCell<HashMap<String, crate::status::TaskHandle>>,
    remove_tasks: RefCell<HashMap<String, crate::status::TaskHandle>>,
    cover_running: Cell<bool>,
    /// Set while the one-time existing-game cover refresh is running.
    cover_reset_refresh: Cell<bool>,
    /// Automatic cover searches stay quiet: they must not steal the progress
    /// panel or show a summary while the user is just adding games.
    cover_quiet: Cell<bool>,
    /// Scans that arrive while another update runs are replayed afterwards.
    pending_auto_covers: RefCell<Vec<Game>>,
    /// Cached cover-source index for dialog reads; reloaded from disk only
    /// when its stamp changed (one stat), instead of re-parsing the whole
    /// JSON file on every editor open/save.
    cover_sources: RefCell<Option<rogue_launcher_core::cover_sources::CoverSources>>,
    /// Single asset worker, shared with Big Picture so newly imported games
    /// get heroes/logos/icons even before the console view is opened.
    pub(crate) artwork_fetcher: ArtworkFetcher,
    exe_prompt_queue: RefCell<Vec<String>>,
    exe_prompt_open: Cell<bool>,
    pub editor_cover_rows:
        RefCell<std::collections::HashMap<String, glib::WeakRef<adw::ActionRow>>>,
    pub tx: jobs::Sender,
    pub(crate) tiles: RefCell<HashMap<String, TileHandle>>,
    /// Current cover size in the desktop grid, derived from the column count.
    rx: RefCell<Option<jobs::Receiver>>,
    /// Cancels the job-channel async watch when the UI is dropped.
    job_watch: RefCell<Option<crate::wakeup::Watch>>,
    /// Filter and sort state for the current rebuild.
    view: RefCell<HashMap<String, ViewEntry>>,
    cover_index: RefCell<CoverIndex>,
    pending_covers: RefCell<VecDeque<PendingCover>>,
    /// Tile ids not yet built, in library order. Building every tile before
    /// the first frame made startup with a large library block for nearly a
    /// second; tiles now appear a chunk per frame (like covers already do).
    pending_tiles: RefCell<VecDeque<String>>,
    pending_tile_set: RefCell<HashSet<String>>,
    pending_order: RefCell<Vec<String>>,
    tile_chunk_scheduled: Cell<bool>,
    animations: RefCell<AnimScheduler>,
    /// Modal dialogs pause playback so they stay responsive and the GPU is not
    /// busy animating covers nobody can see.
    animations_paused: Cell<u32>,
    /// Animation keys that were starting/playing/queued when the first modal
    /// paused playback; resume requeues exactly this set instead of every
    /// animated tile in the library.
    paused_animation_keys: RefCell<Vec<String>>,
    /// Throttled one-shot wakeup that re-evaluates which animated covers are
    /// actually inside the viewport after scrolling or layout changes.
    retune_throttle: RefCell<Option<glib::SourceId>>,
    pub(crate) anim_cache_dir: PathBuf,
    /// Animated previews owned by the cover manager. They are separate from
    /// the grid scheduler because the manager dialog is modal and pauses the
    /// grid, but its own previews must keep playing.
    preview_animations: RefCell<HashMap<String, PreviewAnimation>>,
    preview_queue: RefCell<VecDeque<PreviewTask>>,
    preview_starting: Cell<usize>,
    preview_tokens: RefCell<HashMap<u64, String>>,
    thumbs: thumbs::ThumbPool,
    /// The Big Picture page is built on first use and then kept for re-entry.
    big_picture: RefCell<Option<Rc<BigPicture>>>,
    /// Controller reader used by the desktop to open Big Picture from the
    /// center/guide button. It is created lazily so a `--big-picture` startup
    /// does not open a second reader on the same device.
    desktop_gamepads: RefCell<Option<gamepad::Gamepads>>,
    desktop_gamepad_watch: RefCell<Option<crate::wakeup::Watch>>,
    /// Bumped whenever the desktop rebuilds its view. Big Picture uses it to
    /// refresh lazily without sharing widget code.
    pub(crate) content_generation: Cell<u64>,
    /// Set when a rebuild was deferred while Big Picture was visible; the
    /// exit path rebuilds the desktop only when this is set.
    pub(crate) defer_rebuild_needed: Cell<bool>,
    /// While Big Picture is visible, the hidden desktop is not rebuilt: doing
    /// so would create hundreds of tiles and textures nobody can see.
    pub(crate) defer_desktop: Cell<bool>,
    /// Debounced settings/library writes triggered by the dialogs.
    settings_save: RefCell<Option<glib::SourceId>>,
    library_save: RefCell<Option<glib::SourceId>>,
    /// Launches the user cancelled on purpose, so their failure is not shown as
    /// an error.
    cancelled_sessions: RefCell<HashSet<String>>,
}

pub fn activate(
    application: &adw::Application,
    scan_on_start: bool,
    open_preferences: bool,
    open_picker: Option<String>,
    open_big_picture: bool,
) {
    let started = std::time::Instant::now();
    register_icon_paths();
    let dirs = AppDirs::system();
    let _ = std::fs::create_dir_all(&dirs.config_dir);
    let _ = std::fs::create_dir_all(&dirs.data_dir);
    let _ = std::fs::create_dir_all(dirs.covers_dir());
    let _ = std::fs::create_dir_all(dirs.prefixes_dir());
    let _ = std::fs::create_dir_all(dirs.logs_dir());

    let loaded_settings = settings::load_settings(&dirs.settings_file());
    let mut loaded_library = Library::open(dirs.library_file());
    let reset_existing_covers = loaded_library.covers_reset;
    let mut library_dirty =
        loaded_library.library.normalize_launch_modes() > 0 || reset_existing_covers;
    if reset_existing_covers {
        let cleared = covers::reset_existing_covers(&dirs, &mut loaded_library.library);
        tracing::info!(
            "reset automatic covers for existing games ({cleared} library entries cleared)"
        );
    }
    {
        let mut sources = rogue_launcher_core::cover_sources::CoverSources::open(
            rogue_launcher_core::cover_sources::sources_file(&dirs),
        );
        let stale_manual = sources.clear_stale_manual();
        let adopted = sources.adopt_existing_animated(&dirs.covers_dir());
        if stale_manual > 0 || adopted > 0 {
            if let Err(error) = sources.save() {
                tracing::warn!("could not persist cover source cleanup: {error}");
            } else {
                if stale_manual > 0 {
                    tracing::info!("cleared {stale_manual} stale manual cover record(s)");
                }
                if adopted > 0 {
                    tracing::info!("adopted {adopted} existing animated cover(s)");
                }
            }
        }
    }
    let refresh_existing_covers = loaded_library.library.cover_reset_pending();
    // A folder removed from the settings while the launcher was closed must
    // hide its games on the next start, without waiting for a manual rescan.
    if loaded_settings.settings.scan_local {
        let (hidden, shown) = loaded_library
            .library
            .sync_local_visibility(&loaded_settings.settings.local_library_dirs);
        library_dirty |= hidden > 0 || shown > 0;
    }
    if library_dirty {
        let _ = loaded_library.library.save();
    }
    // Games copied into a configured folder while the launcher was closed
    // are not in the library yet. Listing the roots is cheap; only when the
    // layout actually changed do we schedule the usual background scan, so
    // the common startup still scans nothing.
    let local_layout_changed = loaded_settings.settings.scan_local
        && import::local::local_layout_changed(
            &loaded_settings.settings.local_library_dirs,
            loaded_library.library.games(),
        );
    let lang = i18n::resolve(loaded_settings.settings.language.as_deref());
    let mut warnings = Vec::new();
    if let Some(warning) = loaded_settings.warning {
        warnings.push(warning);
    }
    if let Some(warning) = loaded_library.warning {
        warnings.push(warning);
    }
    let state = AppState {
        dirs: dirs.clone(),
        settings: loaded_settings.settings,
        library: loaded_library.library,
        proton: proton::discover(),
        filter: Filter::All,
        search: String::new(),
        monitors: Vec::new(),
        monitor_paths: Vec::new(),
        monitor_scan_local: false,
        running: BTreeMap::new(),
    };

    let (tx, rx) = jobs::channel();
    let status_service = crate::status::StatusService::new(tx.clone());
    let window = adw::ApplicationWindow::builder()
        .application(application)
        .title(APP_NAME)
        .default_width(1120)
        .default_height(780)
        .build();

    let header = adw::HeaderBar::new();
    let filter_label = gtk::Label::builder()
        .label(Filter::All.title(lang))
        .css_classes(["title"])
        .build();
    header.set_title_widget(Some(&filter_label));

    let search = gtk::SearchEntry::builder()
        .placeholder_text(i18n::tr(lang, "search_games"))
        .width_request(220)
        .valign(gtk::Align::Center)
        .margin_start(6)
        .build();
    let search_button = gtk::ToggleButton::builder()
        .icon_name("system-search-symbolic")
        .valign(gtk::Align::Center)
        .build();
    search_button.update_property(&[gtk::accessible::Property::Label(i18n::tr(
        lang,
        "search_games",
    ))]);
    let search_revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideRight)
        .transition_duration(180)
        .reveal_child(false)
        .valign(gtk::Align::Center)
        .child(&search)
        .build();
    search_revealer.set_overflow(gtk::Overflow::Hidden);

    let sidebar_toggle = gtk::Button::builder()
        .icon_name("sidebar-show-symbolic")
        .tooltip_text(format!("{} (Ctrl+B)", i18n::tr(lang, "toggle_categories")))
        .css_classes(["flat"])
        .build();
    // The toggle lives in the sidebar header. When the sidebar is collapsed it
    // is hidden, so the header keeps a mirror button that reopens it.
    let sidebar_open = gtk::Button::builder()
        .icon_name("sidebar-show-symbolic")
        .tooltip_text(format!("{} (Ctrl+B)", i18n::tr(lang, "show_categories")))
        .visible(!state.settings.sidebar_visible)
        .build();
    header.pack_start(&sidebar_open);

    // Adding folders and refreshing covers live in Preferences. The reload
    // action stays in the grid header, outside the sidebar, so collapsing the
    // sidebar never hides it.
    let scan_button = gtk::Button::builder()
        .icon_name("view-refresh-symbolic")
        .tooltip_text(format!("{} (Ctrl+R)", i18n::tr(lang, "rescan")))
        .build();
    header.pack_start(&scan_button);

    // Right side, from the window controls leftwards: settings, Big Picture,
    // search field, search button. The field expands to the right of the
    // button when it is toggled, instead of floating in a popover.
    let preferences_button = gtk::Button::builder()
        .icon_name("emblem-system-symbolic")
        .build();
    preferences_button.update_property(&[gtk::accessible::Property::Label(i18n::tr(
        lang,
        "preferences",
    ))]);
    header.pack_end(&preferences_button);
    let big_picture_button = gtk::Button::builder()
        .icon_name("view-fullscreen-symbolic")
        .tooltip_text(i18n::tr(lang, "enter_big_picture"))
        .build();
    header.pack_end(&big_picture_button);
    header.pack_end(&search_revealer);
    header.pack_end(&search_button);

    let category_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .vexpand(true)
        .margin_top(6)
        .css_classes(["navigation-sidebar"])
        .build();
    let category_count_labels = RefCell::new(HashMap::new());
    let category_counts = CategoryCounts::new(&state.library);
    fill_category_list(
        &category_list,
        lang,
        &state.settings,
        &category_counts,
        &category_count_labels,
    );
    if let Some(row) = category_list.row_at_index(0) {
        category_list.select_row(Some(&row));
    }
    let sidebar_header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    let sidebar_name = gtk::Label::builder()
        .label(APP_NAME)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .single_line_mode(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["title"])
        .build();
    sidebar_header.set_title_widget(Some(&sidebar_name));
    sidebar_header.pack_start(&sidebar_toggle);
    let sidebar_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .width_request(settings::SIDEBAR_WIDTH)
        .hexpand(false)
        .vexpand(true)
        .css_classes(["desktop-sidebar"])
        .build();
    sidebar_box.append(&sidebar_header);
    sidebar_box.append(&category_list);
    let version_button = gtk::Button::builder()
        .label(format!("v{}", rogue_launcher_core::display_version()))
        .halign(gtk::Align::Start)
        .margin_start(12)
        .margin_bottom(10)
        .css_classes(["flat", "dim-label", "caption"])
        .tooltip_text(i18n::tr(lang, "about"))
        .build();
    sidebar_box.append(&version_button);
    let sidebar_revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideRight)
        .transition_duration(180)
        .reveal_child(state.settings.sidebar_visible)
        .child(&sidebar_box)
        .build();
    sidebar_revealer.set_overflow(gtk::Overflow::Hidden);
    sidebar_revealer.set_hexpand(false);
    // A real layout manager instead of a FlowBox: fixed gap, cards that
    // stretch, and no timer to follow the window size.
    let grid = card_grid::CardGrid::new();
    grid.set_valign(gtk::Align::Start);
    grid.set_hexpand(true);
    grid.set_overflow(gtk::Overflow::Visible);
    grid.set_margin_top(12);
    grid.set_margin_bottom(24);
    grid.set_margin_start(32);
    grid.set_margin_end(32);
    grid.add_css_class("card-grid");
    apply_cover_size_class(&grid, state.settings.cover_size);
    grid.set_min_width(state.settings.cover_size.width());
    let scrolled = gtk::ScrolledWindow::builder()
        .hexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .child(&grid)
        .build();
    crate::smooth_scroll::install(&scrolled);
    let empty_add = gtk::Button::builder()
        .label(i18n::tr(lang, "add_folder"))
        .halign(gtk::Align::Center)
        .css_classes(["pill"])
        .build();
    let empty_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .halign(gtk::Align::Center)
        .build();
    empty_box.append(&empty_add);
    let status = adw::StatusPage::builder()
        .title(i18n::tr(lang, "no_games"))
        .description(i18n::tr(lang, "no_games_desc"))
        .icon_name("game-controller-symbolic")
        .build();
    status.set_child(Some(&empty_box));
    let stack = gtk::Stack::builder().hexpand(true).build();
    stack.add_named(&scrolled, Some("games"));
    stack.add_named(&status, Some("empty"));

    let main_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .hexpand(true)
        .vexpand(true)
        .build();

    // Floating status pill: fixed at the bottom centre, only present while
    // there is a message. It is not measured, so it can never move the grid.
    let status_label = gtk::Label::builder()
        .xalign(0.0)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .single_line_mode(true)
        .max_width_chars(80)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["status-pill-label"])
        .build();
    status_label.set_accessible_role(gtk::AccessibleRole::Status);
    status_label.set_can_target(false);
    let status_spinner = crate::widgets::SpinWheel::new(16);
    let status_pill = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::End)
        .css_classes(["status-pill"])
        .can_target(false)
        .build();
    status_pill.append(status_spinner.widget());
    status_pill.append(&status_label);
    status_pill.set_visible(false);
    status_pill.set_opacity(0.0);
    let status_row = gtk::CenterBox::builder()
        .halign(gtk::Align::Fill)
        .valign(gtk::Align::End)
        .margin_bottom(24)
        .margin_start(16)
        .margin_end(16)
        .can_target(false)
        .build();
    status_row.set_center_widget(Some(&status_pill));
    main_box.append(&stack);
    stack.set_vexpand(true);

    let toolbar = adw::ToolbarView::builder()
        .hexpand(true)
        .vexpand(true)
        .build();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&main_box));

    // The sidebar is a full-height column beside the toolbar, so its surface
    // also covers the titlebar row. It is not inside the header: collapsing it
    // removes the whole column and the main header expands to the left.
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .hexpand(true)
        .vexpand(true)
        .build();
    content.append(&sidebar_revealer);
    content.append(&toolbar);

    let desktop_overlay = gtk::Overlay::new();
    desktop_overlay.set_child(Some(&content));
    desktop_overlay.add_overlay(&status_row);
    desktop_overlay.set_measure_overlay(&status_row, false);
    // The Big Picture page is hosted in a transparent overlay with an empty
    // measured child, so the stack can stay homogeneous: the full-window
    // backdrop requests never become the desktop's minimum size, but the
    // console page still receives the full allocation when it is visible.
    let app_stack = gtk::Stack::builder()
        .hexpand(true)
        .vexpand(true)
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(240)
        .build();
    app_stack.add_named(&desktop_overlay, Some("desktop"));
    window.set_content(Some(&app_stack));

    install_css();
    let cover_index = CoverIndex::scan(&dirs.covers_dir());
    let thumbs = thumbs::ThumbPool::start(dirs.cover_thumbs_dir(), tx.clone());
    let anim_cache_dir = dirs.animation_cache_dir();
    let artwork_fetcher =
        ArtworkFetcher::start(dirs.artwork_index_file(), dirs.artwork_dir(), tx.clone());
    let start_in_bp = open_big_picture || state.settings.big_picture_auto_start;
    let ui = Rc::new(Ui {
        state: RefCell::new(state),
        window,
        grid,
        grid_scroller: scrolled,
        stack,
        status,
        empty_add,
        search,
        search_button,
        search_revealer,
        sidebar_toggle,
        sidebar_open,
        sidebar_revealer,
        filter_label,
        category_list,
        category_count_labels,
        scan_button,
        big_picture_button,
        preferences_button,
        status_service,
        status_model: Rc::new(RefCell::new(crate::status::StatusModel::default())),
        status_pill,
        status_label,
        status_spinner,
        status_timer: Rc::new(RefCell::new(None)),
        status_fade: Rc::new(RefCell::new(None)),
        status_announced: Cell::new(None),
        scan_task: RefCell::new(None),
        folder_watcher_generation: Arc::new(AtomicU64::new(0)),
        cover_task: RefCell::new(None),
        launch_tasks: RefCell::new(HashMap::new()),
        remove_tasks: RefCell::new(HashMap::new()),
        cover_running: Cell::new(false),
        cover_reset_refresh: Cell::new(false),
        cover_quiet: Cell::new(false),
        pending_auto_covers: RefCell::new(Vec::new()),
        cover_sources: RefCell::new(None),
        artwork_fetcher,
        exe_prompt_queue: RefCell::new(Vec::new()),
        exe_prompt_open: Cell::new(false),
        editor_cover_rows: RefCell::new(std::collections::HashMap::new()),
        tx,
        tiles: RefCell::new(HashMap::new()),
        rx: RefCell::new(Some(rx)),
        job_watch: RefCell::new(None),
        view: RefCell::new(HashMap::new()),
        cover_index: RefCell::new(cover_index),
        pending_covers: RefCell::new(VecDeque::new()),
        pending_tiles: RefCell::new(VecDeque::new()),
        pending_tile_set: RefCell::new(HashSet::new()),
        pending_order: RefCell::new(Vec::new()),
        tile_chunk_scheduled: Cell::new(false),
        animations: RefCell::new(AnimScheduler::default()),
        animations_paused: Cell::new(0),
        paused_animation_keys: RefCell::new(Vec::new()),
        retune_throttle: RefCell::new(None),
        anim_cache_dir,
        preview_animations: RefCell::new(HashMap::new()),
        preview_queue: RefCell::new(VecDeque::new()),
        preview_starting: Cell::new(0),
        preview_tokens: RefCell::new(HashMap::new()),
        thumbs,
        big_picture: RefCell::new(None),
        desktop_gamepads: RefCell::new(None),
        desktop_gamepad_watch: RefCell::new(None),
        content_generation: Cell::new(0),
        defer_desktop: Cell::new(false),
        defer_rebuild_needed: Cell::new(false),
        app_stack,
        settings_save: RefCell::new(None),
        library_save: RefCell::new(None),
        cancelled_sessions: RefCell::new(HashSet::new()),
    });

    {
        let ui_about = ui.clone();
        version_button.connect_clicked(move |_| show_about(&ui_about));
    }
    cursors::apply_on_map(&ui.window);
    ui.connect_signals();
    if !start_in_bp {
        ui.start_desktop_gamepad_watch();
    }
    ui.setup_monitors();
    // When the app starts directly in Big Picture, the desktop tiles are not
    // built until the user leaves it. This keeps startup and memory focused on
    // the visible interface; the desktop is rebuilt on exit.
    if !ui.state.borrow().settings.hide_setup_guide && !start_in_bp {
        // Wait for the window to paint, then explain what the system needs.
        // A console-first start must not get a desktop modal on top of it.
        let ui_guide = ui.clone();
        glib::timeout_add_local_once(Duration::from_millis(450), move || {
            crate::setup_guide::show(ui_guide.clone());
        });
    }
    for warning in warnings {
        ui.status_service
            .notify(crate::status::StatusLevel::Error, warning);
    }
    ui.refresh_status();
    ui.defer_desktop.set(start_in_bp);
    if !start_in_bp {
        ui.rebuild();
    }
    ui.window.present();
    if start_in_bp {
        bigpicture::enter(&ui);
    }
    ui.sync_desktop_entries();
    if refresh_existing_covers {
        schedule_cover_reset_refresh(ui.clone(), 120);
    } else {
        schedule_cover_auto_repair(ui.clone(), 1500);
    }
    // Warm the decoded animation cache in the background for covers that are
    // not on screen yet. Visible covers stream immediately from their source
    // when uncached; the warmer fills the cache for later starts and prunes
    // stale frame files once playback is already underway.
    let ui_warm = ui.clone();
    glib::timeout_add_local_once(Duration::from_secs(3), move || {
        if ui_warm.big_picture().is_some_and(|bp| bp.is_active()) {
            // The Big Picture cards use static thumbnails; do not spend CPU
            // decoding animated covers for the hidden desktop.
            return;
        }
        let (paths, width, height) = {
            let state = ui_warm.state.borrow();
            let global = state.settings.cover_type;
            let index = ui_warm.cover_index.borrow();
            let mut paths = Vec::new();
            for game in state.library.games() {
                if let Some((path, true)) = cover_for_display(&index, game, global) {
                    paths.push(path);
                }
            }
            // One canonical frame size for both views: the grid size. List
            // rows scale these frames down, so switching views never needs a
            // second decode of the same loop.
            let (width, height) = cover_dims(state.settings.cover_size);
            let scale = ui_warm.thumb_scale();
            (paths, width * scale, height * scale)
        };
        if !paths.is_empty() {
            let cache = ui_warm.anim_cache_dir.clone();
            std::thread::Builder::new()
                .name("rogue-launcher-anim-warm".into())
                .spawn(move || animated::warm_cache(cache, paths, width, height))
                .ok();
        }
    });
    let ui_pending = ui.clone();
    glib::timeout_add_local_once(std::time::Duration::from_millis(300), move || {
        let pending: Vec<String> = ui_pending
            .state
            .borrow()
            .library
            .games()
            .iter()
            .filter(|game| {
                !game.hidden && rogue_launcher_core::import::local::needs_executable_choice(game)
            })
            .map(|game| game.id.clone())
            .collect();
        ui_pending.queue_executable_prompts(pending);
        // The first layout is ready: drop animations that are not on screen.
        ui_pending.retune_animations();
    });
    if open_preferences {
        // Let the main window appear first: the dialog is built after the
        // first frame instead of delaying startup.
        let ui_preferences = ui.clone();
        glib::timeout_add_local_once(Duration::from_millis(50), move || {
            dialogs::open_settings(ui_preferences.clone());
        });
    }
    if let Some(game_id) = open_picker {
        let ui_picker = ui.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(180), move || {
            crate::asset_manager::open(ui_picker.clone(), &game_id, &ui_picker.window);
        });
    }

    // Render the grid after the first frame so the window appears immediately
    // even when many covers need decoding.
    let deferred = ui.clone();
    glib::timeout_add_local_once(std::time::Duration::from_millis(1), move || {
        tracing::info!("window ready in {:?}", started.elapsed());
        if scan_on_start || local_layout_changed {
            deferred.start_scan();
        }
    });

    // Jobs wake the main loop through their self-pipe: an idle launcher no
    // longer wakes up every 16 ms just to poll an empty channel. If the pipe
    // could not be created, keep the old polling timer as a safe fallback.
    let weak = Rc::downgrade(&ui);
    let watch = ui.rx.borrow().as_ref().and_then(|receiver| {
        receiver.watch(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if let Some(receiver) = ui.rx.borrow().as_ref() {
                receiver.clear_wakeup();
            }
            ui.poll_jobs();
        })
    });
    if watch.is_none() {
        // No self-pipe (out of file descriptors): keep polling.
        let weak = Rc::downgrade(&ui);
        glib::timeout_add_local(Duration::from_millis(16), move || {
            let Some(ui) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            ui.poll_jobs();
            glib::ControlFlow::Continue
        });
    }
    *ui.job_watch.borrow_mut() = watch;
}

/// Schedules a quiet startup pass that fills missing cover kinds (including
/// animated covers whose earlier lookup or download failed) without removing
/// any existing artwork. Negative cache TTLs prevent repeated queries.
fn schedule_cover_auto_repair(ui: Rc<Ui>, delay_ms: u64) {
    glib::timeout_add_local_once(Duration::from_millis(delay_ms), move || {
        if ui.cover_running.get() {
            schedule_cover_auto_repair(ui, 750);
            return;
        }
        let now = util::now_unix();
        let games = ui.state.borrow().library.games().to_vec();
        let pending: Vec<Game> = ui.with_cover_sources(|sources| {
            games
                .into_iter()
                .filter(|game| sources.should_query_any(&game.id, false, now))
                .collect()
        });
        if pending.is_empty() {
            return;
        }
        tracing::info!(
            "automatically refreshing covers for {} pending game(s)",
            pending.len()
        );
        ui.start_cover_download(pending, false, true, false);
    });
}

/// Schedules the quiet background reload of existing covers after the
/// one-time reset. If another cover update is running, it retries until the
/// slot is free. The pending flag stays on disk across restarts.
fn schedule_cover_reset_refresh(ui: Rc<Ui>, delay_ms: u64) {
    glib::timeout_add_local_once(Duration::from_millis(delay_ms), move || {
        if ui.cover_running.get() {
            schedule_cover_reset_refresh(ui, 250);
            return;
        }
        let games = ui.state.borrow().library.games().to_vec();
        if games.is_empty() {
            ui.finish_cover_reset();
            return;
        }
        tracing::info!(
            "reloading covers for {} existing games after the reset",
            games.len()
        );
        ui.cover_reset_refresh.set(true);
        // Quiet background refresh: existing games without a valid automatic
        // record get both cover kinds again, while the global setting decides
        // what plays. Manual covers are skipped by should_query.
        ui.start_cover_download(games, false, true, true);
        if !ui.cover_running.get() {
            ui.cover_reset_refresh.set(false);
            ui.finish_cover_reset();
        }
    });
}

/// A reset refresh may clear its persisted marker only after every game was
/// processed without errors. Partial failures (for example an animated
/// download timing out while the static cover succeeded) must stay pending so
/// the next start retries them.
fn cover_reset_can_finish(summary: &CoverSummary) -> bool {
    !summary.cancelled && summary.errors == 0
}

impl Ui {
    /// Clears the persisted one-time cover-reset marker after its background
    /// refresh completed (or had nothing left to query).
    fn finish_cover_reset(&self) {
        let mut state = self.state.borrow_mut();
        if !state.library.cover_reset_pending() {
            return;
        }
        state.library.set_cover_reset_pending(false);
        if let Err(error) = state.library.save() {
            tracing::error!("could not save the library after the cover reset: {error}");
        }
    }

    /// Applies pending status events and refreshes the floating pill.
    /// A one-shot timer is armed only when the model has a real deadline:
    /// a hidden pill keeps no source and therefore no idle wakeup.
    pub(crate) fn refresh_status(self: &Rc<Self>) {
        // Big Picture has no status pill. Keep applying events to the model
        // (so tasks still expire and drop cleanly) but do not paint, animate
        // or announce anything while the console page is visible.
        if self.big_picture().is_some_and(|bp| bp.is_active()) {
            if let Some(id) = self.status_timer.borrow_mut().take() {
                id.remove();
            }
            self.status_spinner.stop();
            if let Some(animation) = self.status_fade.borrow_mut().take() {
                animation.pause();
            }
            return;
        }
        let now = Instant::now();
        let view = {
            let mut model = self.status_model.borrow_mut();
            model.view(self.lang(), now)
        };
        let text = view
            .as_ref()
            .map(|view| view.text.clone())
            .unwrap_or_default();
        let level = view
            .as_ref()
            .map(|view| view.level)
            .unwrap_or(crate::status::StatusLevel::Info);
        let active = view.as_ref().is_some_and(|view| view.active);
        if level == crate::status::StatusLevel::Error {
            self.status_pill.add_css_class("status-pill-error");
        } else {
            self.status_pill.remove_css_class("status-pill-error");
        }
        self.status_spinner.set_visible(active);
        if active {
            self.status_spinner.start();
        } else {
            self.status_spinner.stop();
        }
        let changed = self.status_label.label().as_str() != text;
        if changed {
            self.status_label.set_label(&text);
            if !text.is_empty() {
                self.status_pill.set_visible(true);
                let error = level == crate::status::StatusLevel::Error;
                let due = self.status_announced.get().is_none_or(|last| {
                    now.saturating_duration_since(last) >= Duration::from_secs(1)
                });
                if error || due {
                    let priority = if error {
                        gtk::AccessibleAnnouncementPriority::High
                    } else {
                        gtk::AccessibleAnnouncementPriority::Medium
                    };
                    self.status_label.announce(&text, priority);
                    self.status_announced.set(Some(now));
                }
            }
            self.animate_status_label(!text.is_empty());
        }
        if let Some(id) = self.status_timer.borrow_mut().take() {
            id.remove();
        }
        let deadline = self.status_model.borrow().next_deadline(now);
        if let Some(deadline) = deadline {
            let delay = deadline.saturating_duration_since(now).as_millis().max(1) as u64;
            let weak = Rc::downgrade(self);
            let timer = self.status_timer.clone();
            let id = glib::timeout_add_local_once(Duration::from_millis(delay), move || {
                // The source is firing: forget it without removing itself.
                *timer.borrow_mut() = None;
                if let Some(ui) = weak.upgrade() {
                    ui.refresh_status();
                }
            });
            *self.status_timer.borrow_mut() = Some(id);
        }
    }

    fn animate_status_label(self: &Rc<Self>, visible: bool) {
        if let Some(animation) = self.status_fade.borrow_mut().take() {
            animation.pause();
        }
        if self.state.borrow().settings.big_picture_reduce_motion {
            self.status_pill
                .set_opacity(if visible { 1.0 } else { 0.0 });
            self.status_pill.set_visible(visible);
            return;
        }
        if !visible {
            // Keep the pill mapped for the fade-out; the callback hides it only
            // when it is still empty at the end.
            self.status_pill.set_visible(true);
        }
        let from = if visible {
            // A text replacement starts from transparent, which reads as a
            // short crossfade against the window background.
            self.status_pill.set_opacity(0.0);
            0.0
        } else {
            self.status_pill.opacity()
        };
        let to = if visible { 1.0 } else { 0.0 };
        let pill = self.status_pill.clone();
        let label = self.status_label.clone();
        let target = adw::CallbackAnimationTarget::new(move |value| {
            pill.set_opacity(value);
            if value <= 0.001 && label.label().is_empty() {
                pill.set_visible(false);
            }
        });
        let animation = adw::TimedAnimation::new(&self.status_pill, from, to, 150, target);
        animation.play();
        *self.status_fade.borrow_mut() = Some(animation);
    }

    pub fn lang(&self) -> Lang {
        i18n::resolve(self.state.borrow().settings.language.as_deref())
    }

    fn game_name(&self, game_id: &str) -> String {
        self.state
            .borrow()
            .library
            .game(game_id)
            .map(|game| game.name.clone())
            .unwrap_or_else(|| game_id.to_string())
    }

    /// The Big Picture page, if it was opened at least once.
    pub(crate) fn big_picture(&self) -> Option<Rc<BigPicture>> {
        self.big_picture.borrow().clone()
    }

    pub(crate) fn set_big_picture(&self, big_picture: Rc<BigPicture>) {
        *self.big_picture.borrow_mut() = Some(big_picture);
    }

    /// Enters the controller-first interface.
    pub fn enter_big_picture(self: &Rc<Self>) {
        bigpicture::enter(self);
    }

    /// Desktop controller shortcut: the center/guide button opens Big Picture.
    ///
    /// Big Picture's own gamepad reader is separate, so this one only drains
    /// events while the console page is visible and otherwise watches for the
    /// guide press. Both readers can open the same joystick device.
    /// Starts the desktop controller shortcut. It is created lazily so a
    /// `--big-picture` start does not open a second reader before the console
    /// page needs it.
    pub(crate) fn start_desktop_gamepad_watch(self: &Rc<Self>) {
        if self.desktop_gamepad_watch.borrow().is_some() {
            return;
        }
        if self.desktop_gamepads.borrow().is_none() {
            *self.desktop_gamepads.borrow_mut() = Some(gamepad::Gamepads::start());
        }
        let ui = self.clone();
        let watch = {
            let pads = self.desktop_gamepads.borrow();
            pads.as_ref().and_then(|pads| {
                pads.watch(move || {
                    ui.desktop_gamepad_tick();
                    true
                })
            })
        };
        *self.desktop_gamepad_watch.borrow_mut() = watch;
    }

    fn desktop_gamepad_tick(self: &Rc<Self>) {
        let guide = {
            let pads = self.desktop_gamepads.borrow();
            let Some(pads) = pads.as_ref() else {
                return;
            };
            pads.clear_wakeup();
            let events = pads.poll();
            if self.big_picture().is_some_and(|bp| bp.is_active()) {
                return;
            }
            events.iter().any(|event| {
                matches!(
                    event,
                    gamepad::Event::Button {
                        button: gamepad::Button::Guide,
                        pressed: true,
                    }
                )
            })
        };
        if guide {
            self.enter_big_picture();
        }
    }

    /// Shows or hides the category sidebar (Ctrl+B on the desktop).
    pub(crate) fn toggle_sidebar(self: &Rc<Self>) {
        let visible = !self.state.borrow().settings.sidebar_visible;
        self.set_sidebar_visible(visible);
    }

    /// Opens the inline library search field and focuses it (Ctrl+F/Ctrl+K).
    pub(crate) fn open_search(&self) {
        if self.search_button.is_active() {
            self.search.grab_focus();
            self.search.select_region(0, -1);
        } else {
            self.search_button.set_active(true);
        }
    }

    /// Closes the search field and clears its filter (Escape/focus loss).
    pub(crate) fn close_search(&self) {
        if self.search_button.is_active() {
            self.search_button.set_active(false);
        }
    }

    fn set_sidebar_visible(self: &Rc<Self>, visible: bool) {
        self.sidebar_revealer.set_reveal_child(visible);
        self.sidebar_open.set_visible(!visible);
        self.state.borrow_mut().settings.sidebar_visible = visible;
        self.schedule_save_settings();
    }

    /// Real lifecycle state shared by both presentation layers.
    pub fn game_status(&self, id: &str) -> GameStatus {
        self.state
            .borrow()
            .running
            .get(id)
            .map(|tracked| tracked.status)
            .unwrap_or(GameStatus::Idle)
    }

    pub(crate) fn cover_path_for_game(&self, game: &Game, animated: bool) -> Option<PathBuf> {
        cover_path_for(&self.cover_index.borrow(), game, animated)
    }

    /// Registers a cover file written by the manager without rescanning the
    /// whole covers directory.
    pub(crate) fn register_cover_path(&self, path: &std::path::Path) {
        self.cover_index.borrow_mut().insert(path);
    }

    /// Forgets both stored covers of a game after the manager removed them.
    pub(crate) fn forget_cover_paths(&self, game_id: &str) {
        self.cover_index.borrow_mut().remove(game_id);
    }

    /// Pushes manually chosen Big Picture artwork into the live console view.
    pub(crate) fn apply_artwork_paths(&self, game_id: &str, paths: ArtworkPaths) {
        if let Some(bp) = self.big_picture() {
            bp.apply_artwork(game_id, paths, None);
        }
    }

    pub(crate) fn request_cover_thumb(
        &self,
        target: CoverTarget,
        generation: u64,
        source: &std::path::Path,
        width: u32,
        height: u32,
    ) {
        self.thumbs
            .request(target, generation, source, width, height);
    }

    /// Physical pixels per logical pixel for cover thumbnails. Read lazily so
    /// a window created before realization still gets crisp covers on HiDPI.
    pub(crate) fn thumb_scale(&self) -> i32 {
        self.window.scale_factor().max(1)
    }

    /// One-way sync of `rogue-launcher-*.desktop` entries for local games.
    pub fn sync_desktop_entries(self: &Rc<Self>) {
        let games = self.state.borrow().library.games().to_vec();
        std::thread::spawn(move || {
            let (Some(apps), Some(icons)) = (
                rogue_launcher_core::desktop::applications_dir(),
                rogue_launcher_core::desktop::icons_dir(),
            ) else {
                return;
            };
            // `current_exe` points inside the temporary AppImage mount, which
            // disappears when the launcher exits. The `APPIMAGE` variable is
            // the real file path, so generated entries keep working.
            let exe = std::env::var_os("APPIMAGE")
                .map(std::path::PathBuf::from)
                .or_else(|| std::env::current_exe().ok())
                .unwrap_or_else(|| std::path::PathBuf::from("rogue-launcher"));
            let report = rogue_launcher_core::desktop::sync_into(&apps, &icons, &games, &exe);
            if report.created + report.updated + report.removed > 0 {
                tracing::info!(
                    "desktop entries: {} created, {} updated, {} removed",
                    report.created,
                    report.updated,
                    report.removed
                );
            }
        });
    }

    fn connect_signals(self: &Rc<Self>) {
        let ui = self.clone();
        self.search.connect_search_changed(move |entry| {
            ui.state.borrow_mut().search = entry.text().to_string();
            ui.rebuild();
        });

        let ui = self.clone();
        self.search_button.connect_toggled(move |button| {
            if button.is_active() {
                button.set_visible(false);
                ui.search_revealer.set_reveal_child(true);
                ui.search.grab_focus();
                ui.search.select_region(0, -1);
            } else {
                ui.search_revealer.set_reveal_child(false);
                button.set_visible(true);
                if !ui.search.text().is_empty() {
                    ui.search.set_text("");
                }
            }
        });
        let button = self.search_button.clone();
        self.search.connect_stop_search(move |_| {
            button.set_active(false);
            button.grab_focus();
        });
        let focus = gtk::EventControllerFocus::new();
        let ui = self.clone();
        focus.connect_leave(move |_| {
            if ui.search_button.is_active() {
                ui.close_search();
            }
        });
        self.search.add_controller(focus);

        // Scrolling and layout changes move covers into and out of the
        // viewport. Throttle instead of debounce: retune runs every 60 ms
        // while scrolling, so covers entering the viewport start immediately
        // instead of waiting for the user to stop.
        {
            let ui = self.clone();
            self.grid_scroller
                .vadjustment()
                .connect_value_changed(move |_| ui.schedule_retune());
            let ui = self.clone();
            self.grid_scroller
                .connect_map(move |_| ui.schedule_retune());
            let ui = self.clone();
            self.grid
                .connect_layout_changed(move || ui.schedule_retune());
        }
        // Start loading covers as soon as the window is actually mapped instead
        // of waiting for a polling timer.
        let ui = self.clone();
        self.window.connect_map(move |_| ui.queue_cover_loads());

        let ui = self.clone();
        self.empty_add
            .connect_clicked(move |_| ui.add_library_folder());
        let ui = self.clone();
        self.scan_button.connect_clicked(move |_| ui.start_scan());

        let ui = self.clone();
        self.sidebar_open
            .connect_clicked(move |_| ui.toggle_sidebar());

        let ui = self.clone();
        self.sidebar_toggle
            .connect_clicked(move |_| ui.toggle_sidebar());

        let ui = self.clone();
        self.category_list.connect_row_selected(move |_, row| {
            let Some(row) = row else { return };
            let Some(filter) = Filter::from_name(&row.widget_name()) else {
                return;
            };
            ui.state.borrow_mut().filter = filter;
            ui.filter_label.set_label(filter.title(ui.lang()));
            ui.rebuild();
        });

        let ui = self.clone();
        self.preferences_button.connect_clicked(move |_| {
            dialogs::open_settings(ui.clone());
        });
        let ui = self.clone();
        self.big_picture_button.connect_clicked(move |_| {
            ui.enter_big_picture();
        });
        let key = gtk::EventControllerKey::new();
        key.set_propagation_phase(gtk::PropagationPhase::Capture);
        let ui = self.clone();
        key.connect_key_pressed(move |_, key, _, modifiers| {
            let control = modifiers.contains(gtk::gdk::ModifierType::CONTROL_MASK);
            if control
                && key == gtk::gdk::Key::k
                && !ui.big_picture().is_some_and(|bp| bp.is_active())
            {
                ui.open_search();
                return glib::Propagation::Stop;
            }
            if control
                && key == gtk::gdk::Key::f
                && !ui.big_picture().is_some_and(|bp| bp.is_active())
            {
                ui.open_search();
                return glib::Propagation::Stop;
            }
            if control && key == gtk::gdk::Key::b {
                // Inside Big Picture Ctrl+B still leaves it; on the desktop it
                // toggles the category sidebar.
                if ui.big_picture().is_some_and(|bp| bp.is_active()) {
                    bigpicture::toggle(&ui);
                } else {
                    ui.toggle_sidebar();
                }
                return glib::Propagation::Stop;
            }
            if control
                && key == gtk::gdk::Key::r
                && !ui.big_picture().is_some_and(|bp| bp.is_active())
            {
                ui.start_scan();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.window.add_controller(key);

        let ui = self.clone();
        self.window.connect_close_request(move |_| {
            let state = ui.state.borrow();
            if let Err(error) =
                settings::save_settings(&state.dirs.settings_file(), &state.settings)
            {
                tracing::error!("could not save settings: {error}");
            }
            if let Err(error) = state.library.save() {
                tracing::error!("could not save library: {error}");
            }
            glib::Propagation::Proceed
        });
    }

    pub fn rebuild(self: &Rc<Self>) {
        self.content_generation
            .set(self.content_generation.get() + 1);
        if self.defer_desktop.get() {
            self.defer_rebuild_needed.set(true);
            // Big Picture is on screen. Rebuild its visible page directly
            // instead of polling the generation from a timer; building the
            // hidden desktop now would waste CPU and memory. It is rebuilt
            // once when the user leaves Big Picture.
            if let Some(bp) = self.big_picture() {
                bp.content_changed();
            }
            return;
        }
        self.defer_rebuild_needed.set(false);
        // Tiles are created once and then reused: switching category or
        // searching only re-filters and re-sorts them, so no cover is decoded
        // again and scrolling position survives.
        // Compute the visible order first so missing tiles (and therefore
        // covers) are built top-to-bottom in the order the user sees them.
        self.rebuild_view();
        let ordered = self.ordered_visible();
        self.sync_tiles(&ordered);
        self.update_category_counts();
        *self.pending_order.borrow_mut() = ordered.clone();
        self.apply_grid_order(&ordered);
        self.prioritize_pending_covers(&ordered);

        let count = self
            .view
            .borrow()
            .values()
            .filter(|entry| entry.visible)
            .count();
        let lang = self.lang();
        if count == 0 {
            let (searching, filter, has_local, library_empty) = {
                let state = self.state.borrow();
                (
                    !state.search.trim().is_empty(),
                    state.filter,
                    state
                        .library
                        .games()
                        .iter()
                        .any(|game| game.source == Source::Local && !game.hidden),
                    state.library.games().iter().all(|game| game.hidden),
                )
            };
            // First run (or no local games on the All/Local sections): offer
            // the folder picker here instead of keeping it in the toolbar.
            // Once a local game is imported this page disappears.
            let folders = !has_local && !searching && matches!(filter, Filter::All | Filter::Local);
            if folders {
                self.status.set_title(i18n::tr(lang, "no_local_games"));
                self.status
                    .set_description(Some(i18n::tr(lang, "no_local_games_desc")));
            } else if library_empty {
                self.status.set_title(i18n::tr(lang, "no_games"));
                self.status
                    .set_description(Some(i18n::tr(lang, "no_games_desc")));
            } else {
                self.status.set_title(i18n::tr(lang, "no_matches"));
                self.status.set_description(None);
            }
            self.empty_add.set_visible(folders);
        }
        self.stack
            .set_visible_child_name(if count == 0 { "empty" } else { "games" });
        self.queue_cover_loads();
        self.schedule_retune();
    }

    /// Snapshots visibility and sort keys once per rebuild. The GTK filter and
    /// sort callbacks then only do hash lookups instead of scanning the library
    /// and allocating lowercase names for every comparison.
    fn rebuild_view(&self) {
        // Reuse the previous snapshot: lowercasing every name on every
        // search keystroke or category switch dominated rebuild time on
        // large libraries. Entries for vanished/hidden games are retained
        // out below.
        let mut view = std::mem::take(&mut *self.view.borrow_mut());
        {
            let state = self.state.borrow();
            let needle = state.search.trim().to_lowercase();
            let games = state.library.games();
            view.reserve(games.len());
            let mut seen: HashSet<&str> = HashSet::with_capacity(games.len());
            for game in games {
                if game.hidden {
                    continue;
                }
                seen.insert(game.id.as_str());
                let source_ok = match state.filter {
                    Filter::All => true,
                    Filter::Steam => game.source == Source::Steam,
                    Filter::Epic => game.source == Source::Epic,
                    Filter::Local => game.source == Source::Local,
                    Filter::Fixed => game.online_fix,
                };
                let entry = view.entry(game.id.clone()).or_insert_with(|| ViewEntry {
                    visible: false,
                    last_played: 0,
                    added: 0,
                    name: String::new(),
                    raw_name: String::new(),
                });
                if entry.raw_name != game.name {
                    entry.raw_name = game.name.clone();
                    entry.name = game.name.to_lowercase();
                }
                entry.visible = source_ok && (needle.is_empty() || entry.name.contains(&needle));
                entry.last_played = game.last_played;
                entry.added = game.added;
            }
            view.retain(|id, _| seen.contains(id.as_str()));
        }
        *self.view.borrow_mut() = view;
    }

    /// Rebuilds the sidebar from the enabled sources: a disabled origin
    /// disappears from the categories and comes back when re-enabled.
    pub fn refresh_categories(self: &Rc<Self>) {
        let lang = self.lang();
        let (settings, counts) = {
            let state = self.state.borrow();
            (state.settings.clone(), CategoryCounts::new(&state.library))
        };
        fill_category_list(
            &self.category_list,
            lang,
            &settings,
            &counts,
            &self.category_count_labels,
        );
        let current = self.state.borrow().filter;
        let mut selected = false;
        let mut child = self.category_list.first_child();
        while let Some(widget) = child {
            if let Some(row) = widget.downcast_ref::<adw::ActionRow>()
                && Filter::from_name(&row.widget_name()) == Some(current)
            {
                self.category_list.select_row(Some(row));
                selected = true;
                break;
            }
            child = widget.next_sibling();
        }
        if !selected && let Some(row) = self.category_list.row_at_index(0) {
            self.category_list.select_row(Some(&row));
        }
    }

    /// Refreshes the game count next to each sidebar category without
    /// rebuilding the rows (and therefore without touching the selection).
    fn update_category_counts(&self) {
        let counts = CategoryCounts::new(&self.state.borrow().library);
        for (name, label) in self.category_count_labels.borrow().iter() {
            let count = Filter::from_name(name)
                .map(|filter| counts.for_filter(filter))
                .unwrap_or_default();
            label.set_label(&count.to_string());
        }
    }

    /// Applies the desktop cover preset. The grid lays itself out again in the
    /// same allocation pass, so the gap rule never changes.
    pub fn apply_cover_size(self: &Rc<Self>) {
        let size = self.state.borrow().settings.cover_size;
        apply_cover_size_class(&self.grid, size);
        self.grid.set_min_width(size.width());
    }

    /// Visible game ids in display order, computed once per rebuild.
    fn ordered_visible(&self) -> Vec<String> {
        let view = self.view.borrow();
        let mut visible: Vec<(&String, &ViewEntry)> =
            view.iter().filter(|(_, entry)| entry.visible).collect();
        visible.sort_by(|a, b| a.1.order(b.1));
        visible.into_iter().map(|(id, _)| id.clone()).collect()
    }

    /// Shows only the ordered games and moves their tiles into that order.
    /// The widgets are reused, so covers keep playing and nothing is decoded.
    fn apply_grid_order(self: &Rc<Self>, ordered: &[String]) {
        let tiles = self.tiles.borrow();
        let visible: HashSet<&str> = ordered.iter().map(String::as_str).collect();
        for (id, tile) in tiles.iter() {
            let want = visible.contains(id.as_str());
            if tile.child.is_visible() != want {
                tile.child.set_visible(want);
            }
        }
        // Compare by widget pointer instead of allocating every visible
        // tile's name on each rebuild.
        let mut current: Vec<usize> = Vec::with_capacity(ordered.len());
        let mut child = self.grid.first_child();
        while let Some(widget) = child {
            if widget.is_visible() {
                current.push(widget.as_ptr() as usize);
            }
            child = widget.next_sibling();
        }
        let expected: Vec<usize> = ordered
            .iter()
            .filter_map(|id| tiles.get(id))
            .map(|tile| tile.child.as_ptr() as usize)
            .collect();
        if current == expected {
            return;
        }
        for id in ordered {
            if let Some(tile) = tiles.get(id) {
                self.grid.append(&tile.child);
            }
        }
    }

    fn entry_visible(&self, id: &str) -> bool {
        self.view
            .borrow()
            .get(id)
            .is_some_and(|entry| entry.visible)
    }

    fn sync_tiles(self: &Rc<Self>, ordered: &[String]) {
        // One pass over the library: collect new tiles and stale ids, and
        // keep labels in sync on the way. (This used to be three passes,
        // each cloning ids or whole games, on every keystroke.)
        let (mut additions, stale): (Vec<String>, Vec<String>) = {
            let state = self.state.borrow();
            let tiles = self.tiles.borrow();
            let games = state.library.games();
            let mut seen: HashSet<&str> = HashSet::with_capacity(games.len());
            let mut additions = Vec::new();
            for game in games {
                if game.hidden {
                    continue;
                }
                seen.insert(game.id.as_str());
                match tiles.get(&game.id) {
                    Some(tile) => {
                        if tile.name.label() != game.name.as_str() {
                            tile.name.set_label(&game.name);
                        }
                    }
                    None => additions.push(game.id.clone()),
                }
            }
            let stale = tiles
                .keys()
                .filter(|id| !seen.contains(id.as_str()))
                .cloned()
                .collect();
            (additions, stale)
        };
        let rank: HashMap<&str, usize> = ordered
            .iter()
            .enumerate()
            .map(|(index, id)| (id.as_str(), index))
            .collect();
        additions.sort_by_key(|id| rank.get(id.as_str()).copied().unwrap_or(usize::MAX));
        for id in stale {
            if let Some(tile) = self.tiles.borrow_mut().remove(&id) {
                // Stop any animation worker still streaming a tile that is gone.
                tile.generation.fetch_add(1, Ordering::SeqCst);
                self.grid.remove(&tile.child);
            }
        }
        for id in additions {
            let mut set = self.pending_tile_set.borrow_mut();
            if set.insert(id.clone()) {
                self.pending_tiles.borrow_mut().push_back(id);
            }
        }
        self.process_tile_chunk();
    }

    /// Builds at most one frame's worth of pending tiles. When the queue
    /// drains, the latest rebuild order is applied so the grid ends up
    /// exactly as a synchronous build would leave it.
    fn process_tile_chunk(self: &Rc<Self>) {
        const CHUNK: usize = 32;
        let chunk: Vec<String> = {
            let mut pending = self.pending_tiles.borrow_mut();
            let mut set = self.pending_tile_set.borrow_mut();
            let mut chunk = Vec::with_capacity(CHUNK);
            while chunk.len() < CHUNK {
                let Some(id) = pending.pop_front() else {
                    break;
                };
                set.remove(&id);
                chunk.push(id);
            }
            chunk
        };
        if chunk.is_empty() {
            return;
        }
        let games: Vec<Game> = {
            let state = self.state.borrow();
            chunk
                .iter()
                .filter_map(|id| state.library.game(id).filter(|game| !game.hidden).cloned())
                .collect()
        };
        for game in games {
            if self.tiles.borrow().contains_key(&game.id) {
                continue;
            }
            let child = make_tile(self, &game);
            self.grid.append(&child);
        }
        self.schedule_retune();
        if self.pending_tiles.borrow().is_empty() {
            let order = self.pending_order.borrow().clone();
            if !order.is_empty() {
                self.apply_grid_order(&order);
            }
        } else if !self.tile_chunk_scheduled.replace(true) {
            let weak = Rc::downgrade(self);
            glib::timeout_add_local_once(Duration::from_millis(0), move || {
                let Some(ui) = weak.upgrade() else {
                    return;
                };
                ui.tile_chunk_scheduled.set(false);
                ui.process_tile_chunk();
            });
        }
    }

    /// Queues the cover of one game for a view. The path is resolved through
    /// the cached directory index, so no `read_dir` runs per tile.
    pub(crate) fn enqueue_cover(&self, target: CoverTarget, game: &Game) {
        let global = self.state.borrow().settings.cover_type;
        let desired = {
            let index = self.cover_index.borrow();
            cover_for_display(&index, game, global)
        };
        let Some((path, animated)) = desired else {
            return;
        };
        let mut pending = self.pending_covers.borrow_mut();
        let item = PendingCover {
            target: target.clone(),
            path,
            animated,
        };
        if let Some(existing) = pending.iter_mut().find(|item| item.target == target) {
            *existing = item;
        } else {
            pending.push_back(item);
        }
    }

    /// Moves covers that are still waiting for their turn to the front in the
    /// current display order, so the visible top rows load first after a
    /// filter change or a rebuild.
    fn prioritize_pending_covers(&self, ordered: &[String]) {
        let rank: HashMap<&str, usize> = ordered
            .iter()
            .enumerate()
            .map(|(index, id)| (id.as_str(), index))
            .collect();
        let mut pending = self.pending_covers.borrow_mut();
        if pending.len() < 2 {
            return;
        }
        let mut items: Vec<PendingCover> = pending.drain(..).collect();
        items.sort_by_key(|item| match &item.target {
            CoverTarget::Grid(id) => rank.get(id.as_str()).copied().unwrap_or(usize::MAX),
            CoverTarget::BigPicture(_) => usize::MAX,
        });
        pending.extend(items);
    }

    /// Hands covers to GTK a few at a time so startup and scrolling stay
    /// responsive even with hundreds of games.
    pub fn queue_cover_loads(self: &Rc<Self>) {
        // Nothing can be seen before the window is mapped: the map signal
        // calls this again with the real scale factor and layout available.
        if !self.window.is_mapped() {
            return;
        }
        let mut batch = Vec::with_capacity(COVERS_PER_TICK);
        {
            let mut pending = self.pending_covers.borrow_mut();
            for _ in 0..COVERS_PER_TICK {
                let Some(item) = pending.pop_front() else {
                    break;
                };
                batch.push(item);
            }
        }
        if batch.is_empty() {
            return;
        }
        let more = !self.pending_covers.borrow().is_empty();
        for item in batch {
            match item.target {
                CoverTarget::Grid(id) => self.load_cover(&id, item.path, item.animated),
                CoverTarget::BigPicture(_) => {}
            }
        }
        if more {
            let ui = self.clone();
            glib::timeout_add_local_once(Duration::from_millis(1), move || ui.queue_cover_loads());
        }
    }

    /// Refreshes a single game in place. Saving a game or downloading one
    /// cover must not rebuild and re-decode every cover in the library.
    pub fn update_tile(self: &Rc<Self>, game_id: &str) {
        let (game, global) = {
            let state = self.state.borrow();
            let Some(game) = state.library.game(game_id).cloned() else {
                return;
            };
            (game, state.settings.cover_type)
        };
        // A rename changes the sort order in both presentation layers. Covers
        // and other metadata only refresh the affected game, so a full cover
        // update never rebuilds the whole Big Picture list.
        let renamed = self
            .tiles
            .borrow()
            .get(game_id)
            .is_some_and(|tile| tile.name.label() != game.name.as_str());
        if renamed {
            self.content_generation
                .set(self.content_generation.get() + 1);
            // The desktop order uses the name as its last key. Move the tile
            // now instead of waiting for the next filter or scan to rebuild.
            if !self.defer_desktop.get() {
                self.rebuild();
            }
        }
        // Big Picture uses the same library: refresh the one affected card and
        // its backdrop, never the whole interface.
        bigpicture::cover_changed(self, game_id);
        if let Some(tile) = self.tiles.borrow().get(game_id) {
            tile.name.set_label(&game.name);
        }
        if !self.tiles.borrow().contains_key(game_id) {
            return;
        }

        let desired = {
            let index = self.cover_index.borrow();
            cover_for_display(&index, &game, global)
        };
        match desired {
            Some((path, animated)) => self.load_cover(game_id, path, animated),
            None => self.clear_cover(game_id),
        }
    }

    /// Forces a cover to reload even when the file path is unchanged.
    /// Cover files are named by game id and kind, so picking a different cover
    /// of the same kind overwrites the same path.
    pub fn reload_cover_tile(self: &Rc<Self>, game_id: &str) {
        if let Some(tile) = self.tiles.borrow().get(game_id) {
            *tile.cover_path.borrow_mut() = None;
            tile.animated.set(false);
            tile.animating.set(false);
            tile.generation.fetch_add(1, Ordering::SeqCst);
            tile.picture.set_file(None::<&gio::File>);
            tile.picture.set_paintable(None::<&gtk::gdk::Texture>);
        }
        self.update_tile(game_id);
    }

    /// Reloads every cover in place, e.g. after switching between static and
    /// animated artwork. Tiles and rows are kept, so only the images change.
    /// Paths are resolved in one pass under a single state/index borrow
    /// instead of cloning each game and re-borrowing twice per tile.
    pub fn reload_all_covers(self: &Rc<Self>) {
        let resolved: Vec<(String, Option<(PathBuf, bool)>)> = {
            let state = self.state.borrow();
            let index = self.cover_index.borrow();
            let tiles = self.tiles.borrow();
            let global = state.settings.cover_type;
            state
                .library
                .games()
                .iter()
                .filter(|game| tiles.contains_key(&game.id))
                .map(|game| (game.id.clone(), cover_for_display(&index, game, global)))
                .collect()
        };
        for (id, desired) in resolved {
            if let Some(tile) = self.tiles.borrow().get(&id) {
                *tile.cover_path.borrow_mut() = None;
                tile.animated.set(false);
                tile.animating.set(false);
                tile.generation.fetch_add(1, Ordering::SeqCst);
                tile.picture.set_file(None::<&gio::File>);
                tile.picture.set_paintable(None::<&gtk::gdk::Texture>);
            }
            bigpicture::cover_changed(self, &id);
            match desired {
                Some((path, animated)) => self.load_cover(&id, path, animated),
                None => self.clear_cover(&id),
            }
        }
    }

    /// Loads (or reloads) the cover of one tile: a cached thumbnail is shown
    /// immediately and animated covers additionally queue a frame worker.
    pub fn load_cover(self: &Rc<Self>, game_id: &str, path: PathBuf, animated: bool) {
        let generation = {
            let tiles = self.tiles.borrow();
            let Some(tile) = tiles.get(game_id) else {
                return;
            };
            let same = {
                let current = tile.cover_path.borrow();
                current.as_ref() == Some(&path) && tile.animated.get() == animated
            };
            if same {
                return;
            }
            *tile.cover_path.borrow_mut() = Some(path.clone());
            tile.animated.set(animated);
            tile.animating.set(false);
            animated::invalidate(&tile.generation)
        };
        let Some(generation_arc) = self
            .tiles
            .borrow()
            .get(game_id)
            .map(|tile| tile.generation.clone())
        else {
            return;
        };
        let size = self.state.borrow().settings.cover_size;
        let (width, height) = cover_dims(size);
        let scale = self.thumb_scale();
        self.thumbs.request(
            CoverTarget::Grid(game_id.to_string()),
            generation,
            &path,
            (width * scale) as u32,
            (height * scale) as u32,
        );
        if animated {
            self.queue_animation(AnimTask {
                key: game_id.to_string(),
                path,
                generation: generation_arc,
                my_generation: generation,
                width,
                height,
                fps: 0,
                token: animated::next_token(),
            });
            // The tile may not have been laid out yet when its cover arrives;
            // retry once the pending layout pass has assigned its bounds.
            self.schedule_retune();
        }
    }

    /// Clears the picture of a tile and restores the placeholder icon.
    fn clear_cover(self: &Rc<Self>, game_id: &str) {
        let tiles = self.tiles.borrow();
        let Some(tile) = tiles.get(game_id) else {
            return;
        };
        if tile.cover_path.borrow().is_none() {
            return;
        }
        *tile.cover_path.borrow_mut() = None;
        tile.animated.set(false);
        tile.animating.set(false);
        tile.generation.fetch_add(1, Ordering::SeqCst);
        tile.picture.set_file(None::<&gio::File>);
        tile.picture.set_paintable(None::<&gtk::gdk::Texture>);
    }

    /// Adds an animation to the queue, replacing a pending entry for the same
    /// tile, then starts as many workers as the budget allows.
    fn queue_animation(self: &Rc<Self>, task: AnimTask) {
        self.queue_animation_inner(task, true);
    }

    fn queue_animation_inner(self: &Rc<Self>, task: AnimTask, pump: bool) {
        {
            let mut scheduler = self.animations.borrow_mut();
            if let Some(existing) = scheduler.queue.iter_mut().find(|item| item.key == task.key) {
                *existing = task;
            } else {
                scheduler.queue.push_back(task);
            }
        }
        if pump {
            self.pump_animations();
        }
    }

    fn pump_animations(self: &Rc<Self>) {
        if self.animations_paused.get() > 0 {
            return;
        }
        loop {
            let task = {
                let mut scheduler = self.animations.borrow_mut();
                if scheduler.starting.len() >= MAX_ANIMATION_PREPARES {
                    return;
                }
                // Only start covers the user can actually see. Playback has no
                // limit: every visible cover animates. `starting` only bounds
                // how many are decoded at once.
                let index = scheduler.queue.iter().position(|task| {
                    self.animation_target_current(&task.key, task.my_generation)
                        && self.target_visible(&task.key)
                        // Never spawn a second worker for a cover that is
                        // already preparing or playing: duplicate frame
                        // streams cause flicker and double the CPU.
                        && !scheduler.starting.values().any(|key| key == &task.key)
                        && !scheduler.playing.values().any(|key| key == &task.key)
                });
                let Some(index) = index else {
                    return;
                };
                let task = scheduler.queue.remove(index).expect("checked index");
                scheduler.starting.insert(task.token, task.key.clone());
                task
            };
            tracing::debug!("animation preparing for {}", task.key);
            self.set_target_animating(&task.key, true);
            animated::spawn_with_fps_limit(
                task.key,
                task.path,
                task.generation,
                task.my_generation,
                self.tx.clone(),
                task.width,
                task.height,
                task.fps,
                task.token,
                self.anim_cache_dir.clone(),
            );
        }
    }

    /// Stops every animation (starting or playing) and forgets the queue.
    fn stop_all_animations(self: &Rc<Self>) {
        let keys: Vec<String> = {
            let scheduler = self.animations.borrow();
            scheduler
                .starting
                .values()
                .chain(scheduler.playing.values())
                .cloned()
                .collect()
        };
        for key in keys {
            self.stop_animation_target(&key);
            self.set_target_animating(&key, false);
            self.restore_static(&key);
        }
        let mut scheduler = self.animations.borrow_mut();
        scheduler.starting.clear();
        scheduler.playing.clear();
        scheduler.queue.clear();
    }

    fn stop_animation_target(&self, key: &str) {
        if let Some(tile) = self.tiles.borrow().get(key) {
            animated::invalidate(&tile.generation);
        }
    }

    /// Pauses all cover animations while a modal dialog is open. Nested
    /// dialogs use a counter.
    pub fn pause_animations(self: &Rc<Self>) {
        let paused = self.animations_paused.get();
        self.animations_paused.set(paused + 1);
        if paused == 0 {
            // Snapshot the active set before tearing it down so resume only
            // restarts what was actually running (plus queued tasks), not
            // every animated tile in the library.
            let keys: Vec<String> = {
                let scheduler = self.animations.borrow();
                let mut keys: Vec<String> = scheduler
                    .starting
                    .values()
                    .chain(scheduler.playing.values())
                    .cloned()
                    .collect();
                for task in &scheduler.queue {
                    if !keys.contains(&task.key) {
                        keys.push(task.key.clone());
                    }
                }
                keys
            };
            *self.paused_animation_keys.borrow_mut() = keys;
            self.stop_all_animations();
        }
    }

    /// Resumes the animations that were active when playback paused. Tiles
    /// that scroll into view later are queued by the usual cover-load and
    /// retune paths.
    pub fn resume_animations(self: &Rc<Self>) {
        let paused = self.animations_paused.get();
        self.animations_paused.set(paused.saturating_sub(1));
        if paused > 1 {
            return;
        }
        let keys = std::mem::take(&mut *self.paused_animation_keys.borrow_mut());
        if keys.is_empty() {
            // Paused before anything had started (e.g. a dialog in the first
            // frames): fall back to the full visible requeue.
            self.requeue_visible_animations();
        } else {
            let size = self.state.borrow().settings.cover_size;
            let (width, height) = cover_dims(size);
            for key in &keys {
                let still_animated = self
                    .tiles
                    .borrow()
                    .get(key)
                    .is_some_and(|tile| tile.animated.get());
                if still_animated {
                    self.requeue_animation_sized(key, width, height, false);
                }
            }
            self.pump_animations();
        }
        self.retune_animations();
    }

    /// Starts an animated preview owned by the cover manager. The preview has
    /// its own generation so reopening a carousel invalidates old workers.
    /// Decodes are queued with a small budget: a carousel can contain a dozen
    /// full animations and starting them all at once would stall the dialog.
    pub(crate) fn start_preview_animation(
        &self,
        key: String,
        picture: gtk::Picture,
        source: PathBuf,
        width: i32,
        height: i32,
    ) {
        self.stop_preview_animation(&key);
        self.preview_queue.borrow_mut().push_back(PreviewTask {
            key,
            picture,
            source,
            width,
            height,
        });
        self.pump_preview_animations();
    }

    pub(crate) fn stop_preview_animation(&self, key: &str) {
        self.preview_queue
            .borrow_mut()
            .retain(|task| task.key != key);
        if let Some(animation) = self.preview_animations.borrow_mut().remove(key) {
            animated::invalidate(&animation.generation);
        }
    }

    pub(crate) fn stop_preview_animations_with_prefix(&self, prefix: &str) {
        self.preview_queue
            .borrow_mut()
            .retain(|task| !task.key.starts_with(prefix));
        let keys: Vec<String> = self
            .preview_animations
            .borrow()
            .keys()
            .filter(|key| key.starts_with(prefix))
            .cloned()
            .collect();
        for key in keys {
            self.stop_preview_animation(&key);
        }
    }

    fn pump_preview_animations(&self) {
        const MAX_PREVIEW_PREPARES: usize = 2;
        while self.preview_starting.get() < MAX_PREVIEW_PREPARES {
            let Some(task) = self.preview_queue.borrow_mut().pop_front() else {
                return;
            };
            let generation = Arc::new(AtomicU64::new(1));
            let my_generation = generation.load(Ordering::SeqCst);
            self.preview_animations.borrow_mut().insert(
                task.key.clone(),
                PreviewAnimation {
                    picture: task.picture,
                    generation: generation.clone(),
                },
            );
            let token = animated::next_token();
            self.preview_tokens
                .borrow_mut()
                .insert(token, task.key.clone());
            self.preview_starting
                .set(self.preview_starting.get().saturating_add(1));
            animated::spawn_with_fps_limit(
                task.key,
                task.source,
                generation,
                my_generation,
                self.tx.clone(),
                task.width,
                task.height,
                30,
                token,
                self.anim_cache_dir.join("preview"),
            );
        }
    }

    fn requeue_visible_animations(self: &Rc<Self>) {
        let keys: Vec<String> = self
            .tiles
            .borrow()
            .iter()
            .filter(|(_, tile)| tile.animated.get())
            .map(|(id, _)| id.clone())
            .collect();
        for key in keys {
            self.requeue_animation(&key);
        }
    }

    /// Runs `f` against the cached cover-source index, reloading it from
    /// disk only when another writer changed the file.
    pub(crate) fn with_cover_sources<R>(
        &self,
        f: impl FnOnce(&rogue_launcher_core::cover_sources::CoverSources) -> R,
    ) -> R {
        let mut slot = self.cover_sources.borrow_mut();
        if slot.is_none() {
            let dirs = self.state.borrow().dirs.clone();
            *slot = Some(rogue_launcher_core::cover_sources::CoverSources::open(
                rogue_launcher_core::cover_sources::sources_file(&dirs),
            ));
        }
        let sources = slot.as_mut().expect("just initialized");
        sources.reload_if_changed();
        f(sources)
    }

    /// Debounced settings write used by dialogs (sliders and text fields can
    /// fire dozens of changes per second).
    pub fn schedule_save_settings(self: &Rc<Self>) {
        if let Some(id) = self.settings_save.borrow_mut().take() {
            id.remove();
        }
        let ui = self.clone();
        let id = glib::timeout_add_local_once(Duration::from_millis(300), move || {
            ui.settings_save.borrow_mut().take();
            ui.save_settings_now();
        });
        *self.settings_save.borrow_mut() = Some(id);
    }

    pub fn save_settings_now(&self) {
        let state = self.state.borrow();
        if let Err(error) = settings::save_settings(&state.dirs.settings_file(), &state.settings) {
            tracing::error!("could not save settings: {error}");
        }
    }

    /// Debounced library write used by the game editor.
    pub fn schedule_save_library(self: &Rc<Self>) {
        if let Some(id) = self.library_save.borrow_mut().take() {
            id.remove();
        }
        let ui = self.clone();
        let id = glib::timeout_add_local_once(Duration::from_millis(300), move || {
            ui.library_save.borrow_mut().take();
            ui.save_library_now();
        });
        *self.library_save.borrow_mut() = Some(id);
    }

    pub fn save_library_now(&self) {
        let state = self.state.borrow();
        if let Err(error) = state.library.save() {
            tracing::error!("could not save library: {error}");
        }
    }

    /// True when the tile or row is inside the visible viewport and actually
    /// mapped. Filtered out games and the hidden view do not animate.
    fn target_visible(&self, key: &str) -> bool {
        self.target_visibility(key, false)
    }

    /// Like [`Ui::target_visible`] but treats an unavailable allocation as
    /// "keep running". Used to decide whether a playing animation may stop.
    fn target_should_keep(&self, key: &str) -> bool {
        self.target_visibility(key, true)
    }

    fn target_visibility(&self, key: &str, keep_on_unknown: bool) -> bool {
        let game_id = key;
        // Filtered-out or hidden games must not animate even if their widget
        // still has a stale allocation.
        if !self.entry_visible(game_id) {
            return false;
        }
        let (widget, content, scroller) = {
            let tiles = self.tiles.borrow();
            let Some(tile) = tiles.get(key) else {
                return false;
            };
            (
                tile.child.clone(),
                self.grid.clone().upcast::<gtk::Widget>(),
                &self.grid_scroller,
            )
        };
        if !widget.is_mapped() {
            return false;
        }
        let Some(bounds) = widget.compute_bounds(&content) else {
            // During a scroll the allocation can be briefly unavailable. Do
            // not stop a running animation because of that; just do not start
            // a new one.
            return keep_on_unknown;
        };
        let adjustment = scroller.vadjustment();
        let top = adjustment.value();
        let visible_height = scroller.height().max(1) as f64;
        let bottom = top + visible_height;
        // Strict viewport test: covers outside the rendered area must not
        // waste CPU/GPU on frames nobody can see. They are started and stopped
        // as they enter or leave the visible viewport.
        let y0 = bounds.y() as f64;
        let y1 = y0 + bounds.height() as f64;
        y1 > top && y0 < bottom
    }

    /// Schedules a throttled visibility re-evaluation. Called on scrolling,
    /// grid layout changes and new animated covers.
    fn schedule_retune(self: &Rc<Self>) {
        if self.retune_throttle.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_millis(60), move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            ui.retune_throttle.borrow_mut().take();
            ui.retune_animations();
        });
        *self.retune_throttle.borrow_mut() = Some(id);
    }

    /// Stops animations that scrolled out of view and starts the queued ones
    /// that are visible now. Throttled by [`Ui::schedule_retune`].
    fn retune_animations(self: &Rc<Self>) {
        let running: Vec<String> = {
            let scheduler = self.animations.borrow();
            scheduler
                .starting
                .values()
                .chain(scheduler.playing.values())
                .cloned()
                .collect()
        };
        let to_stop: Vec<String> = running
            .into_iter()
            .filter(|key| !self.target_should_keep(key))
            .collect();
        if !to_stop.is_empty() {
            let size = self.state.borrow().settings.cover_size;
            let (width, height) = cover_dims(size);
            for key in to_stop {
                tracing::debug!("animation stopped offscreen for {key}");
                self.stop_animation_target(&key);
                self.set_target_animating(&key, false);
                self.restore_static(&key);
                // Keep it queued so it restarts when it enters the viewport.
                self.requeue_animation_sized(&key, width, height, false);
            }
        }
        self.pump_animations();
    }

    /// Rebuilds the animation task of one existing target from its current
    /// cover, queuing it for playback when it becomes visible.
    fn requeue_animation(self: &Rc<Self>, key: &str) {
        let size = self.state.borrow().settings.cover_size;
        let (width, height) = cover_dims(size);
        self.requeue_animation_sized(key, width, height, true);
    }

    fn requeue_animation_sized(self: &Rc<Self>, key: &str, width: i32, height: i32, pump: bool) {
        let task = {
            let tiles = self.tiles.borrow();
            tiles.get(key).and_then(|tile| {
                let path = tile.cover_path.borrow().clone()?;
                Some(AnimTask {
                    key: key.to_string(),
                    path,
                    generation: tile.generation.clone(),
                    my_generation: tile.generation.load(Ordering::SeqCst),
                    width,
                    height,
                    fps: 0,
                    token: animated::next_token(),
                })
            })
        };
        if let Some(task) = task {
            self.queue_animation_inner(task, pump);
        }
    }

    fn animation_target_current(&self, key: &str, generation: u64) -> bool {
        self.tiles
            .borrow()
            .get(key)
            .is_some_and(|tile| tile.generation.load(Ordering::SeqCst) == generation)
    }

    fn set_target_animating(&self, key: &str, running: bool) {
        if let Some(tile) = self.tiles.borrow().get(key) {
            tile.animating.set(running);
        }
    }

    /// Restores the cached thumbnail of a tile whose frame worker exited.
    fn restore_static(self: &Rc<Self>, key: &str) {
        let info = {
            let tiles = self.tiles.borrow();
            tiles.get(key).and_then(|tile| {
                let path = tile.cover_path.borrow().clone()?;
                Some((path, tile.generation.load(Ordering::SeqCst)))
            })
        };
        let Some((path, generation)) = info else {
            return;
        };
        let size = self.state.borrow().settings.cover_size;
        let (width, height) = cover_dims(size);
        let scale = self.thumb_scale();
        self.thumbs.request(
            CoverTarget::Grid(key.to_string()),
            generation,
            &path,
            (width * scale) as u32,
            (height * scale) as u32,
        );
    }

    /// Shows the lifecycle state as a full-cover overlay with a short fade.
    fn set_tile_status(&self, game_id: &str, status: GameStatus) {
        let lang = self.lang();
        let tiles = self.tiles.borrow();
        let Some(tile) = tiles.get(game_id) else {
            return;
        };
        if let Some(id) = tile.status_fade.borrow_mut().take() {
            id.remove();
        }
        let (text, css, spinner) = match status {
            GameStatus::Idle => (None, "", false),
            GameStatus::Launching => (
                Some(match lang {
                    Lang::It => "AVVIO IN CORSO",
                    Lang::En => "LAUNCHING",
                }),
                "status-launching",
                true,
            ),
            GameStatus::Running => (
                Some(match lang {
                    Lang::It => "IN GIOCO",
                    Lang::En => "IN GAME",
                }),
                "status-running",
                false,
            ),
            GameStatus::Stopping => (
                Some(match lang {
                    Lang::It => "CHIUSURA IN CORSO",
                    Lang::En => "STOPPING",
                }),
                "status-stopping",
                false,
            ),
            GameStatus::Error => (
                Some(match lang {
                    Lang::It => "ERRORE DI AVVIO",
                    Lang::En => "LAUNCH ERROR",
                }),
                "status-error",
                false,
            ),
        };
        for class in [
            "status-launching",
            "status-running",
            "status-stopping",
            "status-error",
        ] {
            tile.status_overlay.remove_css_class(class);
        }
        if !css.is_empty() {
            tile.status_overlay.add_css_class(css);
        }
        // A tile that is launching, running or stopping must not react to
        // clicks: the cover is covered by the state overlay, so launching it
        // again from underneath is never intended.
        let busy = matches!(
            status,
            GameStatus::Launching | GameStatus::Running | GameStatus::Stopping
        );
        tile.child.set_sensitive(!busy);
        tile.edit.set_visible(!busy);
        tile.status_label.set_label(text.unwrap_or(""));
        if spinner {
            tile.status_spinner.set_visible(true);
            tile.status_spinner.start();
        } else {
            tile.status_spinner.stop();
            tile.status_spinner.set_visible(false);
        }

        let overlay = tile.status_overlay.clone();
        let fade = tile.status_fade.clone();
        let fade_inner = fade.clone();
        let start = overlay.opacity();
        let target = if text.is_some() { 1.0 } else { 0.0 };
        if target > start && !overlay.is_visible() {
            overlay.set_visible(true);
        }
        let mut step = 0u32;
        let frames = 6u32;
        let id = glib::timeout_add_local(Duration::from_millis(33), move || {
            step += 1;
            let progress = (step as f64 / frames as f64).min(1.0);
            overlay.set_opacity(start + (target - start) * progress);
            if step >= frames {
                if target == 0.0 {
                    overlay.set_visible(false);
                }
                *fade_inner.borrow_mut() = None;
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
        *fade.borrow_mut() = Some(id);
    }

    pub fn setup_monitors(self: &Rc<Self>) {
        let mut paths = Vec::new();
        let mut local_roots: Vec<PathBuf> = Vec::new();
        let scan_local;
        {
            let state = self.state.borrow();
            scan_local = state.settings.scan_local;
            if state.settings.scan_local {
                local_roots = state.settings.local_library_dirs.clone();
            }
            for root in &state.settings.local_library_dirs {
                if !root.is_dir() {
                    continue;
                }
                paths.push(root.clone());
                // A game folder is often copied in stages: watch its children
                // too, so the executable arriving later still triggers a scan.
                if let Ok(entries) = std::fs::read_dir(root) {
                    for entry in entries.flatten() {
                        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                            paths.push(entry.path());
                        }
                    }
                }
            }
            for steamapps in rogue_launcher_core::import::steam::find_steamapps_dirs() {
                paths.push(steamapps);
            }
            if let Some(epic) = state.settings.epic_data_dir.clone() {
                paths.push(epic);
            } else if let Some(home) = dirs::home_dir() {
                paths.push(home.join(".local/share/com.epicgames.eglv2"));
            }
        }
        paths.sort();
        paths.dedup();
        // After most scans the watched set is identical: keep the existing
        // monitors (and folder watcher) instead of tearing down and
        // recreating every watch on the main thread.
        {
            let state = self.state.borrow();
            if state.monitor_paths == paths && state.monitor_scan_local == scan_local {
                return;
            }
        }
        let desired_paths = paths.clone();

        let debounce: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let mut monitors = Vec::new();
        for path in paths {
            if !path.is_dir() {
                continue;
            }
            let Ok(monitor) = gio::File::for_path(&path)
                .monitor(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            else {
                continue;
            };
            let weak = Rc::downgrade(self);
            let debounce = debounce.clone();
            let debounce_fired = debounce.clone();
            let watched = path.clone();
            monitor.connect_changed(move |_, _, _, _| {
                if let Some(id) = debounce.borrow_mut().take() {
                    id.remove();
                }
                let weak = weak.clone();
                let watched = watched.clone();
                let fired = debounce_fired.clone();
                let id = glib::timeout_add_local(Duration::from_millis(600), move || {
                    // The callback returns Break, so GLib destroys the source.
                    // Drop our handle too: keeping it would make the next
                    // change event call remove() on an already-dead source and
                    // panic the main loop.
                    fired.borrow_mut().take();
                    let Some(ui) = weak.upgrade() else {
                        return glib::ControlFlow::Break;
                    };
                    tracing::info!("change detected in {}, rescanning", watched.display());
                    ui.start_scan();
                    glib::ControlFlow::Break
                });
                *debounce.borrow_mut() = Some(id);
            });
            monitors.push(monitor);
        }
        {
            let mut state = self.state.borrow_mut();
            state.monitors = monitors;
            state.monitor_paths = desired_paths;
            state.monitor_scan_local = scan_local;
        }
        self.spawn_folder_watcher(local_roots);
    }

    /// Polling safety net behind the filesystem monitors. Some filesystems
    /// (external drives, network mounts) never deliver events, and a copy
    /// that finishes while a scan re-creates the monitors can fall into the
    /// gap. A sleeping thread fingerprints the configured roots every two
    /// seconds and asks for a scan only when something actually changed, so
    /// the main loop stays quiet while nothing happens. Each call retires
    /// the previous thread through the generation counter.
    fn spawn_folder_watcher(self: &Rc<Self>, roots: Vec<PathBuf>) {
        let generation = self
            .folder_watcher_generation
            .fetch_add(1, Ordering::SeqCst)
            + 1;
        if roots.is_empty() {
            return;
        }
        let watch = self.folder_watcher_generation.clone();
        let tx = self.tx.clone();
        std::thread::Builder::new()
            .name("rogue-launcher-folders".into())
            .spawn(move || {
                let mut signature = import::local::folder_signature(&roots);
                loop {
                    std::thread::sleep(Duration::from_secs(2));
                    if watch.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    let current = import::local::folder_signature(&roots);
                    if current != signature {
                        signature = current;
                        if tx.send(Job::LibraryFoldersChanged).is_err() {
                            return;
                        }
                    }
                }
            })
            .ok();
    }

    pub fn queue_executable_prompts(self: &Rc<Self>, ids: Vec<String>) {
        if ids.is_empty() {
            return;
        }
        {
            let mut queue = self.exe_prompt_queue.borrow_mut();
            for id in ids {
                if !queue.contains(&id) {
                    queue.push(id);
                }
            }
        }
        self.prompt_next_executable();
    }

    fn prompt_next_executable(self: &Rc<Self>) {
        if self.exe_prompt_open.get() {
            return;
        }
        let next = self.exe_prompt_queue.borrow_mut().first().cloned();
        let Some(game_id) = next else {
            return;
        };
        let exists = self
            .state
            .borrow()
            .library
            .game(&game_id)
            .is_some_and(|game| {
                !game.hidden && rogue_launcher_core::import::local::needs_executable_choice(game)
            });
        if !exists {
            self.exe_prompt_queue.borrow_mut().remove(0);
            self.prompt_next_executable();
            return;
        }
        self.exe_prompt_open.set(true);
        let ui = self.clone();
        dialogs::prompt_executable_choice(ui.clone(), &game_id, move || {
            ui.exe_prompt_queue.borrow_mut().remove(0);
            ui.exe_prompt_open.set(false);
            ui.prompt_next_executable();
        });
    }

    pub fn start_scan(&self) {
        let settings = self.state.borrow().settings.clone();
        let tx = self.tx.clone();
        let total = usize::from(settings.scan_steam)
            + usize::from(settings.scan_epic)
            + usize::from(settings.scan_local);
        *self.scan_task.borrow_mut() = Some(self.status_service.begin(
            crate::status::StatusKind::Scan,
            crate::status::scanning(self.lang()),
            (total > 0).then_some(total),
        ));
        std::thread::spawn(move || {
            tracing::info!("scanning Steam, Epic and local libraries");
            let report = import::scan_all_with_progress(&settings, |done, total| {
                let _ = tx.send(Job::ScanProgress { done, total });
            });
            let _ = tx.send(Job::Scanned(report));
        });
    }

    /// `prune` gives a full refresh its meaning: a game whose cover is not
    /// found by any enabled provider loses its stored file instead of keeping
    /// artwork from a source the user disabled.
    pub fn start_cover_download(
        self: &Rc<Self>,
        games: Vec<Game>,
        force: bool,
        quiet: bool,
        prune: bool,
    ) {
        if self.cover_running.get() {
            if quiet {
                // A manual update is already using the worker. Replay these
                // games as soon as it finishes instead of showing a status message.
                self.pending_auto_covers.borrow_mut().extend(games);
            } else {
                self.status_service.notify(
                    crate::status::StatusLevel::Info,
                    i18n::tr(self.lang(), "cover_update_running"),
                );
            }
            return;
        }
        let (dirs, configs) = {
            let state = self.state.borrow();
            (state.dirs.clone(), state.settings.providers.clone())
        };
        let now = util::now_unix();
        let mut seen = std::collections::HashSet::new();
        let games: Vec<Game> = self.with_cover_sources(|sources| {
            games
                .into_iter()
                .filter(|game| seen.insert(game.id.clone()))
                .filter(|game| sources.should_query_any(&game.id, force, now))
                .collect()
        });
        if games.is_empty() {
            if !quiet {
                self.status_service.notify(
                    crate::status::StatusLevel::Info,
                    i18n::tr(self.lang(), "cover_update_nothing"),
                );
            }
            return;
        }
        let providers_ready = configs
            .iter()
            .any(|config| config.enabled && config.has_credentials());
        if !prune && !providers_ready && games.iter().all(|game| game.cover_url.is_none()) {
            if !quiet {
                self.status_service.notify(
                    crate::status::StatusLevel::Error,
                    i18n::tr(self.lang(), "cover_no_providers"),
                );
            }
            return;
        }

        let total = games.len();
        self.cover_quiet.set(quiet);
        self.cover_running.set(true);
        let cancel = Arc::new(AtomicBool::new(false));
        if !quiet {
            *self.cover_task.borrow_mut() = Some(self.status_service.begin(
                crate::status::StatusKind::Covers,
                crate::status::covers(self.lang()),
                Some(total),
            ));
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            run_cover_update(games, dirs, configs, CoverOptions { prune }, cancel, tx);
        });
    }

    /// Called after a scan merges freshly discovered games. Both the cover
    /// providers and the Big Picture asset worker are filled in the background
    /// with the user's current settings; no dialog is disturbed.
    fn auto_fetch_new_games(self: &Rc<Self>, games: Vec<Game>) {
        if games.is_empty() {
            return;
        }
        tracing::info!(
            "fetching covers and Big Picture assets for {} new game(s)",
            games.len()
        );
        // Steam is keyless, so request the batch even without a SteamGridDB
        // key; the fetcher skips the keyed provider when the key is empty.
        let key = self.state.borrow().settings.sgdb_key().unwrap_or_default();
        self.artwork_fetcher.request_batch(games.clone(), &key);
        self.start_cover_download(games, false, true, false);
    }

    /// Deletes a local game folder from disk. Steam/Epic games and paths that
    /// are not safe single game folders are refused. An already missing folder
    /// still removes the library entry.
    pub fn remove_local_game(self: &Rc<Self>, game_id: &str, delete_prefix: bool) {
        let (game, settings, dirs, busy, protected_roots) = {
            let state = self.state.borrow();
            let Some(game) = state.library.game(game_id).cloned() else {
                return;
            };
            let busy = state.running.get(game_id).is_some_and(|tracked| {
                matches!(
                    tracked.status,
                    GameStatus::Launching | GameStatus::Running | GameStatus::Stopping
                )
            });
            // Configured folders plus the parent folder shared with the other
            // local games: a single game folder must never be confused with a
            // whole library root, even when Preferences no longer lists it.
            let mut protected_roots = state.settings.local_library_dirs.clone();
            for other in state.library.games() {
                if other.id != game.id
                    && other.source == Source::Local
                    && let Some(root) = other.meta_path(meta::ROOT)
                    && let Some(parent) = root.parent()
                {
                    protected_roots.push(parent.to_path_buf());
                }
            }
            (
                game,
                state.settings.clone(),
                state.dirs.clone(),
                busy,
                protected_roots,
            )
        };
        if game.source != Source::Local {
            return;
        }
        if busy {
            self.status_service.notify(
                crate::status::StatusLevel::Error,
                crate::status::game_running(self.lang(), &game.name),
            );
            return;
        }
        let Some(root) = game.meta_path(meta::ROOT).or_else(|| game.location()) else {
            self.status_service.notify(
                crate::status::StatusLevel::Error,
                crate::status::remove_not_allowed(self.lang(), &game.name),
            );
            return;
        };
        if !removable_local_root(&root, &protected_roots) {
            self.status_service.notify(
                crate::status::StatusLevel::Error,
                crate::status::remove_not_allowed(self.lang(), &game.name),
            );
            return;
        }
        let prefix = if delete_prefix {
            let prefix = launch::prefix_for(&game, &settings, &dirs);
            if !safe_prefix_target(&prefix) {
                self.status_service.notify(
                    crate::status::StatusLevel::Error,
                    crate::status::remove_not_allowed(self.lang(), &game.name),
                );
                return;
            }
            Some(prefix)
        } else {
            None
        };
        let task = self.status_service.begin(
            crate::status::StatusKind::Remove,
            crate::status::removing_game(self.lang(), &game.name),
            None,
        );
        if let Some(previous) = self
            .remove_tasks
            .borrow_mut()
            .insert(game_id.to_string(), task)
        {
            drop(previous);
        }
        let tx = self.tx.clone();
        let id = game.id.clone();
        let name = game.name.clone();
        std::thread::spawn(move || {
            let folder_error = remove_path(&root).err();
            let prefix_error = if folder_error.is_none() {
                prefix.and_then(|path| {
                    if path.is_dir() || path.is_symlink() {
                        remove_path(&path).err()
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            let _ = tx.send(Job::GameRemoved {
                game_id: id,
                name,
                folder_error,
                prefix_error,
            });
        });
    }

    pub fn launch_game(&self, game_id: &str) {
        let state = self.state.borrow();
        let Some(game) = state.library.game(game_id).cloned() else {
            return;
        };
        let busy = state.running.get(game_id).is_some_and(|tracked| {
            matches!(
                tracked.status,
                GameStatus::Launching | GameStatus::Running | GameStatus::Stopping
            )
        });
        if busy {
            return;
        }
        let settings = state.settings.clone();
        let dirs = state.dirs.clone();
        drop(state);

        tracing::info!("launch requested: {} ({})", game.name, game.id);
        let launch_label = crate::status::launching(self.lang(), &game.name);
        if let Some(previous) = self.launch_tasks.borrow_mut().insert(
            game.id.clone(),
            self.status_service
                .begin(crate::status::StatusKind::Launch, launch_label, None),
        ) {
            // Replacing a stale handle sends its cancellation.
            drop(previous);
        }
        // A previous cancelled launch may never have reported its terminal
        // event (for example when the game ignored SIGTERM); do not let that
        // stale flag suppress a real failure now.
        self.cancelled_sessions.borrow_mut().remove(game_id);
        {
            let mut state = self.state.borrow_mut();
            state.running.insert(
                game_id.to_string(),
                TrackedGame {
                    status: GameStatus::Launching,
                },
            );
        }
        self.set_tile_status(game_id, GameStatus::Launching);
        let tx = self.tx.clone();
        let id = game.id.clone();
        let name = game.name.clone();
        std::thread::spawn(move || {
            if game.online_fix
                && let Err(error) = launch::ensure_steam(&settings)
            {
                tracing::warn!("could not ensure Steam is running: {error}");
            }
            if settings.install_winetricks
                && game.source == Source::Local
                && game.launch_mode == LaunchMode::Umu
                && game.is_windows()
            {
                let lang = i18n::resolve(settings.language.as_deref());
                let plan = match winetricks::sync_plan(&game, &settings, &dirs, false) {
                    Ok(plan) => Some(plan),
                    Err(error) => {
                        tracing::warn!("could not prepare the Windows prefix for {name}: {error}");
                        let _ = tx.send(Job::LaunchStatus {
                            game_id: id.clone(),
                            message: crate::status::components_error(lang, &name, &error),
                        });
                        None
                    }
                };
                if let Some(plan) = plan
                    && (!plan.stale.is_empty() || !plan.pending.is_empty())
                {
                    let mut components_failed = false;
                    let needs_install = !plan.desired.is_empty();
                    if needs_install && winetricks::find().is_none() {
                        let _ = tx.send(Job::LaunchStatus {
                            game_id: id.clone(),
                            message: crate::status::components_missing(lang, &name),
                        });
                        components_failed = true;
                    } else {
                        let message = if plan.stale.is_empty() {
                            crate::status::components_installing_list(
                                lang,
                                &name,
                                &plan.pending.join(" "),
                            )
                        } else {
                            crate::status::components_rebuilding(lang, &name, &plan.stale.join(" "))
                        };
                        let _ = tx.send(Job::LaunchStatus {
                            game_id: id.clone(),
                            message,
                        });
                        let report = winetricks::sync(&game, &settings, &dirs, false);
                        if let Some(error) = &report.error {
                            tracing::warn!("winetricks for {name}: {error}");
                            let _ = tx.send(Job::LaunchStatus {
                                game_id: id.clone(),
                                message: crate::status::components_error(lang, &name, error),
                            });
                            components_failed = true;
                        } else if report.reset {
                            let _ = tx.send(Job::LaunchStatus {
                                game_id: id.clone(),
                                message: crate::status::components_reset_ready(lang, &name),
                            });
                        } else if report.ran {
                            let _ = tx.send(Job::LaunchStatus {
                                game_id: id.clone(),
                                message: crate::status::components_ready(lang, &name),
                            });
                        }
                    }
                    if !components_failed {
                        let _ = tx.send(Job::LaunchStatus {
                            game_id: id.clone(),
                            message: format!("{} {name}…", i18n::tr(lang, "bp_launching_game")),
                        });
                    }
                }
            }
            let root = game
                .meta_path(meta::STEAM_INSTALL_DIR)
                .or_else(|| game.location())
                .map(|path| ProcessRoot::new(&path));
            // The plan can override a stored store mode when an online-fix is
            // detected, so session tracking must use the plan's real mode.
            let built = LaunchPlan::build(&game, &settings, &dirs);
            let mode = built
                .as_ref()
                .map(|plan| plan.mode)
                .unwrap_or(game.launch_mode);
            let marker = match mode {
                LaunchMode::Steam => game
                    .app_id
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .map(|id| format!("AppId={id}")),
                _ => game
                    .executable
                    .as_ref()
                    .map(|path| path.display().to_string()),
            };
            let store_launch = matches!(mode, LaunchMode::Steam | LaunchMode::Epic);
            let direct = mode == LaunchMode::Native;
            let result = built.and_then(|plan| plan.spawn(&dirs));
            let (error, pid) = match result {
                Ok((pid, child)) => {
                    tracing::info!("started {name} (pid {pid})");
                    game_session::start(
                        game_session::Session {
                            game_id: id.clone(),
                            root,
                            marker,
                            store_launch,
                            direct,
                        },
                        child,
                        tx.clone(),
                    );
                    (None, Some(pid))
                }
                Err(error) => {
                    let message = error.to_string();
                    tracing::error!("could not start {name}: {message}");
                    (Some(message), None)
                }
            };
            let _ = tx.send(Job::Launched {
                game_id: id,
                error,
                pid,
            });
        });
    }

    fn poll_jobs(self: &Rc<Self>) {
        {
            let mut rx = self.rx.borrow_mut();
            let Some(receiver) = rx.as_mut() else {
                return;
            };
            // Animation frames and cover jobs must not be starved: handle a
            // bounded batch per wakeup so the main loop reaches a frame, then
            // continue from a short timeout if more jobs are already queued.
            let mut budget = 32;
            while budget > 0 {
                match receiver.try_recv() {
                    Ok(job) => {
                        self.handle_job(job);
                        budget -= 1;
                    }
                    Err(_) => return,
                }
            }
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(1), move || {
            if let Some(ui) = weak.upgrade() {
                ui.poll_jobs();
            }
        });
    }

    fn handle_job(self: &Rc<Self>, job: Job) {
        match job {
            Job::LibraryFoldersChanged => {
                tracing::info!("local folders changed, rescanning");
                self.start_scan();
            }
            Job::ScanProgress { done, total } => {
                if let Some(task) = self.scan_task.borrow().as_ref() {
                    task.progress(done, Some(total));
                }
            }
            Job::Scanned(report) => {
                let mut state = self.state.borrow_mut();
                let before: HashSet<String> = state
                    .library
                    .games()
                    .iter()
                    .map(|game| game.id.clone())
                    .collect();
                let stats = state.library.upsert_imported(report.games);
                state.library.normalize_launch_modes();
                let roots = state.settings.local_library_dirs.clone();
                let removed = if state.settings.scan_local {
                    let pruned = state.library.prune_missing_local(&roots);
                    // Games under a folder removed from Preferences stay in
                    // the library but hidden; re-adding the folder (a scan
                    // unhides them) brings them back with their edits.
                    let (hidden, _shown) = state.library.sync_local_visibility(&roots);
                    pruned + hidden
                } else {
                    0
                };
                let scan_steam = state.settings.scan_steam;
                let scan_epic = state.settings.scan_epic;
                let uninstalled = state.library.prune_uninstalled(scan_steam, scan_epic);
                // Drop Steam tools/runtimes that were imported before the filter
                // existed; they must not linger in the library.
                let tool_ids: Vec<String> = state
                    .library
                    .games()
                    .iter()
                    .filter(|game| game.source == Source::Steam)
                    .filter(|game| {
                        let appid = game.app_id.as_deref().unwrap_or("");
                        let dir = game.meta_str(meta::STEAM_INSTALL_DIR).unwrap_or("");
                        rogue_launcher_core::import::steam::is_tool_or_runtime(
                            appid, &game.name, dir,
                        )
                    })
                    .map(|game| game.id.clone())
                    .collect();
                for id in tool_ids {
                    state.library.remove(&id);
                }
                let added = games_added_by(&before, state.library.games().iter());
                if let Err(error) = state.library.save() {
                    tracing::error!("could not save library: {error}");
                }
                let lang = i18n::resolve(state.settings.language.as_deref());
                let message = crate::status::scan_done(
                    lang,
                    stats.added,
                    stats.updated,
                    stats.removed + removed + uninstalled,
                );
                drop(state);
                if let Some(task) = self.scan_task.borrow_mut().take() {
                    task.finish(message);
                } else {
                    self.status_service
                        .notify(crate::status::StatusLevel::Info, message);
                }
                for warning in report.warnings.iter().take(2) {
                    self.status_service
                        .notify(crate::status::StatusLevel::Error, warning);
                }
                self.rebuild();
                self.sync_desktop_entries();
                let pending: Vec<String> = self
                    .state
                    .borrow()
                    .library
                    .games()
                    .iter()
                    .filter(|game| {
                        !game.hidden
                            && rogue_launcher_core::import::local::needs_executable_choice(game)
                    })
                    .map(|game| game.id.clone())
                    .collect();
                self.queue_executable_prompts(pending);
                // New games must not wait for a manual "Update covers": fetch
                // their art and Big Picture assets on the existing workers,
                // then watch their folders in case files arrive in stages.
                self.setup_monitors();
                self.auto_fetch_new_games(added);
            }
            Job::Status(event) => {
                self.status_model.borrow_mut().apply(event, Instant::now());
                self.refresh_status();
            }
            Job::GameRemoved {
                game_id,
                name,
                folder_error,
                prefix_error,
            } => {
                let task = self.remove_tasks.borrow_mut().remove(&game_id);
                if let Some(error) = folder_error {
                    tracing::warn!("could not remove {name}: {error}");
                    let message = crate::status::remove_failed(self.lang(), &name, &error);
                    if let Some(task) = task {
                        task.fail(message);
                    } else {
                        self.status_service
                            .notify(crate::status::StatusLevel::Error, message);
                    }
                    return;
                }
                {
                    let mut state = self.state.borrow_mut();
                    state.library.remove_permanent(&game_id);
                    if let Err(error) = state.library.save() {
                        tracing::error!(
                            "could not save the library after removing {name}: {error}"
                        );
                    }
                }
                self.cover_index.borrow_mut().remove(&game_id);
                let dirs = self.state.borrow().dirs.clone();
                covers::remove_all(&dirs, &game_id);
                self.editor_cover_rows.borrow_mut().remove(&game_id);
                self.rebuild();
                self.sync_desktop_entries();
                if let Some(error) = prefix_error {
                    tracing::warn!("could not remove the prefix of {name}: {error}");
                    let message = crate::status::prefix_reset_failed(self.lang(), &name, &error);
                    if let Some(task) = task {
                        task.fail(message);
                    } else {
                        self.status_service
                            .notify(crate::status::StatusLevel::Error, message);
                    }
                } else {
                    let message =
                        i18n::fill(self.lang(), "status_game_removed", &[("name", &name)]);
                    if let Some(task) = task {
                        task.finish(message);
                    } else {
                        self.status_service
                            .notify(crate::status::StatusLevel::Info, message);
                    }
                }
            }
            Job::LaunchStatus { game_id, message } => {
                if let Some(bp) = self.big_picture()
                    && bp.is_active()
                {
                    bp.launch_status(&game_id, &message);
                } else if let Some(task) = self.launch_tasks.borrow().get(&game_id) {
                    // Keep the launch task visible, but replace its generic
                    // "Launching…" text with what winetricks is doing.
                    task.label(message);
                } else {
                    self.status_service
                        .notify(crate::status::StatusLevel::Info, message);
                }
            }
            Job::CoverFrame(frame) => {
                let preview =
                    self.preview_animations
                        .borrow()
                        .get(&frame.game_id)
                        .map(|animation| {
                            (
                                animation.picture.clone(),
                                animation.generation.load(Ordering::SeqCst),
                            )
                        });
                if let Some((picture, generation)) = preview {
                    if generation == frame.generation
                        && let Some(texture) = animated::texture_for(frame)
                    {
                        picture.set_paintable(Some(&texture));
                    }
                    return;
                }
                let tiles = self.tiles.borrow();
                if let Some(tile) = tiles.get(&frame.game_id)
                    && tile.generation.load(Ordering::SeqCst) == frame.generation
                    && let Some(texture) = animated::texture_for(frame)
                {
                    tile.picture.set_paintable(Some(&texture));
                }
            }
            Job::CoverThumb {
                target,
                generation,
                path,
            } => self.apply_thumbnail(target, generation, path),
            Job::AnimationReady { token } => {
                let preview_key = self.preview_tokens.borrow_mut().remove(&token);
                if let Some(key) = preview_key {
                    tracing::debug!("preview animation ready for {key}");
                    self.preview_starting
                        .set(self.preview_starting.get().saturating_sub(1));
                    self.pump_preview_animations();
                    return;
                }
                let key = {
                    let mut scheduler = self.animations.borrow_mut();
                    let key = scheduler.starting.remove(&token);
                    if let Some(key) = &key {
                        scheduler.playing.insert(token, key.clone());
                    }
                    key
                };
                if let Some(key) = key {
                    tracing::debug!("animation playing for {key}");
                    // A preparation slot is free: start the next visible cover.
                    self.pump_animations();
                }
            }
            Job::AnimationEnded { token } => {
                let preview_key = self.preview_tokens.borrow_mut().remove(&token);
                if let Some(key) = preview_key {
                    tracing::debug!("preview animation stopped for {key}");
                    self.preview_starting
                        .set(self.preview_starting.get().saturating_sub(1));
                    self.pump_preview_animations();
                    return;
                }
                let key = {
                    let mut scheduler = self.animations.borrow_mut();
                    scheduler
                        .starting
                        .remove(&token)
                        .or_else(|| scheduler.playing.remove(&token))
                };
                if let Some(key) = key {
                    let still_running = {
                        let scheduler = self.animations.borrow();
                        scheduler.starting.values().any(|running| running == &key)
                            || scheduler.playing.values().any(|running| running == &key)
                    };
                    if !still_running {
                        self.set_target_animating(&key, false);
                        self.restore_static(&key);
                    }
                    self.pump_animations();
                }
            }
            Job::Cover {
                game_id,
                kind,
                path,
                error,
            } => {
                let lang = self.lang();
                let removed = path.is_none() && error.is_none();
                let mut state = self.state.borrow_mut();
                let mut updated = false;
                let mut row_subtitle = error.as_ref().map(|error| match lang {
                    Lang::It => format!("Errore copertina: {error}"),
                    Lang::En => format!("Cover error: {error}"),
                });
                if let Some(path) = path {
                    self.cover_index.borrow_mut().insert(&path);
                    if let Some(game) = state.library.game_mut(&game_id) {
                        let next = cover_library_path(
                            game.cover.as_deref(),
                            kind.unwrap_or(GridType::Static),
                            &path,
                        );
                        if game.cover.as_deref() != Some(next.as_path()) {
                            game.cover = Some(next);
                            updated = true;
                        }
                        row_subtitle = Some(
                            game.cover
                                .as_ref()
                                .map(|path| path.display().to_string())
                                .unwrap_or_else(|| i18n::tr(lang, "none").to_string()),
                        );
                    }
                } else if removed {
                    {
                        let mut index = self.cover_index.borrow_mut();
                        if let Some(kind) = kind {
                            index.remove_kind(&game_id, kind);
                        } else {
                            index.remove(&game_id);
                        }
                    }
                    if let Some(game) = state.library.game_mut(&game_id) {
                        if let Some(kind) = kind {
                            // Point the library at the remaining kind instead
                            // of forgetting a cover that still exists.
                            let removed_current =
                                game.cover.as_ref().is_none_or(|path| !path.is_file())
                                    || game.cover.as_deref().and_then(cover_path_kind)
                                        == Some(kind);
                            if removed_current {
                                let remaining_animated = kind == GridType::Static;
                                let remaining =
                                    self.cover_index.borrow().resolve(game, remaining_animated);
                                if game.cover != remaining {
                                    game.cover = remaining;
                                    updated = true;
                                }
                            }
                        } else if game.cover.take().is_some() {
                            updated = true;
                        }
                        row_subtitle = Some(
                            game.cover
                                .as_ref()
                                .map(|path| path.display().to_string())
                                .unwrap_or_else(|| i18n::tr(lang, "none").to_string()),
                        );
                    }
                    if let Some(kind) = kind {
                        tracing::info!(
                            "{} cover removed for {game_id}: no source found it",
                            kind.api_value()
                        );
                    } else {
                        tracing::info!("cover removed for {game_id}: no source found it");
                    }
                }
                if updated {
                    let _ = state.library.save();
                }
                drop(state);
                if let Some(row) = self
                    .editor_cover_rows
                    .borrow()
                    .get(&game_id)
                    .and_then(glib::WeakRef::upgrade)
                    && let Some(subtitle) = row_subtitle
                {
                    row.set_subtitle(&subtitle);
                }
                if let Some(error) = error {
                    tracing::warn!("cover download for {game_id} failed: {error}");
                    let message = i18n::fill(
                        self.lang(),
                        "status_cover_error",
                        &[("error", &error.to_string())],
                    );
                    self.status_service
                        .notify(crate::status::StatusLevel::Error, message);
                }
                if updated {
                    // The file name only depends on game id + cover kind, so a
                    // new manual pick often writes the same path. Clear the
                    // tile state to force GTK/the animation worker to reload
                    // the new bytes immediately instead of after a restart.
                    self.reload_cover_tile(&game_id);
                } else {
                    self.update_tile(&game_id);
                }
            }
            Job::Backdrop {
                game_id,
                generation,
                path,
            } => {
                if let Some(bp) = self.big_picture() {
                    bp.apply_backdrop(&game_id, generation, path);
                }
            }
            Job::HomeBlur {
                game_id,
                generation,
                path,
            } => {
                if let Some(bp) = self.big_picture() {
                    bp.apply_home_blur(&game_id, generation, path);
                }
            }
            Job::CoverColors {
                game_id,
                generation,
                palette,
            } => {
                if let Some(bp) = self.big_picture() {
                    bp.apply_cover_colors(&game_id, generation, palette);
                }
            }
            Job::Artwork {
                game_id,
                paths,
                error,
            } => {
                if let Some(bp) = self.big_picture() {
                    bp.apply_artwork(&game_id, paths, error);
                }
            }
            Job::CoverProgress(progress) => {
                if let Some(task) = self.cover_task.borrow().as_ref() {
                    task.progress(progress.done, Some(progress.total));
                }
            }
            Job::CoverSummary(summary) => {
                let quiet = self.cover_quiet.replace(false);
                let reset_refresh = self.cover_reset_refresh.replace(false);
                self.cover_running.set(false);
                if reset_refresh && cover_reset_can_finish(&summary) {
                    // Everything remaining was either fetched or definitively
                    // absent; errors keep the pending flag for the next start.
                    self.finish_cover_reset();
                }
                if let Some(task) = self.cover_task.borrow_mut().take() {
                    let lang = self.lang();
                    if summary.cancelled {
                        task.finish(i18n::tr(lang, "status_covers_cancelled"));
                    } else {
                        let missing = summary.not_found + summary.errors;
                        if missing > 0 {
                            task.fail(crate::status::covers_missing(lang, missing));
                        } else if summary.found > 0 {
                            task.finish(crate::status::covers_done(lang, summary.found));
                        } else {
                            task.finish(i18n::tr(lang, "status_covers_none"));
                        }
                    }
                }
                if !quiet {
                    self.show_cover_summary(&summary);
                }
                let pending = std::mem::take(&mut *self.pending_auto_covers.borrow_mut());
                if !pending.is_empty() {
                    self.auto_fetch_new_games(pending);
                }
            }
            Job::Launched {
                game_id,
                error,
                pid,
            } => {
                if let Some(error) = error {
                    tracing::warn!("launch failed for {game_id}: {error}");
                    let name = self.game_name(&game_id);
                    let message = crate::status::launch_failed(self.lang(), &name);
                    if let Some(task) = self.launch_tasks.borrow_mut().remove(&game_id) {
                        task.fail(message);
                    } else {
                        self.status_service
                            .notify(crate::status::StatusLevel::Error, message);
                    }
                    if let Some(tracked) = self.state.borrow_mut().running.get_mut(&game_id) {
                        tracked.status = GameStatus::Error;
                    }
                    self.set_tile_status(&game_id, GameStatus::Error);
                    // No session monitor was started for a failed spawn, so
                    // nothing else would ever clear this entry. The tile keeps
                    // its error state; only the "running" flag must go.
                    self.state.borrow_mut().running.remove(&game_id);
                    if let Some(bp) = self.big_picture() {
                        bp.launch_failed(&game_id);
                    }
                    return;
                }
                let mut state = self.state.borrow_mut();
                let name = state
                    .library
                    .game(&game_id)
                    .map(|game| game.name.clone())
                    .unwrap_or_default();
                state.library.mark_played(&game_id);
                let _ = state.library.save();
                drop(state);
                if let Some(bp) = self.big_picture() {
                    // Session tracking is independent of visibility: the pid
                    // is needed to cancel after re-entering Big Picture.
                    bp.launch_spawned(&game_id, pid);
                }
                // An early cancel may have killed the process while the
                // preparation thread was still running.
                if self.cancelled_sessions.borrow().contains(&game_id)
                    && let Some(task) = self.launch_tasks.borrow_mut().remove(&game_id)
                {
                    task.finish(crate::status::launch_cancelled(self.lang(), &name));
                }
                self.rebuild();
                // Desktop only: Big Picture has its own hide/restore flow and
                // must never quit the launcher.
                if self.state.borrow().settings.close_on_launch && !self.defer_desktop.get() {
                    let window = self.window.clone();
                    glib::timeout_add_local_once(Duration::from_millis(350), move || {
                        window.close();
                    });
                }
            }
            Job::GameSession(event) => self.handle_session_event(event),
        }
    }

    fn handle_session_event(self: &Rc<Self>, event: game_session::SessionEvent) {
        match event {
            game_session::SessionEvent::Running { game_id } => {
                if let Some(tracked) = self.state.borrow_mut().running.get_mut(&game_id) {
                    tracked.status = GameStatus::Running;
                }
                self.set_tile_status(&game_id, GameStatus::Running);
                let name = self.game_name(&game_id);
                let message = crate::status::running(self.lang(), &name);
                if let Some(task) = self.launch_tasks.borrow_mut().remove(&game_id) {
                    task.finish(message);
                } else {
                    self.status_service
                        .notify(crate::status::StatusLevel::Info, message);
                }
                if let Some(bp) = self.big_picture() {
                    bp.session_running(&game_id);
                }
            }
            game_session::SessionEvent::Stopping { game_id } => {
                if let Some(tracked) = self.state.borrow_mut().running.get_mut(&game_id) {
                    tracked.status = GameStatus::Stopping;
                }
                self.set_tile_status(&game_id, GameStatus::Stopping);
            }
            game_session::SessionEvent::Exited { game_id, code } => {
                tracing::info!("game session ended: {game_id} (code {code:?})");
                let cancelled = self.cancelled_sessions.borrow_mut().remove(&game_id);
                self.state.borrow_mut().running.remove(&game_id);
                self.set_tile_status(&game_id, GameStatus::Idle);
                let name = self.game_name(&game_id);
                let message = if cancelled {
                    crate::status::launch_cancelled(self.lang(), &name)
                } else {
                    crate::status::exited(self.lang(), &name)
                };
                if let Some(task) = self.launch_tasks.borrow_mut().remove(&game_id) {
                    task.finish(message);
                } else {
                    self.status_service
                        .notify(crate::status::StatusLevel::Info, message);
                }
                if let Some(bp) = self.big_picture() {
                    bp.session_exited(&game_id);
                }
            }
            game_session::SessionEvent::Failed { game_id, reason } => {
                let cancelled = self.cancelled_sessions.borrow_mut().remove(&game_id);
                if cancelled {
                    self.state.borrow_mut().running.remove(&game_id);
                    self.set_tile_status(&game_id, GameStatus::Idle);
                    let name = self.game_name(&game_id);
                    let message = crate::status::launch_cancelled(self.lang(), &name);
                    if let Some(task) = self.launch_tasks.borrow_mut().remove(&game_id) {
                        task.finish(message);
                    } else {
                        self.status_service
                            .notify(crate::status::StatusLevel::Info, message);
                    }
                } else {
                    if let Some(tracked) = self.state.borrow_mut().running.get_mut(&game_id) {
                        tracked.status = GameStatus::Error;
                    }
                    self.set_tile_status(&game_id, GameStatus::Error);
                    let key = match reason {
                        game_session::SessionFailure::EarlyExit => "bp_launch_early_exit",
                        game_session::SessionFailure::Timeout => "bp_launch_timeout",
                    };
                    let message = i18n::tr(self.lang(), key).to_string();
                    if let Some(task) = self.launch_tasks.borrow_mut().remove(&game_id) {
                        task.fail(message);
                    } else {
                        self.status_service
                            .notify(crate::status::StatusLevel::Error, message);
                    }
                }
                if let Some(bp) = self.big_picture() {
                    bp.session_failed(&game_id);
                }
            }
        }
    }

    /// Marks a launch as intentionally cancelled so the session monitor's
    /// failure event does not show an error status.
    pub(crate) fn cancel_game_session(&self, game_id: &str) {
        self.cancelled_sessions
            .borrow_mut()
            .insert(game_id.to_string());
    }

    /// Applies a generated thumbnail to the view that requested it, unless the
    /// tile changed or an animation already took over.
    fn apply_thumbnail(
        self: &Rc<Self>,
        target: CoverTarget,
        generation: u64,
        path: Option<PathBuf>,
    ) {
        match target {
            CoverTarget::Grid(id) => {
                let tiles = self.tiles.borrow();
                let Some(tile) = tiles.get(&id) else {
                    return;
                };
                if tile.generation.load(Ordering::SeqCst) != generation || tile.animating.get() {
                    return;
                }
                let source = tile.cover_path.borrow().clone();
                let Some(path) = path.or(source) else {
                    return;
                };
                tracing::debug!("thumbnail ready for grid tile {id}");
                tile.picture.set_paintable(None::<&gtk::gdk::Texture>);
                tile.picture.set_file(Some(&gio::File::for_path(&path)));
            }
            CoverTarget::BigPicture(id) => {
                if let Some(bp) = self.big_picture() {
                    bigpicture::apply_thumbnail(&bp, &id, generation, path);
                }
            }
        }
    }

    /// Re-downloads covers for every game that is not protected by a manual
    /// selection. Existing files stay visible until the new cover replaces
    /// them; a game that no enabled source can cover any more is left empty,
    /// which is what makes disabling a provider actually remove its art.
    pub fn refresh_covers(self: &Rc<Self>) {
        let games = self.state.borrow().library.games().to_vec();
        let manual = self.with_cover_sources(|sources| {
            games
                .iter()
                .filter(|game| sources.is_manual(&game.id))
                .count()
        });
        if games.is_empty() {
            self.status_service.notify(
                crate::status::StatusLevel::Info,
                i18n::tr(self.lang(), "cover_update_nothing"),
            );
            return;
        }
        if manual > 0 {
            let lang = self.lang();
            let template = i18n::trn(
                lang,
                "status_manual_covers_one",
                "status_manual_covers_many",
                manual,
            );
            let message = i18n::fill(lang, template, &[("n", &manual.to_string())]);
            self.status_service
                .notify(crate::status::StatusLevel::Info, message);
        }
        self.start_cover_download(games, true, false, true);
    }

    /// Fetches only the games without a usable cover, keeping every existing
    /// one. This is the safe action; the full refresh can clear covers.
    pub fn refresh_missing_covers(self: &Rc<Self>) {
        let games: Vec<Game> = self
            .state
            .borrow()
            .library
            .games()
            .iter()
            .filter(|game| !game.has_valid_cover())
            .cloned()
            .collect();
        if games.is_empty() {
            self.status_service.notify(
                crate::status::StatusLevel::Info,
                i18n::tr(self.lang(), "cover_update_nothing"),
            );
            return;
        }
        self.start_cover_download(games, true, false, false);
    }

    fn show_cover_summary(self: &Rc<Self>, summary: &CoverSummary) {
        let lang = self.lang();
        let elapsed = format_duration(summary.duration, lang);
        let mut body = String::new();
        if summary.cancelled {
            body.push_str(match lang {
                Lang::It => "Operazione interrotta.\n\n",
                Lang::En => "Operation cancelled.\n\n",
            });
        }
        body.push_str(&match lang {
            Lang::It => format!(
                "Videogiochi elaborati: {}/{}\n\nCopertine trovate: {}\nCopertine non trovate: {}\nErrori: {}\n",
                summary.processed, summary.total, summary.found, summary.not_found, summary.errors
            ),
            Lang::En => format!(
                "Games processed: {}/{}\n\nCovers found: {}\nCovers not found: {}\nErrors: {}\n",
                summary.processed, summary.total, summary.found, summary.not_found, summary.errors
            ),
        });
        if !summary.sources.is_empty() {
            body.push_str(match lang {
                Lang::It => "\nFonti utilizzate:\n",
                Lang::En => "\nSources used:\n",
            });
            for (source, count) in &summary.sources {
                body.push_str(&format!("{source}: {count}\n"));
            }
        }
        body.push_str(&match lang {
            Lang::It => format!("\nDurata: {elapsed}"),
            Lang::En => format!("\nDuration: {elapsed}"),
        });
        if !summary.missing.is_empty() {
            body.push_str(match lang {
                Lang::It => "\n\nSenza copertina:\n",
                Lang::En => "\n\nWithout a cover:\n",
            });
            for (_, title) in summary.missing.iter().take(25) {
                body.push_str(&format!("• {title}\n"));
            }
            if summary.missing.len() > 25 {
                body.push_str(&match lang {
                    Lang::It => format!("… e altri {}\n", summary.missing.len() - 25),
                    Lang::En => format!("… and {} more\n", summary.missing.len() - 25),
                });
            }
        }
        let title = if summary.cancelled {
            match lang {
                Lang::It => "Aggiornamento copertine interrotto",
                Lang::En => "Cover update cancelled",
            }
        } else {
            match lang {
                Lang::It => "Aggiornamento copertine completato",
                Lang::En => "Cover update completed",
            }
        };
        let dialog = adw::AlertDialog::new(Some(title), Some(&body));
        cursors::apply_on_map(&dialog);
        dialog.add_response("close", i18n::tr(lang, "close"));
        if !summary.missing.is_empty() {
            dialog.add_response("retry", i18n::tr(lang, "retry_missing"));
            dialog.set_response_appearance("retry", adw::ResponseAppearance::Suggested);
        }
        let ui = self.clone();
        let missing_ids: Vec<String> = summary.missing.iter().map(|(id, _)| id.clone()).collect();
        dialog.connect_response(None, move |dialog, response| {
            dialog.close();
            ui.resume_animations();
            if response != "retry" {
                return;
            }
            let games: Vec<Game> = {
                let state = ui.state.borrow();
                missing_ids
                    .iter()
                    .filter_map(|id| state.library.game(id).cloned())
                    .collect()
            };
            ui.start_cover_download(games, true, false, false);
        });
        self.pause_animations();
        dialog.present(Some(&self.window));
    }

    fn add_library_folder(self: &Rc<Self>) {
        let ui = self.clone();
        let dialog = gtk::FileDialog::builder()
            .title("Select a folder containing games")
            .modal(true)
            .build();
        let parent = ui.window.clone();
        dialog.select_folder(
            Some(&parent),
            gio::Cancellable::NONE,
            move |result| match result {
                Ok(file) => {
                    if let Some(path) = file.path() {
                        let mut state = ui.state.borrow_mut();
                        // Adding a folder is an explicit request to import it,
                        // even if local sources were switched off before.
                        state.settings.scan_local = true;
                        state.settings.add_local_dir(&path);
                        if let Err(error) =
                            settings::save_settings(&state.dirs.settings_file(), &state.settings)
                        {
                            tracing::error!("could not save settings: {error}");
                        }
                        drop(state);
                        ui.refresh_categories();
                        ui.setup_monitors();
                        ui.start_scan();
                    }
                }
                Err(error) => {
                    if !error.message().to_lowercase().contains("cancel") {
                        let message = i18n::fill(
                            ui.lang(),
                            "status_folder_error",
                            &[("error", error.message())],
                        );
                        ui.status_service
                            .notify(crate::status::StatusLevel::Error, message);
                    }
                }
            },
        );
    }
}

/// Applies the cover-size class used by the title font and gradient. Changing
/// the preset updates the existing tiles without rebuilding or re-decoding
/// their covers.
fn apply_cover_size_class(grid: &card_grid::CardGrid, size: CoverSize) {
    for class in [
        "grid-size-tiny",
        "grid-size-small",
        "grid-size-medium",
        "grid-size-large",
        "grid-size-huge",
        "grid-size-colossal",
    ] {
        grid.remove_css_class(class);
    }
    grid.add_css_class(match size {
        CoverSize::Tiny => "grid-size-tiny",
        CoverSize::Small => "grid-size-small",
        CoverSize::Medium => "grid-size-medium",
        CoverSize::Large => "grid-size-large",
        CoverSize::Huge => "grid-size-huge",
        CoverSize::Colossal => "grid-size-colossal",
    });
}

fn removable_local_root(root: &Path, protected_roots: &[PathBuf]) -> bool {
    let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    if canonical == Path::new("/") || canonical.components().count() < 3 {
        return false;
    }
    if let Some(home) = dirs::home_dir() {
        let home = home.canonicalize().unwrap_or(home);
        if canonical == home || home.starts_with(&canonical) {
            return false;
        }
    }
    // A configured library root, or the folder shared by the other games, is
    // never a single game to delete.
    if protected_roots.iter().any(|protected| {
        let protected = protected
            .canonicalize()
            .unwrap_or_else(|_| protected.to_path_buf());
        canonical == protected
    }) {
        return false;
    }
    // System locations are never game folders.
    for blocked in [
        "/usr", "/etc", "/var", "/opt", "/boot", "/run", "/srv", "/proc", "/sys", "/dev",
    ] {
        if canonical.starts_with(blocked) {
            return false;
        }
    }
    for blocked in ["/home", "/mnt", "/media", "/tmp"] {
        if canonical == Path::new(blocked) {
            return false;
        }
    }
    // A mount point is a drive or a bind mount, not a game folder. Deleting
    // it would remove the mount target instead of the game.
    !(canonical.is_dir() && is_mount_point(&canonical))
}

fn is_mount_point(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    let Some(parent) = path.parent() else {
        return true;
    };
    let Ok(parent_metadata) = fs::metadata(parent) else {
        return false;
    };
    metadata.dev() != parent_metadata.dev()
}

fn safe_prefix_target(prefix: &Path) -> bool {
    let canonical = prefix
        .canonicalize()
        .unwrap_or_else(|_| prefix.to_path_buf());
    if canonical == Path::new("/") || canonical.components().count() < 3 {
        return false;
    }
    if let Some(home) = dirs::home_dir()
        && canonical == home
    {
        return false;
    }
    true
}

fn remove_path(path: &Path) -> Result<(), String> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        // The folder is already gone: that is the desired end state, so the
        // library entry can still be cleaned up.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    let file_type = metadata.file_type();
    if file_type.is_dir() && !file_type.is_symlink() {
        fs::remove_dir_all(path).map_err(|error| error.to_string())
    } else {
        fs::remove_file(path).map_err(|error| error.to_string())
    }
}

struct CoverTally {
    done: usize,
    total: usize,
    found: usize,
    not_found: usize,
    errors: usize,
}

/// Picks the library's `cover` path after an automatic download. The static
/// cover stays canonical whenever both kinds exist, regardless of which
/// download finished first.
fn cover_library_path(current: Option<&Path>, incoming_kind: GridType, incoming: &Path) -> PathBuf {
    if incoming_kind == GridType::Animated
        && let Some(current) = current
        && current.is_file()
        && cover_path_kind(current) == Some(GridType::Static)
    {
        return current.to_path_buf();
    }
    incoming.to_path_buf()
}

fn cover_path_kind(path: &Path) -> Option<GridType> {
    let name = path.file_name()?.to_str()?;
    if name.contains("-static.") {
        Some(GridType::Static)
    } else if name.contains("-animated.") {
        Some(GridType::Animated)
    } else {
        None
    }
}

fn emit_cover_progress(tx: &jobs::Sender, tally: &CoverTally) {
    let _ = tx.send(Job::CoverProgress(CoverProgress {
        done: tally.done,
        total: tally.total,
    }));
}

/// Games present after a scan that were not in the library before it.
/// Used to fetch covers and Big Picture assets only for genuinely new games.
fn games_added_by<'a>(
    before: &HashSet<String>,
    games: impl Iterator<Item = &'a Game>,
) -> Vec<Game> {
    games
        .filter(|game| !before.contains(&game.id))
        .cloned()
        .collect()
}

/// How one cover update run behaves. `prune` is what separates a full refresh
/// from a fill-the-gaps run.
#[derive(Debug, Clone, Copy)]
struct CoverOptions {
    prune: bool,
}

/// Maximum number of games processed simultaneously by a cover update.
const COVER_WORKERS: usize = 4;
/// Minimum spacing between game starts across all workers. Four workers
/// overlap network latency while the shared gate keeps the request rate
/// polite for the public Steam/SteamGridDB endpoints.
const COVER_START_INTERVAL: Duration = Duration::from_millis(100);

enum CoverGameOutcome {
    /// Manual cover appeared while the update was running: leave it alone.
    Skipped,
    Found {
        provider: String,
        /// A partial error (for example the animated download timed out while
        /// the static cover succeeded) that should be retried.
        error: bool,
    },
    Missing {
        not_found: bool,
        error: bool,
    },
    Cancelled,
}

struct FoundCover {
    provider: Option<rogue_launcher_core::providers::ProviderKind>,
    provider_label: String,
    url: String,
    resource_id: String,
    path: PathBuf,
    kind: rogue_launcher_core::sgdb::GridType,
}

enum CoverFetchOutcome {
    Found(FoundCover),
    Missing {
        /// A real failure (network, credentials, download), not a plain miss.
        error: bool,
        message: Option<String>,
    },
    Skipped,
    Cancelled,
}

/// Fetches the static cover from the configured provider chain. Epic catalog
/// art is the last direct fallback.
#[allow(clippy::too_many_arguments)]
fn fetch_static_cover(
    game: &Game,
    search_game: &Game,
    configs: &[rogue_launcher_core::providers::ProviderConfig],
    dirs: &AppDirs,
    providers_ready: bool,
    prune: bool,
    cancel: &AtomicBool,
    is_manual: &dyn Fn() -> bool,
) -> CoverFetchOutcome {
    use rogue_launcher_core::providers;
    use rogue_launcher_core::sgdb::GridType;

    if cancel.load(Ordering::Relaxed) {
        return CoverFetchOutcome::Cancelled;
    }
    let result = providers::fetch_with_fallback_for_grid(
        search_game,
        configs,
        // Providers are always tried in order: a missing cover in the first
        // source must never stop the next one.
        true,
        cancel,
        GridType::Static,
        |_| {},
    );
    // Stop before starting another download: cancellation must not launch
    // new work just because the previous request had already completed.
    if cancel.load(Ordering::Relaxed) {
        return CoverFetchOutcome::Cancelled;
    }
    if let Some(candidate) = result.candidate.as_ref() {
        if is_manual() {
            return CoverFetchOutcome::Skipped;
        }
        return match providers::download_candidate(candidate, game, dirs) {
            Ok(path) => CoverFetchOutcome::Found(FoundCover {
                provider: Some(candidate.provider),
                provider_label: candidate.provider.label().to_string(),
                url: candidate.url.clone(),
                resource_id: candidate.resource_id.clone(),
                path,
                kind: GridType::Static,
            }),
            Err(error) => {
                tracing::warn!(
                    "cover download failed game={:?} provider={} reason={}",
                    game.name,
                    candidate.provider,
                    error
                );
                CoverFetchOutcome::Missing {
                    error: true,
                    message: Some(error.to_string()),
                }
            }
        };
    }
    if let Some(url) = game.cover_url.as_ref() {
        if is_manual() {
            return CoverFetchOutcome::Skipped;
        }
        // Epic catalog art is a direct URL and does not belong to a provider;
        // it is the last automatic fallback.
        return match covers::download_url(url, game, dirs) {
            Ok(path) => CoverFetchOutcome::Found(FoundCover {
                provider: None,
                provider_label: "Epic Games".to_string(),
                url: url.clone(),
                resource_id: String::new(),
                path,
                kind: GridType::Static,
            }),
            Err(error) => {
                tracing::warn!(
                    "catalog cover download failed game={:?} reason={}",
                    game.name,
                    error
                );
                CoverFetchOutcome::Missing {
                    error: true,
                    message: Some(error.to_string()),
                }
            }
        };
    }
    if !providers_ready && !prune {
        // No enabled provider has credentials: this is a configuration
        // error, not a "no cover exists" result. A full refresh still clears
        // the cover, because nothing is left that could supply it.
        return CoverFetchOutcome::Missing {
            error: true,
            message: None,
        };
    }
    if result.has_errors() {
        // Do not turn a failed request into a quiet "not found".
        return CoverFetchOutcome::Missing {
            error: true,
            message: None,
        };
    }
    CoverFetchOutcome::Missing {
        error: false,
        message: None,
    }
}

/// Fetches an animated cover from SteamGridDB only. Other providers cannot
/// supply animations, and an exact lookup avoids mistaking a static fallback
/// for an animated grid.
fn fetch_animated_cover(
    game: &Game,
    search_game: &Game,
    configs: &[rogue_launcher_core::providers::ProviderConfig],
    dirs: &AppDirs,
    cancel: &AtomicBool,
    is_manual: &dyn Fn() -> bool,
) -> CoverFetchOutcome {
    use rogue_launcher_core::providers::{self, ProviderConfig, ProviderKind};
    use rogue_launcher_core::sgdb::GridType;

    if cancel.load(Ordering::Relaxed) {
        return CoverFetchOutcome::Cancelled;
    }
    let sgdb_configs: Vec<ProviderConfig> = configs
        .iter()
        .filter(|config| config.kind == ProviderKind::SteamGridDb)
        .cloned()
        .collect();
    if sgdb_configs.is_empty() {
        return CoverFetchOutcome::Missing {
            error: false,
            message: None,
        };
    }
    let result = providers::fetch_with_fallback_exact_for_grid(
        search_game,
        &sgdb_configs,
        true,
        cancel,
        GridType::Animated,
        |_| {},
    );
    if cancel.load(Ordering::Relaxed) {
        return CoverFetchOutcome::Cancelled;
    }
    if let Some(candidate) = result.candidate.as_ref() {
        if candidate.kind != GridType::Animated {
            return CoverFetchOutcome::Missing {
                error: false,
                message: None,
            };
        }
        if is_manual() {
            return CoverFetchOutcome::Skipped;
        }
        return match providers::download_candidate(candidate, game, dirs) {
            Ok(path) => CoverFetchOutcome::Found(FoundCover {
                provider: Some(candidate.provider),
                provider_label: candidate.provider.label().to_string(),
                url: candidate.url.clone(),
                resource_id: candidate.resource_id.clone(),
                path,
                kind: GridType::Animated,
            }),
            Err(error) => {
                tracing::warn!(
                    "animated cover download failed game={:?} provider={} reason={}",
                    game.name,
                    candidate.provider,
                    error
                );
                CoverFetchOutcome::Missing {
                    error: true,
                    message: Some(error.to_string()),
                }
            }
        };
    }
    if result.has_errors() {
        return CoverFetchOutcome::Missing {
            error: true,
            message: None,
        };
    }
    CoverFetchOutcome::Missing {
        error: false,
        message: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn process_cover_game(
    game: &Game,
    configs: &[rogue_launcher_core::providers::ProviderConfig],
    dirs: &AppDirs,
    prune: bool,
    providers_ready: bool,
    cancel: &AtomicBool,
    sources: &Mutex<rogue_launcher_core::cover_sources::CoverSources>,
    tx: &jobs::Sender,
) -> CoverGameOutcome {
    use rogue_launcher_core::cover_sources::{CoverOutcome, CoverSources};
    use rogue_launcher_core::providers;
    use rogue_launcher_core::sgdb::GridType;

    let manual_kind = |sources: &Mutex<CoverSources>| {
        let mut guard = sources.lock().unwrap_or_else(|poison| poison.into_inner());
        guard.reload_if_changed();
        guard.manual_kind(&game.id)
    };
    let clear_stale_manual = |sources: &Mutex<CoverSources>| {
        let mut guard = sources.lock().unwrap_or_else(|poison| poison.into_inner());
        guard.reload_if_changed();
        guard.clear_stale_manual_for(&game.id);
    };
    let record_primary_found = |sources: &Mutex<CoverSources>, found: &FoundCover| {
        let Some(provider) = found.provider else {
            return;
        };
        let mut guard = sources.lock().unwrap_or_else(|poison| poison.into_inner());
        guard.reload_if_changed();
        guard.record_found(
            &game.id,
            provider,
            &found.url,
            &found.path,
            &found.resource_id,
        );
    };
    let record_primary_missing = |sources: &Mutex<CoverSources>, outcome| {
        let mut guard = sources.lock().unwrap_or_else(|poison| poison.into_inner());
        guard.reload_if_changed();
        guard.record_missing(&game.id, outcome);
    };
    let record_animated_found = |sources: &Mutex<CoverSources>, found: &FoundCover| {
        let provider = found
            .provider
            .unwrap_or(providers::ProviderKind::SteamGridDb);
        let mut guard = sources.lock().unwrap_or_else(|poison| poison.into_inner());
        guard.reload_if_changed();
        guard.record_animated_found(
            &game.id,
            provider,
            &found.url,
            &found.path,
            &found.resource_id,
        );
    };
    let record_animated_missing = |sources: &Mutex<CoverSources>, outcome| {
        let mut guard = sources.lock().unwrap_or_else(|poison| poison.into_inner());
        guard.reload_if_changed();
        guard.record_animated_missing(&game.id, outcome);
    };
    let send_found = |found: &FoundCover| {
        let _ = tx.send(Job::Cover {
            game_id: game.id.clone(),
            kind: Some(found.kind),
            path: Some(found.path.clone()),
            error: None,
        });
    };

    // Drop a stale manual record before checking the manual state: otherwise
    // our own automatic download can recreate its old file name and make it
    // look like a manual pick appeared mid-run.
    clear_stale_manual(sources);
    let initial_manual = manual_kind(sources);
    // A manual animated (or unknown) pick protects the whole game. A manual
    // static pick only protects the static slot; the animated slot can still
    // be fetched automatically without replacing the manual cover.
    if initial_manual.is_some_and(|kind| kind != GridType::Static) {
        return CoverGameOutcome::Skipped;
    }
    let manual_static = initial_manual == Some(GridType::Static);
    if cancel.load(Ordering::Relaxed) {
        return CoverGameOutcome::Cancelled;
    }
    // A non-refresh pass that only fills the missing animated slot does not
    // need to download the valid static cover again.
    let keep_static = !manual_static && !prune && {
        let mut guard = sources.lock().unwrap_or_else(|poison| poison.into_inner());
        guard.reload_if_changed();
        matches!(guard.state(&game.id, util::now_unix()), CoverState::Valid)
    };
    let search_game = providers::cover_search_game(game);

    let mut static_error = false;
    let mut static_error_message = None;
    let mut static_definitive_missing = false;
    let static_found = if manual_static || keep_static {
        None
    } else {
        match fetch_static_cover(
            game,
            &search_game,
            configs,
            dirs,
            providers_ready,
            prune,
            cancel,
            &|| manual_kind(sources).is_some(),
        ) {
            CoverFetchOutcome::Found(found) => Some(found),
            CoverFetchOutcome::Missing { error, message } => {
                static_error = error;
                static_error_message = message;
                static_definitive_missing = !error;
                None
            }
            CoverFetchOutcome::Skipped => return CoverGameOutcome::Skipped,
            CoverFetchOutcome::Cancelled => return CoverGameOutcome::Cancelled,
        }
    };

    if manual_kind(sources) != initial_manual {
        return CoverGameOutcome::Skipped;
    }
    let animated_outcome = if cancel.load(Ordering::Relaxed) {
        CoverFetchOutcome::Cancelled
    } else {
        fetch_animated_cover(game, &search_game, configs, dirs, cancel, &|| {
            manual_kind(sources).is_some_and(|kind| kind != GridType::Static)
        })
    };
    let mut animated_error = false;
    let mut animated_error_message = None;
    let mut animated_definitive_missing = false;
    let mut animated_cancelled = false;
    let mut animated_skipped = false;
    let animated_found = match animated_outcome {
        CoverFetchOutcome::Found(found) => Some(found),
        CoverFetchOutcome::Missing { error, message } => {
            animated_error = error;
            animated_error_message = message;
            animated_definitive_missing = !error;
            None
        }
        CoverFetchOutcome::Skipped => {
            animated_skipped = true;
            if static_found.is_none() && !manual_static {
                return CoverGameOutcome::Skipped;
            }
            None
        }
        CoverFetchOutcome::Cancelled => {
            animated_cancelled = true;
            if static_found.is_none() && !manual_static {
                return CoverGameOutcome::Cancelled;
            }
            None
        }
    };

    // A manual pick appeared or changed while fetching: never publish or
    // overwrite anything. The next pass sees the new manual state.
    if manual_kind(sources) != initial_manual {
        return CoverGameOutcome::Skipped;
    }

    if manual_static {
        if animated_cancelled {
            return CoverGameOutcome::Cancelled;
        }
        if animated_skipped {
            return CoverGameOutcome::Skipped;
        }
        if let Some(found) = &animated_found {
            record_animated_found(sources, found);
            send_found(found);
            return CoverGameOutcome::Found {
                provider: found.provider_label.clone(),
                error: false,
            };
        }
        if animated_error {
            tracing::warn!(
                "animated cover unavailable for manual-cover game={:?}: {}",
                game.name,
                animated_error_message
                    .as_deref()
                    .unwrap_or("download error")
            );
            record_animated_missing(sources, CoverOutcome::Error);
            // Keep the manual static cover visible; report a partial error so
            // the retry marker stays pending.
            return CoverGameOutcome::Found {
                provider: String::new(),
                error: true,
            };
        }
        record_animated_missing(sources, CoverOutcome::NotFound);
        if prune {
            covers::remove_kind(dirs, &game.id, GridType::Animated);
            let _ = tx.send(Job::Cover {
                game_id: game.id.clone(),
                kind: Some(GridType::Animated),
                path: None,
                error: None,
            });
        }
        return CoverGameOutcome::Skipped;
    }

    if !keep_static {
        if let Some(found) = &static_found {
            record_primary_found(sources, found);
        } else {
            record_primary_missing(
                sources,
                if static_error {
                    CoverOutcome::Error
                } else {
                    CoverOutcome::NotFound
                },
            );
        }
    }
    if let Some(found) = &animated_found {
        record_animated_found(sources, found);
    } else if animated_error {
        record_animated_missing(sources, CoverOutcome::Error);
    } else if animated_definitive_missing {
        record_animated_missing(sources, CoverOutcome::NotFound);
    }

    if static_found.is_some() || animated_found.is_some() {
        if let Some(found) = &static_found {
            send_found(found);
        }
        if let Some(found) = &animated_found {
            send_found(found);
        }
        if prune {
            // A full refresh removes stale art from a kind no enabled source
            // can supply any more, while keeping the successful kind.
            if static_found.is_some() && animated_definitive_missing {
                covers::remove_kind(dirs, &game.id, GridType::Animated);
                let _ = tx.send(Job::Cover {
                    game_id: game.id.clone(),
                    kind: Some(GridType::Animated),
                    path: None,
                    error: None,
                });
            }
            if animated_found.is_some() && static_definitive_missing {
                covers::remove_kind(dirs, &game.id, GridType::Static);
                let _ = tx.send(Job::Cover {
                    game_id: game.id.clone(),
                    kind: Some(GridType::Static),
                    path: None,
                    error: None,
                });
            }
        }
        let provider = static_found
            .as_ref()
            .or(animated_found.as_ref())
            .map(|found| found.provider_label.clone())
            .unwrap_or_default();
        return CoverGameOutcome::Found {
            provider,
            error: static_error || animated_error,
        };
    }

    if keep_static {
        if animated_cancelled {
            return CoverGameOutcome::Cancelled;
        }
        if animated_error {
            return CoverGameOutcome::Found {
                provider: String::new(),
                error: true,
            };
        }
        return CoverGameOutcome::Skipped;
    }

    if static_error || animated_error {
        if let Some(message) = static_error_message.or(animated_error_message) {
            let _ = tx.send(Job::Cover {
                game_id: game.id.clone(),
                kind: None,
                path: None,
                error: Some(message),
            });
        }
        return CoverGameOutcome::Missing {
            not_found: false,
            error: true,
        };
    }
    if prune {
        // A full refresh must not leave a cover from a provider the user
        // disabled, and must not keep art nobody can find.
        covers::remove_all(dirs, &game.id);
        let _ = tx.send(Job::Cover {
            game_id: game.id.clone(),
            kind: None,
            path: None,
            error: None,
        });
    }
    CoverGameOutcome::Missing {
        not_found: true,
        error: false,
    }
}

fn run_cover_update(
    games: Vec<Game>,
    dirs: AppDirs,
    configs: Vec<rogue_launcher_core::providers::ProviderConfig>,
    options: CoverOptions,
    cancel: Arc<AtomicBool>,
    tx: jobs::Sender,
) {
    let CoverOptions { prune } = options;
    use rogue_launcher_core::cover_sources::{self, CoverSources};

    let started = std::time::Instant::now();
    let total = games.len();
    let mut tally = CoverTally {
        done: 0,
        total,
        found: 0,
        not_found: 0,
        errors: 0,
    };
    let mut sources_used: BTreeMap<String, usize> = BTreeMap::new();
    let mut cancelled = false;
    let providers_ready = configs
        .iter()
        .any(|config| config.enabled && config.has_credentials());
    if !providers_ready {
        tracing::warn!("cover update started without any usable provider");
    }

    emit_cover_progress(&tx, &tally);
    // Keep the source metadata in memory for the whole run: opening and
    // rewriting the whole JSON file for every game made a large refresh
    // needlessly slow. A mutex serialises the short read/write sections while
    // workers download covers in parallel; the file is only reloaded when the
    // cover manager wrote to it, so a user selection made during the run wins.
    let sources_path = cover_sources::sources_file(&dirs);
    let mut initial_sources = CoverSources::open(&sources_path);
    let stale_manual = initial_sources.clear_stale_manual();
    if stale_manual > 0 {
        tracing::info!("cleared {stale_manual} stale manual cover record(s)");
        let _ = initial_sources.save();
    }
    let sources = Arc::new(Mutex::new(initial_sources));
    let queue: std::collections::VecDeque<(usize, Game)> = games.into_iter().enumerate().collect();
    let queue = Mutex::new(queue);
    let gate = Mutex::new(std::time::Instant::now());
    let workers = COVER_WORKERS.min(total.max(1));

    let missing_entries: Vec<(usize, String, String)> = std::thread::scope(|scope| {
        let (result_tx, result_rx) =
            std::sync::mpsc::channel::<(usize, String, String, CoverGameOutcome)>();
        for _ in 0..workers {
            let result_tx = result_tx.clone();
            let queue = &queue;
            let gate = &gate;
            let sources = &sources;
            let cancel = &cancel;
            let tx_worker = tx.clone();
            let configs = &configs;
            let dirs = &dirs;
            scope.spawn(move || {
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let start = {
                        let mut gate = gate.lock().unwrap_or_else(|poison| poison.into_inner());
                        let now = std::time::Instant::now();
                        let start = if *gate > now { *gate } else { now };
                        *gate = start + COVER_START_INTERVAL;
                        start
                    };
                    let now = std::time::Instant::now();
                    if start > now {
                        std::thread::sleep(start - now);
                    }
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let next = {
                        let mut queue = queue.lock().unwrap_or_else(|poison| poison.into_inner());
                        queue.pop_front()
                    };
                    let Some((order, game)) = next else {
                        break;
                    };
                    let game_id = game.id.clone();
                    let game_name = game.name.clone();
                    let outcome = process_cover_game(
                        &game,
                        configs,
                        dirs,
                        prune,
                        providers_ready,
                        cancel,
                        sources,
                        &tx_worker,
                    );
                    let stop = matches!(outcome, CoverGameOutcome::Cancelled);
                    if result_tx
                        .send((order, game_id, game_name, outcome))
                        .is_err()
                    {
                        break;
                    }
                    if stop {
                        break;
                    }
                }
            });
        }
        drop(result_tx);

        let mut missing_entries: Vec<(usize, String, String)> = Vec::new();
        // Checkpoint the (merged) source index every 25 games and once at the
        // end instead of rewriting the whole file per game; the covers
        // themselves are already on disk if the run is interrupted.
        let mut unsaved = 0usize;
        for (order, game_id, game_name, outcome) in result_rx {
            match outcome {
                CoverGameOutcome::Skipped => {
                    tally.done += 1;
                }
                CoverGameOutcome::Cancelled => {
                    cancelled = true;
                    continue;
                }
                CoverGameOutcome::Found { provider, error } => {
                    tally.found += 1;
                    tally.done += 1;
                    if error {
                        tally.errors += 1;
                    }
                    if !provider.is_empty() {
                        *sources_used.entry(provider).or_default() += 1;
                    }
                }
                CoverGameOutcome::Missing { not_found, error } => {
                    if not_found {
                        tally.not_found += 1;
                    }
                    if error {
                        tally.errors += 1;
                    }
                    tally.done += 1;
                    missing_entries.push((order, game_id, game_name));
                }
            }
            unsaved += 1;
            if unsaved >= 25 {
                let mut guard = sources.lock().unwrap_or_else(|poison| poison.into_inner());
                let _ = guard.save();
                unsaved = 0;
            }
            emit_cover_progress(&tx, &tally);
        }
        missing_entries
    });

    let mut missing_entries = missing_entries;
    missing_entries.sort_by_key(|(order, _, _)| *order);
    let missing: Vec<(String, String)> = missing_entries
        .into_iter()
        .map(|(_, id, name)| (id, name))
        .collect();

    {
        let mut guard = sources.lock().unwrap_or_else(|poison| poison.into_inner());
        let _ = guard.save();
    }
    let _ = tx.send(Job::CoverSummary(CoverSummary {
        total,
        processed: tally.done,
        found: tally.found,
        not_found: tally.not_found,
        errors: tally.errors,
        sources: sources_used,
        missing,
        duration: started.elapsed(),
        cancelled: cancelled || cancel.load(Ordering::Relaxed),
    }));
}

fn format_duration(duration: Duration, lang: Lang) -> String {
    let seconds = duration.as_secs();
    let minutes = seconds / 60;
    let seconds = seconds % 60;
    match lang {
        Lang::It => {
            if minutes > 0 {
                format!("{minutes} minuti e {seconds} secondi")
            } else {
                format!("{seconds} secondi")
            }
        }
        Lang::En => {
            if minutes > 0 {
                format!("{minutes}m {seconds}s")
            } else {
                format!("{seconds}s")
            }
        }
    }
}

fn install_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("style.css"));
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    crate::desktop_theme::install();
}

/// Fills the category sidebar with the origins that are enabled in Settings.
/// Sidebar categories for the enabled import sources. Online-fix games are
/// local games, so that category follows the local folder switch.
fn category_filters(settings: &Settings) -> Vec<Filter> {
    let mut filters = vec![Filter::All];
    if settings.scan_steam {
        filters.push(Filter::Steam);
    }
    if settings.scan_epic {
        filters.push(Filter::Epic);
    }
    if settings.scan_local {
        filters.push(Filter::Local);
        filters.push(Filter::Fixed);
    }
    filters
}

fn fill_category_list(
    list: &gtk::ListBox,
    lang: Lang,
    settings: &Settings,
    counts: &CategoryCounts,
    count_labels: &RefCell<HashMap<&'static str, gtk::Label>>,
) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    count_labels.borrow_mut().clear();
    let epic_icon = icon_name("epic-symbolic", "applications-games-symbolic");
    // Never fall back to a gamepad: a missing Steam icon must be visible as a
    // broken icon (and logged), not silently replaced by another symbol.
    let steam_icon = icon_name("steam-symbolic", "steam-symbolic");
    for filter in category_filters(settings) {
        let icon = match filter {
            Filter::All => icon_name("view-grid-symbolic", "view-app-grid-symbolic"),
            Filter::Steam => steam_icon.clone(),
            Filter::Epic => epic_icon.clone(),
            Filter::Local => "folder-symbolic".to_string(),
            Filter::Fixed => "online-fix-symbolic".to_string(),
        };
        let row = adw::ActionRow::builder().title(filter.title(lang)).build();
        row.set_widget_name(filter.name());
        let image = gtk::Image::builder()
            .icon_name(&icon)
            .pixel_size(18)
            .build();
        row.add_prefix(&image);
        let count = gtk::Label::builder()
            .label(counts.for_filter(filter).to_string())
            .valign(gtk::Align::Center)
            .xalign(1.0)
            .css_classes(["dim-label", "caption"])
            .build();
        row.add_suffix(&count);
        count_labels.borrow_mut().insert(filter.name(), count);
        list.append(&row);
    }
}

/// Makes icons shipped inside the AppImage (or the source checkout) discoverable
/// by the icon theme.
pub(crate) fn register_icon_paths() {
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let theme = gtk::IconTheme::for_display(&display);
    if let Ok(appdir) = std::env::var("APPDIR") {
        theme.add_search_path(std::path::Path::new(&appdir).join("usr/share/icons"));
    }
    // Source checkout (cargo run): the workspace `assets/icons` directory.
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin) = exe.parent()
    {
        let assets = bin.join("../../assets/icons");
        if assets.is_dir() {
            theme.add_search_path(&assets);
        }
        // AppImage mount without APPDIR: <mount>/usr/bin -> <mount>/usr/share/icons
        let bundled = bin.join("../share/icons");
        if bundled.is_dir() {
            theme.add_search_path(&bundled);
        }
    }
}

fn show_about(ui: &Rc<Ui>) {
    let lang = ui.lang();
    let dialog = adw::Dialog::builder()
        .title(i18n::tr(lang, "about"))
        .content_width(460)
        .build();
    let header = adw::HeaderBar::new();
    let header_title = adw::WindowTitle::new(
        APP_NAME,
        &format!("v{}", rogue_launcher_core::display_version()),
    );
    header.set_title_widget(Some(&header_title));

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(20)
        .margin_bottom(22)
        .margin_start(22)
        .margin_end(22)
        .build();
    let icon = gtk::Image::builder()
        .icon_name("io.github.xBh4ne.RogueLauncher")
        .pixel_size(88)
        .halign(gtk::Align::Center)
        .build();
    content.append(&icon);
    let name = gtk::Label::builder()
        .label(APP_NAME)
        .halign(gtk::Align::Center)
        .justify(gtk::Justification::Center)
        .css_classes(["title-1"])
        .build();
    content.append(&name);
    let comments = gtk::Label::builder()
        .label("A minimal Linux launcher for Steam, Epic and DRM-free games.")
        .halign(gtk::Align::Center)
        .justify(gtk::Justification::Center)
        .wrap(true)
        .build();
    content.append(&comments);

    let guide_button = gtk::Button::builder()
        .label(i18n::tr(lang, "guide_show"))
        .halign(gtk::Align::Center)
        .css_classes(["suggested-action", "pill"])
        .build();
    {
        let ui = ui.clone();
        let dialog = dialog.clone();
        guide_button.connect_clicked(move |_| {
            crate::setup_guide::show(ui.clone());
            dialog.close();
        });
    }
    content.append(&guide_button);

    let credits_title = gtk::Label::builder()
        .label("Credits")
        .halign(gtk::Align::Center)
        .margin_top(6)
        .css_classes(["caption", "dim-label"])
        .build();
    content.append(&credits_title);
    for credit in ["onlinefix-linux by ZzEdovec", "Cartridges by kramo"] {
        let label = gtk::Label::builder()
            .label(credit)
            .halign(gtk::Align::Center)
            .css_classes(["caption"])
            .build();
        content.append(&label);
    }

    let website = gtk::LinkButton::builder()
        .uri("https://github.com/xBh4ne/rogue-launcher")
        .label("github.com/xBh4ne/rogue-launcher")
        .halign(gtk::Align::Center)
        .build();
    content.append(&website);
    let license = gtk::Label::builder()
        .label("GNU General Public License v3.0")
        .halign(gtk::Align::Center)
        .css_classes(["caption", "dim-label"])
        .build();
    content.append(&license);

    let toolbar = adw::ToolbarView::builder().build();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&content));
    dialog.set_child(Some(&toolbar));
    cursors::apply_on_map(&dialog);
    dialog.present(Some(&ui.window));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_removal_accepts_a_game_folder_without_a_configured_root() {
        let root = tempfile::tempdir().unwrap();
        let games = root.path().join("games");
        let game = games.join("Some Game");
        fs::create_dir_all(&game).unwrap();
        // Removing the folder from Preferences must not make its games
        // unremovable: the library still knows the exact game folder.
        assert!(removable_local_root(&game, &[]));
        // The shared library root itself is never a game to delete.
        assert!(!removable_local_root(&games, std::slice::from_ref(&games)));
    }

    #[test]
    fn local_removal_refuses_missing_shared_or_system_folders() {
        let root = tempfile::tempdir().unwrap();
        let games = root.path().join("games");
        let game = games.join("Some Game");
        fs::create_dir_all(&game).unwrap();
        assert!(!removable_local_root(Path::new("/"), &[]));
        assert!(!removable_local_root(Path::new("/usr"), &[]));
        assert!(!removable_local_root(&games, std::slice::from_ref(&games)));
    }

    #[test]
    fn remove_path_deletes_a_directory_tree() {
        let root = tempfile::tempdir().unwrap();
        let game = root.path().join("Game");
        fs::create_dir_all(game.join("data")).unwrap();
        fs::write(game.join("data/file.bin"), b"x").unwrap();
        remove_path(&game).unwrap();
        assert!(!game.exists());
    }

    #[test]
    fn remove_path_accepts_an_already_missing_folder() {
        let root = tempfile::tempdir().unwrap();
        assert!(remove_path(&root.path().join("Gone")).is_ok());
    }

    #[test]
    fn online_fix_category_follows_local_sources() {
        let disabled = Settings {
            scan_local: false,
            ..Default::default()
        };
        let hidden = category_filters(&disabled);
        assert!(!hidden.contains(&Filter::Local));
        assert!(!hidden.contains(&Filter::Fixed));

        let enabled = Settings {
            scan_local: true,
            ..Default::default()
        };
        let shown = category_filters(&enabled);
        assert!(shown.contains(&Filter::Local));
        assert!(shown.contains(&Filter::Fixed));
    }

    #[test]
    fn category_counts_ignore_hidden_games_and_track_online_fix() {
        let root = tempfile::tempdir().unwrap();
        let mut library = Library::open(root.path().join("library.json")).library;
        let mut steam = Game::new("steam:1", "Steam", Source::Steam, LaunchMode::Steam);
        steam.online_fix = true;
        let epic = Game::new("epic:1", "Epic", Source::Epic, LaunchMode::Epic);
        let local = Game::new("local:1", "Local", Source::Local, LaunchMode::Native);
        let mut hidden = Game::new("local:2", "Hidden", Source::Local, LaunchMode::Native);
        hidden.hidden = true;
        library.add(steam);
        library.add(epic);
        library.add(local);
        library.add(hidden);

        let counts = CategoryCounts::new(&library);
        assert_eq!(counts.for_filter(Filter::All), 3);
        assert_eq!(counts.for_filter(Filter::Steam), 1);
        assert_eq!(counts.for_filter(Filter::Epic), 1);
        assert_eq!(counts.for_filter(Filter::Local), 1);
        assert_eq!(counts.for_filter(Filter::Fixed), 1);
    }

    #[test]
    fn scan_only_returns_games_that_were_not_known_before() {
        let old = Game::new("old", "Old", Source::Local, LaunchMode::Umu);
        let fresh = Game::new("fresh", "Fresh", Source::Local, LaunchMode::Umu);
        let before: HashSet<String> = [old.id.clone()].into_iter().collect();
        let after = [old, fresh];
        let added = games_added_by(&before, after.iter());
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].id, "fresh");
    }

    #[test]
    fn reset_refresh_stays_pending_while_errors_remain() {
        let summary = |errors, cancelled| CoverSummary {
            total: 1,
            processed: 1,
            found: usize::from(errors == 0),
            not_found: 0,
            errors,
            sources: BTreeMap::new(),
            missing: Vec::new(),
            duration: Duration::ZERO,
            cancelled,
        };
        // A static cover succeeding while the animated download failed still
        // counts as an error and must keep the reset pending for retry.
        assert!(!cover_reset_can_finish(&summary(1, false)));
        assert!(!cover_reset_can_finish(&summary(0, true)));
        assert!(cover_reset_can_finish(&summary(0, false)));
    }

    #[test]
    fn static_cover_stays_canonical_when_animated_arrives_later() {
        let root = tempfile::tempdir().unwrap();
        let static_path = root.path().join("steam-1-static.jpg");
        let animated_path = root.path().join("steam-1-animated.webp");
        fs::write(&static_path, b"static").unwrap();
        fs::write(&animated_path, b"animated").unwrap();

        // Animated first with no existing cover: it becomes the library path.
        let after_animated = cover_library_path(None, GridType::Animated, &animated_path);
        assert_eq!(after_animated, animated_path);
        // Static arriving afterwards replaces it.
        let after_static =
            cover_library_path(Some(&after_animated), GridType::Static, &static_path);
        assert_eq!(after_static, static_path);
        // Animated arriving after static must not replace the canonical path.
        let after_late_animated =
            cover_library_path(Some(&after_static), GridType::Animated, &animated_path);
        assert_eq!(after_late_animated, static_path);
        assert_eq!(cover_path_kind(&after_static), Some(GridType::Static));
        assert_eq!(cover_path_kind(&animated_path), Some(GridType::Animated));
    }
}
