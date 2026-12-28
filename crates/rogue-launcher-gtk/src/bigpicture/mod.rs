// SPDX-License-Identifier: GPL-3.0-or-later

//! Immersive, controller-first Big Picture interface.
//!
//! This module is a presentation layer over the existing `Ui` state: it uses
//! the same library, settings, cover cache, launching code and process tracker
//! as the desktop window. No data is duplicated and no second launcher exists.
//!
//! Layout and navigation are deliberately explicit instead of relying on
//! GTK's directional focus: a grid of FlowBox/ListBox rows made the focus jump
//! unpredictably on large libraries. Carousels track (row, column) and the
//! library is a virtualized grid that only materialises cards around the
//! viewport, which keeps memory flat with thousands of games.

mod browser;
mod cards;
mod detail;
mod home;
mod layers;
mod logo;
mod ring;
mod search;
mod settings_page;
mod status;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;

use rogue_launcher_core::artwork::{ArtworkCache, ArtworkPaths};
use rogue_launcher_core::i18n::{self, Lang};

use crate::app::{GameStatus, Ui};
use crate::artwork_fetch::ArtworkFetcher;
use crate::backdrop;
use crate::dynamic_theme::Palette;
use crate::gamepad::{self, Button, Direction, Event as PadEvent};
use rogue_launcher_core::model::LaunchMode;

use browser::{Browser, BrowserMode};
use detail::Detail;
use home::Home;
use layers::{Crossfade, OpacityFade, stop_animation};
use search::{SearchOverlay, SearchSnapshot};
use settings_page::SettingsPage;

/// Top-level screens. `Detail`, `Search` and `Settings` remember where they
/// were opened from, so B always returns to the previous context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    Home,
    Library,
    Search,
    Settings,
    Detail,
}

impl Screen {
    fn stack_name(self) -> &'static str {
        match self {
            Screen::Home => "bp-home",
            Screen::Library | Screen::Search => "bp-browser",
            Screen::Settings => "bp-settings",
            Screen::Detail => "bp-detail",
        }
    }

    fn browser_mode(self) -> Option<BrowserMode> {
        match self {
            Screen::Library => Some(BrowserMode::Library),
            Screen::Search => Some(BrowserMode::Search),
            _ => None,
        }
    }
}

/// Artwork dissolve durations: long enough to read as a blend, short enough to
/// feel immediate while browsing quickly with the D-pad.
/// Single source of truth for the top bar control height. CSS mirrors it via
/// `--topbar-control-height`; GTK size requests use the same value.
const TOPBAR_CONTROL_HEIGHT: i32 = 44;
/// Symbolic icon size inside the top-bar circles (~45% of the diameter).
const TOPBAR_ICON_SIZE: i32 = 20;

const BACKGROUND_FADE_MS: u32 = 900;
const HERO_FADE_MS: u32 = 850;
const HOME_FADE_MS: u32 = 700;
/// Every screen change is one simple crossfade, quick but not abrupt. Slides
/// were removed: they read as the whole grid scrolling away.
const SCREEN_FADE_MS: u32 = 240;
/// Shorter than the stack crossfade: the full-page grounds (Settings veil and
/// Detail scrim) settle before the old page finishes dissolving.
const PAGE_VEIL_FADE_MS: u32 = 220;

/// Card geometry for the current screen. Recomputed when the window changes
/// size so cards stay readable on 720p televisions and 4K monitors alike.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BpSize {
    pub grid_w: i32,
    pub home_w: i32,
    pub icon_size: i32,
    pub logo_max: i32,
    pub logo_height: i32,
    pub margin: i32,
    pub tier: u8,
}

impl BpSize {
    fn compute(window_width: i32, window_height: i32) -> Self {
        let width = if window_width > 0 { window_width } else { 1920 };
        let height = if window_height > 0 {
            window_height
        } else {
            1080
        };
        let scale = (width as f64 / 1920.0).clamp(0.85, 2.0);
        // A normal, readable cover on a 1080p screen; the browser derives the
        // exact size from the content axis so every row ends flush.
        let grid_w = (198.0 * scale).round() as i32;
        let home_scale = scale.min(2.0);
        let home_w = (225.0 * home_scale).round() as i32;
        // The rail and the hero column share the viewport height with the top
        // bar. Letting both grow with the cover slider made the stack allocate
        // an oversized page to every screen, so cap the two vertical budgets
        // against the actual window height.
        let vref = (height as f64 / 1080.0).clamp(0.7, 1.5);
        let icon_size = (112.0 * home_scale)
            .round()
            .clamp(48.0, (160.0 * vref).round()) as i32;
        let logo_max = (600.0 * home_scale).round().clamp(420.0, 1000.0) as i32;
        let logo_height = (200.0 * home_scale)
            .round()
            .clamp(96.0, (200.0 * vref).round()) as i32;
        let margin = ((width as f64 * 0.04).round() as i32).clamp(28, 104);
        let tier = if width >= 2600 {
            3
        } else if width >= 1700 {
            2
        } else {
            1
        };
        Self {
            grid_w,
            home_w,
            icon_size,
            logo_max,
            logo_height,
            margin,
            tier,
        }
    }
}

struct TopBar {
    root: gtk::Box,
    home: gtk::ToggleButton,
    library: gtk::ToggleButton,
    search: gtk::ToggleButton,
    settings: gtk::ToggleButton,
    clock: gtk::Label,
    exit: gtk::Button,
}

impl TopBar {
    /// Focus order: section pills, then the three actions. The clock is
    /// informational and deliberately excluded.
    fn widgets(&self) -> [gtk::Widget; 5] {
        [
            self.home.clone().upcast::<gtk::Widget>(),
            self.library.clone().upcast::<gtk::Widget>(),
            self.search.clone().upcast::<gtk::Widget>(),
            self.settings.clone().upcast::<gtk::Widget>(),
            self.exit.clone().upcast::<gtk::Widget>(),
        ]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FocusZone {
    Content,
    TopBar,
}

pub(crate) struct BigPicture {
    pub(crate) ui: Rc<Ui>,
    /// Page placed in the window stack.
    pub(crate) page: gtk::Overlay,
    pub(crate) root: gtk::Overlay,
    content: gtk::Box,
    stack: gtk::Stack,
    topbar: TopBar,

    /// Background composition, bottom to top: night gradient, blurred cover,
    /// dimming gradient, sharp hero and its scrim. Both artwork layers dissolve
    /// between games and never expose a half-decoded texture.
    bg_base: gtk::Box,
    colors_generation: Cell<u64>,
    colors_game: RefCell<Option<String>>,
    palette_pool: backdrop::PalettePool,
    /// Separate coalescing worker for search palettes: sharing the Home
    /// pool meant a search request queued behind a Home request was
    /// dropped as stale, stranding `search_palette_request` forever.
    search_palette_pool: backdrop::PalettePool,
    palette_request_debounce: RefCell<Option<glib::SourceId>>,
    palette_pending: RefCell<Option<String>>,
    /// In-flight palette request coming from the global search. It only fills
    /// the cache and the overlay palette: it must not repaint the Home page
    /// behind the opaque search surface.
    search_palette_request: RefCell<Option<(String, u64)>>,
    search_palette_generation: Cell<u64>,
    palette_provider: gtk::CssProvider,
    palette: Cell<Palette>,
    palette_animation: RefCell<Option<adw::TimedAnimation>>,
    palette_token: Cell<u64>,
    palette_cache: RefCell<HashMap<String, Palette>>,
    bg_cover: Rc<Crossfade>,
    /// Full-window Material You gradient shown when the game has no hero
    /// artwork: two muted cover colours at 45°, instead of stretching a cover.
    hero_fallback: gtk::Box,
    hero_fallback_fade: OpacityFade,
    hero_fallback_provider: gtk::CssProvider,
    hero_fallback_game: RefCell<Option<String>>,
    bg_dim: gtk::Box,
    bg_hero: Rc<Crossfade>,
    bg_hero_scrim: gtk::Box,
    hero_scrim_fade: OpacityFade,
    /// Frosted sheet over the left half of the Home/Detail hero. It uses a
    /// blurred copy of the same hero so the title logo and Play pill get a calm,
    /// PS5-like ground without a second, unrelated image.
    home_blur_panel: gtk::Overlay,
    home_blur: Rc<Crossfade>,
    home_panel_fade: OpacityFade,
    home_scrim: gtk::Box,
    home_scrim_fade: OpacityFade,
    /// Full-window opaque ground for Settings. The page itself is inset on the
    /// shared content axis, so its own background cannot reach the margins or
    /// the top bar; this layer sits above every backdrop and below the content.
    settings_veil: gtk::Box,
    settings_veil_fade: OpacityFade,
    /// Full-window scrim for Detail. The page inset cannot darken the whole
    /// screen, so this layer hides the unscrimmed artwork outside it.
    detail_scrim: gtk::Box,
    detail_scrim_fade: OpacityFade,
    home_blur_generation: Cell<u64>,
    home_blur_game: RefCell<Option<String>>,
    home_blur_pool: backdrop::HomeBlurPool,
    hero_game: RefCell<Option<String>>,
    bg_generation: Cell<u64>,
    bg_game: RefCell<Option<String>>,
    backdrop_pool: backdrop::BackdropPool,
    artwork_fetcher: ArtworkFetcher,
    artwork: RefCell<HashMap<String, ArtworkPaths>>,
    artwork_requested: RefCell<HashSet<String>>,

    pub(crate) home: Home,
    pub(crate) browser: Browser,
    pub(crate) detail: Detail,
    pub(crate) settings: Rc<SettingsPage>,

    search: Rc<SearchOverlay>,
    search_open: Cell<bool>,
    /// Saved result context when a game was opened from search.
    search_return: RefCell<Option<SearchSnapshot>>,
    session_game: RefCell<Option<String>>,
    session_running: Cell<bool>,
    session_hidden: Cell<bool>,
    session_store: Cell<bool>,
    session_pid: Cell<Option<u32>>,
    /// B/Esc during winetricks or another pre-spawn step: kill the process as
    /// soon as it exists instead of ignoring the request.
    session_cancel_requested: Cell<bool>,
    session_started: Cell<Option<Instant>>,
    session_tick: RefCell<Option<glib::SourceId>>,
    session_token: Cell<u64>,

    pub(crate) active: Cell<bool>,
    pub(crate) screen: Cell<Screen>,
    previous: Cell<Screen>,
    /// Screen that opened the current Detail page. Settings opened from Detail
    /// must not overwrite it, so Back still reaches Home/Library.
    detail_origin: Cell<Screen>,
    size: Cell<BpSize>,
    lang: Cell<Lang>,
    seen_generation: Cell<u64>,
    /// While a screen is being remapped, GTK may focus its first card before
    /// `focus_selected` restores the real selection. Focus-driven selection
    /// changes are ignored for this short window.
    restoring: Cell<bool>,
    restore_token: Cell<u64>,
    /// The top bar is a real focus zone, not just clickable decoration.
    focus_zone: Cell<FocusZone>,
    topbar_index: Cell<usize>,
    /// Search/Settings opened from an icon return focus to that icon.
    topbar_return: Cell<Option<usize>>,
    /// Focus to restore when Down leaves the top bar.
    content_focus: RefCell<Option<glib::WeakRef<gtk::Widget>>>,

    gamepads: gamepad::Gamepads,
    controllers: RefCell<Vec<String>>,
    held: RefCell<Vec<Direction>>,
    key_held: RefCell<Vec<Direction>>,
    /// One-shot timer that drives held-direction repeats. It only exists while
    /// a direction is actually held, so idle input costs no wakeups.
    repeat_source: RefCell<Option<glib::SourceId>>,
    /// Controller wakeup pipe source (event driven input).
    tick: RefCell<Option<crate::wakeup::Watch>>,
    /// Polling fallback used only when the wakeup pipe cannot be created.
    input_timer: RefCell<Option<glib::SourceId>>,
    /// Minute-aligned clock source.
    slow_tick: RefCell<Option<glib::SourceId>>,
    /// Slow safety net (window size/content) kept far apart from idle.
    guard_tick: RefCell<Option<glib::SourceId>>,
    last_width: Cell<i32>,
    was_fullscreen: Cell<bool>,
    was_maximized: Cell<bool>,
    restore_size: Cell<(i32, i32)>,
    color_scheme_before: Cell<adw::ColorScheme>,
}

/// Shows the Big Picture interface in the existing window.
pub(crate) fn enter(ui: &Rc<Ui>) {
    let bp = match ui.big_picture() {
        Some(bp) => bp,
        None => {
            let bp = BigPicture::new(ui.clone());
            // The console page sizes its backdrops to the full window, so it
            // must not contribute to the stack's minimum size while hidden.
            // Host it in an overlay whose measured child is empty: the stack
            // can allocate the host normally, and the page still gets the full
            // allocation when it is the visible child.
            let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let host = gtk::Overlay::builder()
                .hexpand(true)
                .vexpand(true)
                .halign(gtk::Align::Fill)
                .valign(gtk::Align::Fill)
                .child(&spacer)
                .build();
            host.add_overlay(&bp.page);
            host.set_measure_overlay(&bp.page, false);
            ui.app_stack.add_named(&host, Some("bp"));
            ui.set_big_picture(bp.clone());
            bp
        }
    };
    if bp.active.get() {
        return;
    }
    bp.activate();
}

pub(crate) fn toggle(ui: &Rc<Ui>) {
    if let Some(bp) = ui.big_picture()
        && bp.active.get()
    {
        bp.deactivate();
    } else {
        enter(ui);
    }
}

/// Called when the cover of exactly one game changed.
pub(crate) fn cover_changed(ui: &Rc<Ui>, game_id: &str) {
    if let Some(bp) = ui.big_picture() {
        bp.refresh_game(game_id);
    }
}

pub(crate) fn apply_thumbnail(
    bp: &Rc<BigPicture>,
    game_id: &str,
    generation: u64,
    path: Option<PathBuf>,
) {
    bp.home
        .apply_thumbnail(game_id, generation, path.as_deref());
    bp.browser
        .apply_thumbnail(game_id, generation, path.as_deref());
    bp.search
        .apply_thumbnail(game_id, generation, path.as_deref());
    bp.detail
        .apply_thumbnail(game_id, generation, path.as_deref());
}
impl BigPicture {
    fn new(ui: Rc<Ui>) -> Rc<Self> {
        let width = ui.window.width();
        let size = BpSize::compute(width, ui.window.height());
        let lang = ui.lang();

        let bg_base = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .css_classes(["bp-backdrop-base"])
            .build();
        let bg_cover = Crossfade::new("bp-backdrop");
        let hero_fallback = gtk::Box::builder()
            .hexpand(true)
            .vexpand(true)
            .opacity(0.0)
            .css_classes(["bp-hero-fallback"])
            .build();
        let bg_dim = gtk::Box::builder()
            .hexpand(true)
            .vexpand(true)
            .css_classes(["bp-dim"])
            .build();
        let bg_hero = Crossfade::new_fast_out("bp-hero");
        let bg_hero_scrim = gtk::Box::builder()
            .hexpand(true)
            .vexpand(true)
            .opacity(0.0)
            .css_classes(["bp-hero-scrim"])
            .build();
        let home_blur = Crossfade::new("bp-home-blur-picture");
        let home_blur_veil = gtk::Box::builder()
            .hexpand(true)
            .vexpand(true)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Fill)
            .css_classes(["bp-home-blur-veil"])
            .build();
        let home_blur_panel = gtk::Overlay::builder()
            .hexpand(false)
            .vexpand(true)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Fill)
            .overflow(gtk::Overflow::Hidden)
            .opacity(0.0)
            .css_classes(["bp-home-blur"])
            .child(&home_blur.area)
            .build();
        home_blur_panel.add_overlay(&home_blur_veil);
        let home_scrim = gtk::Box::builder()
            .hexpand(true)
            .vexpand(true)
            .valign(gtk::Align::Fill)
            .opacity(0.0)
            .css_classes(["bp-home-scrim"])
            .build();
        let settings_veil = gtk::Box::builder()
            .hexpand(true)
            .vexpand(true)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Fill)
            .can_target(false)
            .opacity(0.0)
            .css_classes(["bp-settings-veil"])
            .build();
        let detail_scrim = gtk::Box::builder()
            .hexpand(true)
            .vexpand(true)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Fill)
            .can_target(false)
            .opacity(0.0)
            .css_classes(["bp-detail-scrim"])
            .build();
        let background = gtk::Grid::builder().hexpand(true).vexpand(true).build();
        background.attach(&bg_base, 0, 0, 1, 1);
        background.attach(&bg_cover.area, 0, 0, 1, 1);
        background.attach(&hero_fallback, 0, 0, 1, 1);
        background.attach(&bg_dim, 0, 0, 1, 1);
        background.attach(&bg_hero.area, 0, 0, 1, 1);
        background.attach(&bg_hero_scrim, 0, 0, 1, 1);

        let topbar = build_topbar(lang);

        let home = Home::new(lang);
        let browser = Browser::new(lang);
        let detail = Detail::new(lang);
        let settings = Rc::new(SettingsPage::new(lang));
        let search = Rc::new(SearchOverlay::new(lang));

        let stack = gtk::Stack::builder()
            .hexpand(true)
            .vexpand(true)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(SCREEN_FADE_MS)
            .build();
        stack.add_named(&home.page, Some("bp-home"));
        stack.add_named(&browser.page, Some("bp-browser"));
        stack.add_named(&detail.page, Some("bp-detail"));
        stack.add_named(&settings.page, Some("bp-settings"));

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .build();
        content.append(&topbar.root);
        content.append(&stack);
        let root = gtk::Overlay::builder().child(&background).build();
        root.add_overlay(&home_blur_panel);
        root.add_overlay(&home_scrim);
        root.add_overlay(&settings_veil);
        root.add_overlay(&detail_scrim);
        root.add_overlay(&content);
        root.add_overlay(&search.root);
        root.add_css_class("bp-root");
        let page = root.clone();
        install_css();
        apply_tier(&page, size.tier);
        let reduce = ui.state.borrow().settings.big_picture_reduce_motion;
        if reduce {
            page.add_css_class("bp-reduce-motion");
        }
        apply_margins(
            &content,
            &home.page,
            topbar.root.upcast_ref(),
            &[
                browser.page.upcast_ref(),
                detail.page.upcast_ref(),
                settings.page.upcast_ref(),
            ],
            size.margin,
            home::content_padding(ui.window.width()).round() as i32,
        );

        let backdrop_pool = backdrop::BackdropPool::start(
            ui.state.borrow().dirs.backdrop_cache_dir(),
            ui.tx.clone(),
        );
        let home_blur_pool = backdrop::HomeBlurPool::start(
            ui.state.borrow().dirs.backdrop_cache_dir(),
            ui.tx.clone(),
        );
        let artwork_index = ui.state.borrow().dirs.artwork_index_file();
        let artwork: HashMap<String, ArtworkPaths> = ArtworkCache::open(&artwork_index)
            .existing()
            .into_iter()
            .collect();
        // One worker serves both modes: automatic fetches from library scans
        // and Big Picture navigation share its cache and its background thread.
        let artwork_fetcher = ui.artwork_fetcher.clone();
        let hero_scrim_fade = OpacityFade::new(&bg_hero_scrim);
        let home_panel_fade = OpacityFade::new(&home_blur_panel);
        let home_scrim_fade = OpacityFade::new(&home_scrim);
        let settings_veil_fade = OpacityFade::new(&settings_veil);
        let detail_scrim_fade = OpacityFade::new(&detail_scrim);
        let palette_pool = backdrop::PalettePool::start(ui.tx.clone());
        let search_palette_pool = backdrop::PalettePool::start(ui.tx.clone());
        let hero_fallback_provider = gtk::CssProvider::new();
        let palette_provider = gtk::CssProvider::new();
        let palette = Palette::default();
        palette_provider.load_from_string(&palette.to_css());
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &palette_provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 3,
            );
            gtk::style_context_add_provider_for_display(
                &display,
                &hero_fallback_provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 2,
            );
        }

        let bp = Rc::new(Self {
            ui: ui.clone(),
            page,
            root,
            content,
            stack,
            topbar,
            bg_base,
            colors_generation: Cell::new(0),
            colors_game: RefCell::new(None),
            palette_pool,
            search_palette_pool,
            palette_request_debounce: RefCell::new(None),
            palette_pending: RefCell::new(None),
            search_palette_request: RefCell::new(None),
            search_palette_generation: Cell::new(0),
            palette_provider,
            palette: Cell::new(palette),
            palette_animation: RefCell::new(None),
            palette_token: Cell::new(0),
            palette_cache: RefCell::new(HashMap::new()),
            bg_cover,
            hero_fallback_fade: OpacityFade::new(&hero_fallback),
            hero_fallback,
            hero_fallback_provider,
            hero_fallback_game: RefCell::new(None),
            bg_dim,
            bg_hero,
            bg_hero_scrim,
            hero_scrim_fade,
            home_blur_panel,
            home_blur,
            home_panel_fade,
            home_scrim,
            home_scrim_fade,
            settings_veil,
            settings_veil_fade,
            detail_scrim,
            detail_scrim_fade,
            home_blur_generation: Cell::new(0),
            home_blur_game: RefCell::new(None),
            home_blur_pool,
            hero_game: RefCell::new(None),
            bg_generation: Cell::new(0),
            bg_game: RefCell::new(None),
            backdrop_pool,
            artwork_fetcher,
            artwork: RefCell::new(artwork),
            artwork_requested: RefCell::new(HashSet::new()),
            home,
            browser,
            detail,
            settings,
            search,
            search_open: Cell::new(false),
            search_return: RefCell::new(None),
            session_game: RefCell::new(None),
            session_running: Cell::new(false),
            session_hidden: Cell::new(false),
            session_store: Cell::new(false),
            session_pid: Cell::new(None),
            session_cancel_requested: Cell::new(false),
            session_started: Cell::new(None),
            session_tick: RefCell::new(None),
            session_token: Cell::new(0),
            active: Cell::new(false),
            screen: Cell::new(Screen::Home),
            previous: Cell::new(Screen::Home),
            detail_origin: Cell::new(Screen::Home),
            size: Cell::new(size),
            lang: Cell::new(lang),
            seen_generation: Cell::new(ui.content_generation.get()),
            restoring: Cell::new(false),
            restore_token: Cell::new(0),
            focus_zone: Cell::new(FocusZone::Content),
            topbar_index: Cell::new(0),
            topbar_return: Cell::new(None),
            content_focus: RefCell::new(None),
            gamepads: gamepad::Gamepads::start(),
            controllers: RefCell::new(Vec::new()),
            held: RefCell::new(Vec::new()),
            key_held: RefCell::new(Vec::new()),
            repeat_source: RefCell::new(None),
            tick: RefCell::new(None),
            input_timer: RefCell::new(None),
            slow_tick: RefCell::new(None),
            guard_tick: RefCell::new(None),
            last_width: Cell::new(width),
            was_fullscreen: Cell::new(false),
            was_maximized: Cell::new(false),
            restore_size: Cell::new((1120, 780)),
            color_scheme_before: Cell::new(adw::ColorScheme::Default),
        });
        crate::cursors::apply_tree(&bp.root);
        bp.connect();
        bp
    }

    fn connect(self: &Rc<Self>) {
        // Mouse motion re-enables hover highlighting; controller/keyboard input
        // suppresses it so only the single focus ring remains visible.
        let weak = Rc::downgrade(self);
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(move |_, _, _| {
            if let Some(bp) = weak.upgrade() {
                bp.root.remove_css_class("bp-controller-input");
            }
        });
        self.root.add_controller(motion);

        self.search.connect(self);
        let weak = Rc::downgrade(self);
        self.topbar
            .home
            .connect_clicked(move |_| upgrade(&weak, |bp| bp.show_screen(Screen::Home)));
        let weak = Rc::downgrade(self);
        self.topbar
            .library
            .connect_clicked(move |_| upgrade(&weak, |bp| bp.show_screen(Screen::Library)));
        let weak = Rc::downgrade(self);
        self.topbar
            .search
            .connect_clicked(move |_| upgrade(&weak, |bp| bp.open_search()));
        let weak = Rc::downgrade(self);
        self.topbar
            .settings
            .connect_clicked(move |_| upgrade(&weak, |bp| bp.toggle_settings()));
        let weak = Rc::downgrade(self);
        self.topbar
            .exit
            .connect_clicked(move |_| upgrade(&weak, |bp| bp.deactivate()));

        for (index, widget) in self.topbar.widgets().into_iter().enumerate() {
            let weak = Rc::downgrade(self);
            widget.connect_notify_local(Some("has-focus"), move |widget, _| {
                if !widget.has_focus() {
                    return;
                }
                if let Some(bp) = weak.upgrade() {
                    bp.note_topbar_focus(index);
                }
            });
        }

        // Keyboard fallback: arrows, Enter, Escape and shortcuts. Events going
        // to a text field are left alone so typing never navigates.
        let key = gtk::EventControllerKey::new();
        key.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        key.connect_key_pressed(move |_, key, _, modifiers| {
            let Some(bp) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if !bp.active.get() {
                return glib::Propagation::Proceed;
            }
            bp.root.add_css_class("bp-controller-input");
            if bp.session_hidden.get() {
                return glib::Propagation::Stop;
            }
            if bp.session_game.borrow().is_some() {
                if key == gtk::gdk::Key::Escape {
                    bp.cancel_launch();
                }
                return glib::Propagation::Stop;
            }
            if bp.search_open.get() {
                match key {
                    gtk::gdk::Key::Up => bp.search.navigate(Direction::Up),
                    gtk::gdk::Key::Down => bp.search.navigate(Direction::Down),
                    gtk::gdk::Key::Left => bp.search.navigate(Direction::Left),
                    gtk::gdk::Key::Right => bp.search.navigate(Direction::Right),
                    gtk::gdk::Key::Escape => bp.close_search(),
                    gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter => bp.search.confirm(),
                    gtk::gdk::Key::BackSpace => bp.search.backspace(),
                    gtk::gdk::Key::Tab => {
                        if modifiers.contains(gtk::gdk::ModifierType::SHIFT_MASK) {
                            bp.search.navigate(Direction::Left);
                        } else {
                            bp.search.navigate(Direction::Right);
                        }
                    }
                    _ => return glib::Propagation::Proceed,
                }
                return glib::Propagation::Stop;
            }
            let editing = bp.text_input_focused();
            let control = modifiers.contains(gtk::gdk::ModifierType::CONTROL_MASK);
            let direction = match key {
                gtk::gdk::Key::Up => Some(Direction::Up),
                gtk::gdk::Key::Down => Some(Direction::Down),
                gtk::gdk::Key::Left => Some(Direction::Left),
                gtk::gdk::Key::Right => Some(Direction::Right),
                _ => None,
            };
            if let Some(direction) = direction {
                if editing {
                    if direction == Direction::Down && bp.screen.get().browser_mode().is_some() {
                        bp.browser.focus_results(&bp);
                        return glib::Propagation::Stop;
                    }
                    return glib::Propagation::Proceed;
                }
                if !bp.key_held.borrow().contains(&direction) {
                    bp.key_held.borrow_mut().push(direction);
                }
                bp.navigate(direction);
                return glib::Propagation::Stop;
            }
            if !editing && let Some(character) = key.to_unicode() {
                let screen = match character {
                    '1' => Some(Screen::Home),
                    '2' => Some(Screen::Library),
                    '3' => Some(Screen::Search),
                    '4' => Some(Screen::Settings),
                    _ => None,
                };
                if let Some(screen) = screen {
                    if screen == Screen::Search {
                        bp.open_search();
                    } else if screen == Screen::Settings {
                        if bp.screen.get() != Screen::Settings {
                            bp.previous.set(bp.screen.get());
                            bp.show_screen(Screen::Settings);
                        }
                    } else {
                        bp.show_screen(screen);
                    }
                    return glib::Propagation::Stop;
                }
            }
            match key {
                gtk::gdk::Key::Escape => {
                    bp.back();
                    glib::Propagation::Stop
                }
                gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter => {
                    if editing {
                        glib::Propagation::Proceed
                    } else {
                        // Enter activates the focused button (cards, nav,
                        // sort, detail actions); non-button focus uses the
                        // section-specific action.
                        if let Some(focus) = gtk::prelude::RootExt::focus(&bp.ui.window)
                            && focus.is::<gtk::Button>()
                        {
                            focus.activate();
                        } else {
                            bp.confirm();
                        }
                        glib::Propagation::Stop
                    }
                }
                gtk::gdk::Key::f | gtk::gdk::Key::F if control => {
                    bp.open_search();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        let weak = Rc::downgrade(self);
        key.connect_key_released(move |_, key, _, _| {
            let Some(bp) = weak.upgrade() else {
                return;
            };
            let direction = match key {
                gtk::gdk::Key::Up => Direction::Up,
                gtk::gdk::Key::Down => Direction::Down,
                gtk::gdk::Key::Left => Direction::Left,
                gtk::gdk::Key::Right => Direction::Right,
                _ => return,
            };
            bp.key_held.borrow_mut().retain(|item| *item != direction);
            if !bp.navigation_held() {
                bp.home.navigation_released(&bp);
            }
        });
        self.root.add_controller(key);

        self.home.connect(self);
        self.browser.connect(self);
        self.detail.connect(self);
        self.settings.connect(self);
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active.get()
    }

    /// Replaces the text under the launch overlay spinner, for long preparation
    /// steps such as installing winetricks components.
    pub(crate) fn launch_status(self: &Rc<Self>, game_id: &str, message: &str) {
        if self.session_game.borrow().as_deref() == Some(game_id) {
            self.set_play_label(message);
        }
    }

    pub(crate) fn launch_game(self: &Rc<Self>, game_id: &str) {
        let Some(game) = self.ui.state.borrow().library.game(game_id).cloned() else {
            return;
        };
        if matches!(
            self.ui.game_status(game_id),
            GameStatus::Launching | GameStatus::Running | GameStatus::Stopping
        ) {
            return;
        }
        let store = matches!(game.launch_mode, LaunchMode::Steam | LaunchMode::Epic);
        *self.session_game.borrow_mut() = Some(game_id.to_string());
        self.session_running.set(false);
        self.session_hidden.set(false);
        self.session_store.set(store);
        self.session_pid.set(None);
        self.session_cancel_requested.set(false);
        self.session_started.set(Some(Instant::now()));
        let token = self.session_token.get() + 1;
        self.session_token.set(token);
        self.start_session_tick();
        self.schedule_session_timeout(token);
        self.set_play_label(i18n::tr(self.lang.get(), "bp_launching"));
        self.ui.launch_game(game_id);
    }

    pub(crate) fn launch_spawned(self: &Rc<Self>, game_id: &str, pid: Option<u32>) {
        if self.session_game.borrow().as_deref() != Some(game_id) {
            return;
        }
        self.session_pid.set(pid);
        if self.session_cancel_requested.replace(false) {
            if let Some(pid) = pid {
                kill_process_group(pid);
                self.ui.cancel_game_session(game_id);
            }
            self.clear_session();
            self.reset_play_labels();
        }
    }

    pub(crate) fn launch_failed(self: &Rc<Self>, game_id: &str) {
        if self.session_game.borrow().as_deref() == Some(game_id) {
            self.finish_session(game_id);
        }
    }

    /// Writes the launch state on the Play controls of the visible pages.
    fn set_play_label(self: &Rc<Self>, text: &str) {
        let Some(game_id) = self.session_game.borrow().clone() else {
            return;
        };
        if self.detail.current_id().as_deref() == Some(game_id.as_str()) {
            self.detail.set_play_status(text, false);
        }
        if self.home.showing(&game_id) {
            self.home.set_play_status(text, false);
        }
    }

    /// Restores the Play controls after the session ends.
    fn reset_play_labels(self: &Rc<Self>) {
        let lang = self.lang.get();
        let play = i18n::tr(lang, "bp_play");
        self.detail.set_play_status(play, true);
        self.home.set_play_status(play, true);
    }

    pub(crate) fn session_running(self: &Rc<Self>, game_id: &str) {
        if self.session_game.borrow().as_deref() == Some(game_id) {
            self.session_running.set(true);
            self.set_play_label(i18n::tr(self.lang.get(), "bp_running"));
        }
    }

    pub(crate) fn session_exited(self: &Rc<Self>, game_id: &str) {
        if self.session_game.borrow().as_deref() == Some(game_id) {
            self.finish_session(game_id);
        }
    }

    pub(crate) fn session_failed(self: &Rc<Self>, game_id: &str) {
        if self.session_game.borrow().as_deref() == Some(game_id) {
            self.finish_session(game_id);
        }
    }

    pub(crate) fn cancel_launch(self: &Rc<Self>) {
        let Some(game_id) = self.session_game.borrow().clone() else {
            return;
        };
        if self.session_hidden.get() {
            return;
        }
        // Store launches cannot be terminated safely: only dismiss the console
        // overlay and let the store client finish its work.
        if !self.session_store.get() {
            let Some(pid) = self.session_pid.get() else {
                // The launch thread is still preparing (winetricks, ensure
                // Steam). Kill the process as soon as launch_spawned reports
                // its pid instead of ignoring the request.
                self.session_cancel_requested.set(true);
                return;
            };
            kill_process_group(pid);
            self.ui.cancel_game_session(&game_id);
        }
        self.clear_session();
        self.reset_play_labels();
    }

    fn start_session_tick(self: &Rc<Self>) {
        self.stop_session_tick();
        let weak = Rc::downgrade(self);
        let token = self.session_token.get();
        let id = glib::timeout_add_local(Duration::from_millis(100), move || {
            let Some(bp) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if bp.session_token.get() != token
                || bp.session_game.borrow().is_none()
                || bp.session_hidden.get()
                || !bp.active.get()
            {
                return glib::ControlFlow::Break;
            }
            let elapsed = bp
                .session_started
                .get()
                .map(|at| at.elapsed())
                .unwrap_or_default();
            // Give the game the screen shortly after it is detected, or after
            // a couple of seconds anyway so a slow first window is not hidden
            // behind the fullscreen launcher. The launcher itself stays open.
            if elapsed >= Duration::from_millis(1800)
                && (bp.session_running.get() || elapsed >= Duration::from_secs(8))
            {
                bp.game_took_over();
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
        *self.session_tick.borrow_mut() = Some(id);
    }

    fn stop_session_tick(&self) {
        if let Some(id) = self.session_tick.borrow_mut().take() {
            id.remove();
        }
    }

    /// If a launch neither resolves nor fails within 30 s, restore the launcher
    /// instead of leaving the user without a window.
    fn schedule_session_timeout(self: &Rc<Self>, token: u64) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_secs(30), move || {
            let Some(bp) = weak.upgrade() else {
                return;
            };
            if bp.session_token.get() != token || bp.session_game.borrow().is_none() {
                return;
            }
            if bp.session_running.get() {
                return;
            }
            bp.abandon_session();
        });
    }

    /// The game is taking the screen: leave Big Picture fullscreen so the game
    /// window can come to the front, but keep the launcher mapped. Input is
    /// drained because the gamepad read is global and must not drive the
    /// launcher behind the game.
    fn game_took_over(self: &Rc<Self>) {
        if self.session_hidden.replace(true) {
            return;
        }
        self.stop_session_tick();
        self.stop_ticks();
        self.held.borrow_mut().clear();
        self.key_held.borrow_mut().clear();
        self.gamepads.drain();
        self.ui.pause_animations();
        // Leave fullscreen so the game window can take focus and cover the
        // launcher. The launcher itself stays mapped and open. The fullscreen
        // request is re-issued when the game ends.
        self.ui.window.unfullscreen();
    }

    /// The game ended: take the screen and the focus back. The launcher was
    /// never closed, so this only restores fullscreen and raises the window.
    fn restore_window(self: &Rc<Self>) {
        if self.active.get() {
            self.ui.window.fullscreen();
        }
        self.ui.window.set_visible(true);
        self.ui.window.present();
        // The window height can still be the old one (or zero) on the first
        // frame after a restore. Recompute the Detail cover once the surface
        // has been allocated again; otherwise it keeps the transient small
        // size computed while the launcher was hidden.
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(50), move || {
            if let Some(bp) = weak.upgrade()
                && bp.active.get()
                && bp.ui.window.width() > 0
            {
                bp.update_size(bp.ui.window.width());
            }
        });
        if self.active.get() {
            self.start_ticks();
            // Fullscreen can only be granted once the compositor gives the
            // launcher focus again; try once more after the game window has
            // released it.
            let weak = Rc::downgrade(self);
            glib::timeout_add_local_once(Duration::from_millis(350), move || {
                if let Some(bp) = weak.upgrade()
                    && bp.active.get()
                {
                    bp.ui.window.present();
                    bp.ui.window.fullscreen();
                    if bp.ui.window.width() > 0 {
                        bp.update_size(bp.ui.window.width());
                    }
                }
            });
        }
        self.ui.resume_animations();
        self.gamepads.drain();
    }

    fn finish_session(self: &Rc<Self>, game_id: &str) {
        if self.session_game.borrow().as_deref() != Some(game_id) {
            return;
        }
        let hidden = self.session_hidden.get();
        self.clear_session();
        if hidden {
            self.restore_window();
        }
        self.reset_play_labels();
        // Leave the user on the screen they launched from, with the same game
        // selected and focused, so retrying or browsing is immediate.
        self.home.set_selected_by_id(self, game_id);
        match self.screen.get() {
            Screen::Home => self.home.focus_selected(self),
            Screen::Detail => self.detail.show(self, game_id),
            Screen::Library | Screen::Search => {
                self.browser.set_selected_by_id(self, game_id);
                self.browser.focus_selected(self);
            }
            Screen::Settings => {}
        }
    }

    fn abandon_session(self: &Rc<Self>) {
        let Some(game_id) = self.session_game.borrow().clone() else {
            return;
        };
        let hidden = self.session_hidden.get();
        self.clear_session();
        if hidden {
            self.restore_window();
        }
        self.reset_play_labels();
        self.ui.status_service.notify(
            crate::status::StatusLevel::Error,
            i18n::tr(self.lang.get(), "bp_launch_slow"),
        );
        match self.screen.get() {
            Screen::Home => self.home.focus_selected(self),
            Screen::Detail => self.detail.show(self, &game_id),
            _ => {}
        }
    }

    fn clear_session(&self) {
        self.stop_session_tick();
        self.session_token.set(self.session_token.get() + 1);
        *self.session_game.borrow_mut() = None;
        self.session_running.set(false);
        self.session_hidden.set(false);
        self.session_store.set(false);
        self.session_pid.set(None);
        self.session_cancel_requested.set(false);
        self.session_started.set(None);
    }

    fn activate(self: &Rc<Self>) {
        let ui = self.ui.clone();
        self.was_fullscreen.set(ui.window.is_fullscreen());
        self.was_maximized.set(ui.window.is_maximized());
        // With --big-picture/Auto-start the window is not allocated yet, so
        // width/height are zero. Keep the default instead of restoring 1x1.
        let (width, height) = (ui.window.width(), ui.window.height());
        if width > 1 && height > 1 {
            self.restore_size.set((width, height));
        }
        let style = adw::StyleManager::default();
        self.color_scheme_before.set(style.color_scheme());
        style.set_color_scheme(adw::ColorScheme::ForceDark);
        self.active.set(true);
        // Cancel a pending desktop status expiry timer: Big Picture has no
        // status bar and must not keep a hidden UI wakeup alive.
        self.ui.refresh_status();
        // The pad reader runs while the desktop is visible too. Drop any
        // queued presses so re-entering does not activate random controls.
        self.gamepads.drain();
        self.ui.defer_desktop.set(true);
        // Only rebuild Home/Library when the library actually changed
        // while Big Picture was away; on a plain re-entry they are intact.
        let generation = ui.content_generation.get();
        let library_changed = generation != self.seen_generation.get();
        self.seen_generation.set(generation);
        self.lang.set(ui.lang());
        ui.pause_animations();
        ui.app_stack.set_visible_child_name("bp");
        // Show the page before asking for fullscreen. A pending fullscreen
        // configure can otherwise stall the first layout of the incoming page
        // on compositors that answer asynchronously.
        ui.window.fullscreen();
        self.update_size(ui.window.width());
        self.apply_visual_settings();
        if library_changed {
            self.home.mark_dirty();
            self.browser.mark_dirty();
        }
        self.show_screen(Screen::Home);
        self.update_clock();
        self.start_ticks();

        // Fullscreen changes the allocation after the compositor answers.
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(180), move || {
            if let Some(bp) = weak.upgrade()
                && bp.active.get()
            {
                bp.update_size(bp.ui.window.width());
            }
        });
        let cache = ui.state.borrow().dirs.backdrop_cache_dir();
        std::thread::Builder::new()
            .name("rogue-launcher-backdrop-prune".into())
            .spawn(move || backdrop::prune(&cache))
            .ok();
    }

    fn deactivate(self: &Rc<Self>) {
        if !self.active.replace(false) {
            return;
        }
        // Ctrl+B can leave Big Picture while the global search overlay is
        // open. Tear it down, otherwise it stays latched over the desktop and
        // re-entry starts with an insensitive content layer.
        if self.search_open.get() {
            self.search.hide();
            self.search_open.set(false);
            self.search_return.borrow_mut().take();
            self.topbar_return.set(None);
        }
        self.stop_ticks();
        self.held.borrow_mut().clear();
        self.key_held.borrow_mut().clear();
        // Drop the large artwork textures while the desktop is on screen: the
        // interface is re-entered through the normal selection path anyway.
        self.bg_cover.hide(0);
        self.clear_colors();
        // clear_colors queues a palette transition; stop whatever it (or a
        // still-running fade) started so nothing animates on the hidden page.
        stop_animation(&self.palette_animation);
        self.bg_hero.hide(0);
        self.home_blur.hide(0);
        self.home_blur_panel.set_opacity(0.0);
        self.home_scrim.set_opacity(0.0);
        self.settings_veil_fade.to(0.0, 0);
        self.detail_scrim_fade.to(0.0, 0);
        self.bg_hero_scrim.set_opacity(0.0);
        *self.bg_game.borrow_mut() = None;
        *self.hero_game.borrow_mut() = None;
        *self.home_blur_game.borrow_mut() = None;
        self.ui.app_stack.set_visible_child_name("desktop");
        self.ui.start_desktop_gamepad_watch();
        if !self.was_fullscreen.get() {
            // `unfullscreen()` alone leaves the window at the monitor size on
            // some compositors and the desktop comes back enlarged and
            // impossible to restore. Put back the exact previous state once
            // the fullscreen transition has settled.
            self.ui.window.unfullscreen();
            let window = self.ui.window.clone();
            let maximized = self.was_maximized.get();
            let (width, height) = self.restore_size.get();
            glib::timeout_add_local_once(Duration::from_millis(120), move || {
                if maximized {
                    window.maximize();
                } else {
                    window.unmaximize();
                    window.set_default_size(width, height);
                }
            });
        }
        adw::StyleManager::default().set_color_scheme(self.color_scheme_before.get());
        // The desktop was intentionally left unbuilt while Big Picture was
        // visible. Populate it on the next frame, once the desktop page has
        // painted, instead of blocking the fullscreen transition.
        self.ui.defer_desktop.set(false);
        // Paint whatever the desktop status model accumulated while hidden.
        self.ui.refresh_status();
        // Rebuild the desktop only if a rebuild was deferred while hidden;
        // otherwise its tiles/view are exactly as they were left.
        if self.ui.defer_rebuild_needed.get() {
            let ui = self.ui.clone();
            glib::timeout_add_local_once(Duration::from_millis(16), move || {
                ui.rebuild();
            });
        }
        self.ui.resume_animations();
    }

    fn start_ticks(self: &Rc<Self>) {
        self.stop_ticks();
        // Controller input is event driven: the reader threads wake the main
        // loop through a self-pipe, so an idle launcher has no input polling
        // timer at all. If the pipe could not be created, fall back to the
        // previous 33 ms poll.
        let weak = Rc::downgrade(self);
        match self.gamepads.watch(move || {
            let Some(bp) = weak.upgrade() else {
                return false;
            };
            if !bp.active.get() {
                return false;
            }
            bp.gamepads.clear_wakeup();
            bp.input_tick();
            true
        }) {
            Some(watch) => {
                *self.tick.borrow_mut() = Some(watch);
            }
            None => {
                let weak = Rc::downgrade(self);
                let id = glib::timeout_add_local(Duration::from_millis(33), move || {
                    let Some(bp) = weak.upgrade() else {
                        return glib::ControlFlow::Break;
                    };
                    if !bp.active.get() {
                        return glib::ControlFlow::Break;
                    }
                    bp.input_tick();
                    glib::ControlFlow::Continue
                });
                *self.input_timer.borrow_mut() = Some(id);
            }
        }

        // Clock: wake exactly once per minute instead of every 450 ms.
        self.schedule_clock();
        // Safety net far apart from idle: catches a missed content generation,
        // a monitor/resolution change that emits no window notification, and
        // refreshes game statuses changed outside the job channel.
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local(Duration::from_secs(60), move || {
            let Some(bp) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !bp.active.get() {
                return glib::ControlFlow::Break;
            }
            bp.slow_tick();
            glib::ControlFlow::Continue
        });
        *self.guard_tick.borrow_mut() = Some(id);
    }

    fn stop_ticks(self: &Rc<Self>) {
        // Dropping the watch removes the fd source.
        self.tick.borrow_mut().take();
        if let Some(id) = self.input_timer.borrow_mut().take() {
            id.remove();
        }
        if let Some(id) = self.slow_tick.borrow_mut().take() {
            id.remove();
        }
        if let Some(id) = self.guard_tick.borrow_mut().take() {
            id.remove();
        }
        if let Some(id) = self.repeat_source.borrow_mut().take() {
            id.remove();
        }
    }

    /// Schedules the clock update on the next minute boundary and repeats it
    /// every minute while Big Picture is active.
    fn schedule_clock(self: &Rc<Self>) {
        if let Some(id) = self.slow_tick.borrow_mut().take() {
            id.remove();
        }
        let now = glib::DateTime::now_local().ok();
        let delay = now
            .as_ref()
            .map(|now| {
                let seconds = now.second() as u64;
                let micros = now.microsecond() as u64;
                let remaining = (60 - seconds.min(59)) * 1000;
                Duration::from_millis(remaining.saturating_sub(micros / 1000).max(250))
            })
            .unwrap_or(Duration::from_secs(60));
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(delay, move || {
            let Some(bp) = weak.upgrade() else {
                return;
            };
            bp.slow_tick.borrow_mut().take();
            if !bp.active.get() {
                return;
            }
            bp.update_clock();
            bp.schedule_clock();
        });
        *self.slow_tick.borrow_mut() = Some(id);
    }

    /// Runs (or re-arms) the held-direction repeat. Only active while a
    /// direction is held, with the same 380 ms + 105 ms cadence as before.
    fn schedule_repeat(self: &Rc<Self>, delay: Duration) {
        if let Some(id) = self.repeat_source.borrow_mut().take() {
            id.remove();
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(delay, move || {
            let Some(bp) = weak.upgrade() else {
                return;
            };
            bp.repeat_source.borrow_mut().take();
            if !bp.active.get() {
                return;
            }
            let direction = bp.held.borrow().last().copied();
            let Some(direction) = direction else {
                return;
            };
            if bp.search_open.get() {
                bp.search.navigate(direction);
            } else {
                bp.navigate(direction);
            }
            bp.schedule_repeat(Duration::from_millis(105));
        });
        *self.repeat_source.borrow_mut() = Some(id);
    }

    fn input_tick(self: &Rc<Self>) {
        if self.session_hidden.get() {
            self.gamepads.drain();
            return;
        }
        for event in self.gamepads.poll() {
            self.handle_pad_event(event);
        }
    }

    fn handle_pad_event(self: &Rc<Self>, event: PadEvent) {
        if self.session_hidden.get() {
            return;
        }
        self.root.add_css_class("bp-controller-input");
        if self.search_open.get() {
            match event {
                PadEvent::Direction {
                    direction,
                    pressed: true,
                } => self.search.navigate(direction),
                PadEvent::Button {
                    button,
                    pressed: true,
                } => match button {
                    Button::South => self.search.confirm(),
                    Button::East | Button::Back => {
                        if !self.search.back() {
                            self.close_search();
                        }
                    }
                    Button::West => self.search.backspace(),
                    Button::North => self.search.space(),
                    Button::Start => self.search.go_to_results(),
                    _ => {}
                },
                _ => {}
            }
            return;
        }
        if self.session_game.borrow().is_some() {
            if let PadEvent::Button {
                button: Button::East | Button::Back,
                pressed: true,
            } = event
            {
                self.cancel_launch();
            }
            return;
        }
        match event {
            PadEvent::Connected { name } => {
                let mut controllers = self.controllers.borrow_mut();
                if !controllers.contains(&name) {
                    controllers.push(name);
                }
                drop(controllers);
                self.settings
                    .set_controller_status(&self.controller_status());
            }
            PadEvent::Disconnected { name } => {
                self.controllers.borrow_mut().retain(|item| item != &name);
                self.held.borrow_mut().clear();
                self.navigation_released();
                self.settings
                    .set_controller_status(&self.controller_status());
            }
            PadEvent::Direction { direction, pressed } => {
                if pressed {
                    let mut held = self.held.borrow_mut();
                    if !held.contains(&direction) {
                        held.push(direction);
                    }
                    drop(held);
                    self.schedule_repeat(Duration::from_millis(380));
                    self.navigate(direction);
                } else {
                    self.held.borrow_mut().retain(|item| *item != direction);
                    if self.held.borrow().is_empty()
                        && let Some(id) = self.repeat_source.borrow_mut().take()
                    {
                        id.remove();
                    }
                    self.navigation_released();
                }
            }
            PadEvent::Button { button, pressed } => {
                if !pressed {
                    return;
                }
                match button {
                    Button::South => self.confirm(),
                    Button::East | Button::Back => self.back(),
                    Button::North => self.open_search(),
                    Button::LeftBumper => self.cycle_section(-1),
                    Button::RightBumper => self.cycle_section(1),
                    Button::Start => self.toggle_settings(),
                    Button::West | Button::Guide | Button::LeftStick | Button::RightStick => {}
                }
            }
            PadEvent::Trigger { right, pressed } => {
                if pressed && self.screen.get() == Screen::Library {
                    self.browser.shift_filter(self, if right { 1 } else { -1 });
                }
            }
        }
    }

    /// True while a direction key, D-pad button or stick is still held.
    pub(crate) fn navigation_held(&self) -> bool {
        !self.held.borrow().is_empty() || !self.key_held.borrow().is_empty()
    }

    fn navigation_released(self: &Rc<Self>) {
        if !self.navigation_held() {
            self.home.navigation_released(self);
        }
    }

    fn navigate(self: &Rc<Self>, direction: Direction) {
        if let Some(index) = self.topbar_focus_index() {
            let total = self.topbar.widgets().len();
            match direction {
                Direction::Left => self.focus_topbar((index + total - 1) % total),
                Direction::Right => self.focus_topbar((index + 1) % total),
                Direction::Down => self.focus_content(),
                Direction::Up => {}
            }
            return;
        }
        match self.screen.get() {
            Screen::Home => self.home.navigate(self, direction),
            Screen::Library | Screen::Search => self.browser.navigate(self, direction),
            Screen::Detail => self.detail.navigate(self, direction),
            Screen::Settings => self.settings.navigate(self, direction),
        }
    }

    fn confirm(self: &Rc<Self>) {
        if self.search_open.get() {
            self.search.confirm();
            return;
        }
        if let Some(focus) = gtk::prelude::RootExt::focus(&self.ui.window)
            && focus.is::<gtk::Button>()
        {
            focus.activate();
            return;
        }
        match self.screen.get() {
            Screen::Home => {
                if let Some(id) = self.home.selected_id() {
                    self.open_detail(&id);
                }
            }
            Screen::Library | Screen::Search => {
                if let Some(id) = self.browser.selected_id() {
                    self.open_detail(&id);
                }
            }
            Screen::Detail => self.detail.activate_focused(self),
            Screen::Settings => self.settings.activate_focused(self),
        }
    }

    fn back(self: &Rc<Self>) {
        if self.search_open.get() {
            if !self.search.back() {
                self.close_search();
            }
            return;
        }
        if self.screen.get() == Screen::Settings && self.settings.back() {
            return;
        }
        if self.screen.get() == Screen::Detail
            && let Some(saved) = self.search_return.borrow_mut().take()
        {
            // Restore the opener screen underneath the overlay. Leaving the
            // stack on Detail made closing the restored search reveal a page
            // with no active nav section.
            let origin = self.detail_origin.get();
            if origin != Screen::Detail {
                self.show_screen(origin);
            }
            self.search.restore(&saved);
            self.search_open.set(true);
            return;
        }
        if self.topbar_focus_index().is_some() {
            self.focus_content();
            return;
        }
        if let Some(index) = self.topbar_return.take() {
            self.focus_topbar(index);
            return;
        }
        match self.screen.get() {
            Screen::Home => self.deactivate(),
            Screen::Library => self.show_screen(Screen::Home),
            Screen::Settings | Screen::Search => {
                let previous = self.previous.get();
                if previous == Screen::Detail {
                    // Settings opened from a game: go back to that game.
                    match self.detail.current_id() {
                        Some(id) => self.open_detail(&id),
                        None => self.show_screen(Screen::Home),
                    }
                } else if previous == self.screen.get() {
                    self.show_screen(Screen::Home);
                } else {
                    self.show_screen(previous);
                }
            }
            Screen::Detail => self.show_screen(self.detail_origin.get()),
        }
    }

    fn cycle_section(self: &Rc<Self>, delta: i32) {
        if self.screen.get() == Screen::Detail {
            return;
        }
        if self.screen.get() == Screen::Settings {
            self.settings.cycle_category(delta);
            return;
        }
        let sections = [Screen::Home, Screen::Library];
        let current = self.screen.get();
        let index = sections
            .iter()
            .position(|screen| *screen == current)
            .unwrap_or(0) as i32;
        let next = (index + delta).rem_euclid(sections.len() as i32) as usize;
        self.show_screen(sections[next]);
    }

    fn open_search(self: &Rc<Self>) {
        if self.search_open.get() {
            self.close_search();
            return;
        }
        self.previous.set(self.screen.get());
        self.topbar_return.set(self.topbar_focus_index());
        self.search_return.borrow_mut().take();
        self.search_open.set(true);
        self.search.show();
        self.update_nav();
    }

    fn close_search(self: &Rc<Self>) {
        if !self.search_open.get() {
            return;
        }
        self.search.hide();
        self.search_open.set(false);
        self.search_return.borrow_mut().take();
        self.topbar_return.set(None);
        self.update_nav();
        self.focus_topbar(2);
    }

    /// A confirmed result keeps the selection in both presentations and opens
    /// the detail page, the same action as activating a card in Home.
    pub(crate) fn open_search_result(self: &Rc<Self>, game_id: &str) {
        *self.search_return.borrow_mut() = Some(self.search.snapshot());
        self.search.hide();
        self.search_open.set(false);
        self.topbar_return.set(None);
        self.open_detail(game_id);
    }

    fn toggle_settings(self: &Rc<Self>) {
        if self.screen.get() == Screen::Settings {
            self.back();
        } else {
            self.topbar_return.set(self.topbar_focus_index());
            self.previous.set(self.screen.get());
            self.show_screen(Screen::Settings);
        }
    }

    fn open_detail(self: &Rc<Self>, game_id: &str) {
        if self.ui.state.borrow().library.game(game_id).is_none() {
            return;
        }
        // A game opened from search (or before the Home background settled)
        // never passed through card_focused, so request its hero/logo here.
        self.ensure_artwork(game_id);
        if self.screen.get() != Screen::Detail {
            // Entering Detail from Settings is a return trip: keep the screen
            // that originally opened the game.
            if self.screen.get() != Screen::Settings {
                self.detail_origin.set(self.screen.get());
            }
            self.previous.set(self.screen.get());
        }
        self.focus_zone.set(FocusZone::Content);
        self.content_focus.borrow_mut().take();
        self.detail.show(self, game_id);
        self.screen.set(Screen::Detail);
        self.stack.set_transition_type(if self.reduce_motion() {
            gtk::StackTransitionType::None
        } else {
            gtk::StackTransitionType::Crossfade
        });
        self.stack
            .set_visible_child_name(Screen::Detail.stack_name());
        self.update_home_layers();
        self.refresh_hero_for_selection();
        self.update_nav();
    }

    /// Starts a short window where focus-driven selection changes are ignored.
    /// GTK focuses the first focusable child of a page when the stack remaps
    /// it; without this, returning from Detail reset the selection to the first
    /// game before `focus_selected` could restore the real one.
    fn begin_selection_restore(self: &Rc<Self>) {
        let token = self.restore_token.get() + 1;
        self.restore_token.set(token);
        self.restoring.set(true);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(260), move || {
            if let Some(bp) = weak.upgrade()
                && bp.restore_token.get() == token
            {
                bp.restoring.set(false);
            }
        });
    }

    fn show_screen(self: &Rc<Self>, screen: Screen) {
        if screen == Screen::Detail {
            return;
        }
        // A search snapshot only belongs to the detail page it was opened
        // from. Leaving that page any other way (Home, Library, Settings)
        // must not make a later Back reopen an old search.
        if self.screen.get() == Screen::Detail {
            self.search_return.borrow_mut().take();
        }
        // A new screen always starts in its content; the top bar is only
        // entered explicitly with Up from the first content row.
        self.focus_zone.set(FocusZone::Content);
        self.content_focus.borrow_mut().take();
        if screen != Screen::Settings {
            self.topbar_return.set(None);
        }
        self.begin_selection_restore();
        let old = self.screen.get();
        self.screen.set(screen);
        let _ = old;
        self.stack
            .set_transition_type(gtk::StackTransitionType::Crossfade);
        if let Some(mode) = screen.browser_mode() {
            self.browser.set_mode(self, mode);
        }
        if screen == Screen::Home {
            self.home.ensure_built(self);
        }
        if screen == Screen::Settings {
            self.settings.refresh(self);
            self.settings
                .set_controller_status(&self.controller_status());
            self.apply_visual_settings();
        }
        self.stack.set_visible_child_name(screen.stack_name());
        self.update_home_layers();
        self.update_nav();
        if screen != Screen::Settings && screen != Screen::Detail {
            self.refresh_hero_for_selection();
        }
        // Settings always uses the neutral palette, even when a game is
        // selected elsewhere. Leaving it restores the selection's palette
        // through the same animated, debounced transition.
        if screen == Screen::Settings {
            self.clear_colors();
        } else if old == Screen::Settings {
            if let Some(id) = self.selected_game_id() {
                if let Some(palette) = self.palette_cache.borrow().get(&id).copied() {
                    self.queue_palette(palette);
                } else {
                    self.request_cover_colors(&id);
                }
            } else {
                self.queue_palette(Palette::default());
            }
        }
        if screen == Screen::Settings {
            self.clear_backdrop();
        } else if let Some(id) = self.selected_game_id() {
            self.request_backdrop(&id);
        } else {
            self.clear_backdrop();
            self.clear_colors();
        }
        match screen {
            Screen::Home => self.home.focus_selected(self),
            Screen::Library => self.browser.focus_selected(self),
            Screen::Search => self.browser.focus_results(self),
            Screen::Settings => self.settings.focus_first(),
            Screen::Detail => {}
        }
    }

    pub(crate) fn card_activated(self: &Rc<Self>, game_id: &str) {
        match self.screen.get() {
            Screen::Home => self.home.set_selected_by_id(self, game_id),
            Screen::Library | Screen::Search => self.browser.set_selected_by_id(self, game_id),
            _ => {}
        }
        self.open_detail(game_id);
    }

    pub(crate) fn card_focused(self: &Rc<Self>, game_id: &str) {
        // While a page is being remapped, GTK may focus its first card before
        // the real selection is restored. Ignore only that mismatched focus;
        // normal navigation updates the selection before grabbing focus.
        if self.restoring.get() {
            let selected = match self.screen.get() {
                Screen::Home => self.home.selected_id(),
                Screen::Library | Screen::Search => self.browser.selected_id(),
                _ => None,
            };
            if selected.as_deref() != Some(game_id) {
                return;
            }
        }
        match self.screen.get() {
            Screen::Home => {
                // The rail's own settle updates the cover, hero and title once
                // the selection stops; focus must not churn them.
                self.home.set_selected_by_id(self, game_id);
                return;
            }
            Screen::Library | Screen::Search => self.browser.set_selected_by_id(self, game_id),
            _ => return,
        }
        self.request_backdrop(game_id);
        self.ensure_artwork(game_id);
    }

    pub(crate) fn card_hover(self: &Rc<Self>, game_id: &str) {
        if self.screen.get() == Screen::Home {
            // Hover only previews the text panel, and only after a short beat;
            // the artwork follows the settled selection.
            self.home.hover_info(self, game_id);
            return;
        }
        self.request_backdrop(game_id);
        self.apply_cached_hero(game_id);
    }

    pub(crate) fn card_hover_end(self: &Rc<Self>) {
        if let Some(id) = self.selected_game_id() {
            if self.screen.get() == Screen::Home {
                self.home.end_hover_info(self);
                return;
            }
            self.request_backdrop(&id);
            self.apply_cached_hero(&id);
        }
    }

    pub(crate) fn lang(&self) -> Lang {
        self.lang.get()
    }

    pub(crate) fn reduce_motion(&self) -> bool {
        self.ui.state.borrow().settings.big_picture_reduce_motion
    }

    /// While global search is open the rest of Big Picture is inert: no
    /// pointer target, no focus, no hover-triggered artwork work.
    pub(crate) fn set_search_background_interactive(&self, interactive: bool) {
        self.content.set_sensitive(interactive);
        self.content.set_can_target(interactive);
    }

    /// Per-game palette lookup for the search overlay. No extraction here: the
    /// palette worker already cached it when the cover was prepared.
    pub(crate) fn cached_palette(&self, game_id: &str) -> Option<Palette> {
        self.palette_cache.borrow().get(game_id).copied()
    }

    fn topbar_focus_index(&self) -> Option<usize> {
        let focus = gtk::prelude::RootExt::focus(&self.ui.window)?;
        self.topbar
            .widgets()
            .iter()
            .position(|widget| focus == *widget || focus.is_ancestor(widget))
    }

    /// Called by the top-bar focus notification as well as by our own
    /// `grab_focus` calls; remember where to return when focus goes down.
    fn note_topbar_focus(&self, index: usize) {
        if self.focus_zone.get() != FocusZone::TopBar && self.topbar_focus_index().is_none() {
            // Controller entry: the focus event arrives after `grab_focus`,
            // so capture the content widget before that happens.
            let focus = gtk::prelude::RootExt::focus(&self.ui.window);
            *self.content_focus.borrow_mut() = focus
                .and_then(|widget| widget.downcast::<gtk::Widget>().ok())
                .map(|widget| widget.downgrade());
        }
        self.focus_zone.set(FocusZone::TopBar);
        self.topbar_index.set(index);
    }

    pub(crate) fn focus_topbar(&self, index: usize) {
        let widgets = self.topbar.widgets();
        let index = index.min(widgets.len().saturating_sub(1));
        self.note_topbar_focus(index);
        widgets[index].grab_focus();
    }

    /// Up from the first content row lands on the matching section pill.
    pub(crate) fn focus_topbar_from_content(&self) {
        let index = match self.screen.get() {
            Screen::Home | Screen::Detail | Screen::Settings => 0,
            Screen::Library | Screen::Search => 1,
        };
        self.focus_topbar(index);
    }

    pub(crate) fn focus_top_bar_from_browser(&self) {
        self.focus_topbar(1);
    }

    fn focus_selected_content(self: &Rc<Self>) {
        match self.screen.get() {
            Screen::Home => self.home.focus_selected(self),
            Screen::Library => self.browser.focus_selected(self),
            Screen::Search => self.browser.focus_results(self),
            Screen::Detail => self.detail.focus_play(),
            Screen::Settings => self.settings.focus_first(),
        }
    }

    /// Down from the top bar restores the exact widget we came from, or the
    /// screen's canonical selection when there is none.
    fn focus_content(self: &Rc<Self>) {
        self.focus_zone.set(FocusZone::Content);
        let saved = self
            .content_focus
            .borrow()
            .as_ref()
            .and_then(|weak| weak.upgrade());
        if let Some(widget) = saved
            && widget.is_visible()
        {
            widget.grab_focus();
        } else {
            self.focus_selected_content();
        }
        self.content_focus.borrow_mut().take();
    }

    fn update_nav(self: &Rc<Self>) {
        let screen = self.screen.get();
        self.topbar.home.set_active(screen == Screen::Home);
        self.topbar.library.set_active(screen == Screen::Library);
        self.topbar.search.set_active(self.search_open.get());
        self.topbar.settings.set_active(screen == Screen::Settings);
    }

    /// Called by `Ui::rebuild` while Big Picture is on screen. The visible
    /// page is refreshed immediately instead of polling the content generation
    /// from a periodic timer.
    pub(crate) fn content_changed(self: &Rc<Self>) {
        if !self.active.get() {
            return;
        }
        self.seen_generation.set(self.ui.content_generation.get());
        self.refresh_content();
    }

    pub(crate) fn refresh_content(self: &Rc<Self>) {
        let lang = self.ui.lang();
        self.lang.set(lang);
        self.home.mark_dirty();
        if self.screen.get() == Screen::Home {
            self.home.ensure_built(self);
            if !self.search_open.get() {
                self.home.focus_selected(self);
            }
        }
        if self.screen.get().browser_mode().is_some() {
            self.browser.refresh_items(self);
            // refresh_items unbinds and rebuilds every card. If the content
            // had focus, put it back on the selected card so the controller
            // does not look dead after a scan or library change.
            if self.focus_zone.get() == FocusZone::Content && !self.search_open.get() {
                self.browser.focus_selected(self);
            }
        } else {
            self.browser.mark_dirty();
        }
        if self.screen.get() == Screen::Detail {
            self.detail.refresh(self);
        }
        if self.screen.get() == Screen::Settings {
            self.settings.refresh(self);
        }
        self.update_nav();
        if let Some(id) = self.selected_game_id() {
            self.refresh_backdrop_for(&id);
            self.refresh_hero_for_selection();
        }
    }

    pub(crate) fn refresh_game(self: &Rc<Self>, game_id: &str) {
        self.home.refresh_game(self, game_id);
        self.browser.refresh_game(self, game_id);
        if self.screen.get() == Screen::Detail
            && self.detail.current_id().as_deref() == Some(game_id)
        {
            self.detail.refresh(self);
        }
        if self.bg_game.borrow().as_deref() == Some(game_id) {
            // Force a new backdrop when the cover of the selected game changed.
            *self.bg_game.borrow_mut() = None;
            self.request_backdrop(game_id);
        }
        if self.colors_game.borrow().as_deref() == Some(game_id) {
            *self.colors_game.borrow_mut() = None;
            self.request_cover_colors(game_id);
        }
    }

    fn slow_tick(self: &Rc<Self>) {
        self.update_clock();
        let generation = self.ui.content_generation.get();
        if generation != self.seen_generation.get() {
            self.seen_generation.set(generation);
            self.refresh_content();
        }
        let width = self.ui.window.width();
        if width > 0 && (width - self.last_width.get()).abs() > 120 {
            self.update_size(width);
        }
        self.home.update_statuses(self);
        self.browser.update_statuses(self);
        if self.screen.get() == Screen::Detail && !self.detail.update_status(self) {
            self.back();
        }
        self.settings
            .set_controller_status(&self.controller_status());
    }

    fn update_size(self: &Rc<Self>, width: i32) {
        self.update_background_size(width);
        // The Home anchor/hero padding follows the exact window width even when
        // the card grid metrics do not change.
        self.home.set_padding(self);
        // The Detail cover is capped by the viewport height, which can change
        // independently of the width-based metrics below.
        self.detail.layout_changed(self);
        if self.screen.get() == Screen::Settings {
            self.settings.layout_changed(self);
        }
        let size = BpSize::compute(width, self.ui.window.height());
        self.last_width.set(width);
        // One content axis for the top bar, Home, Library, Detail and Settings.
        // It follows the window width even when the card metrics do not change.
        apply_margins(
            &self.content,
            &self.home.page,
            self.topbar.root.upcast_ref(),
            &[
                self.browser.page.upcast_ref(),
                self.detail.page.upcast_ref(),
                self.settings.page.upcast_ref(),
            ],
            size.margin,
            home::content_padding(width).round() as i32,
        );
        // The grid reads the live window width itself: `BpSize` falls back to
        // 1920 when the window is still 0 at construction, so a size-only early
        // return used to skip the first real relayout and leave one 320 px
        // column inside a 1600 px page. This has its own change guard.
        self.browser.layout_changed(self);
        if size.grid_w == self.size.get().grid_w
            && size.home_w == self.size.get().home_w
            && size.margin == self.size.get().margin
        {
            return;
        }
        self.size.set(size);
        apply_tier(&self.root, size.tier);
        self.home.rebuild(self);
        self.detail.layout_changed(self);
    }

    fn update_background_size(self: &Rc<Self>, width: i32) {
        // GtkOverlay allocates the main child its natural size. Giving the
        // background layers the window size makes both the blurred art and the
        // dimming gradient fill the screen instead of appearing as a small
        // centred thumbnail.
        let width = width.max(1);
        let height = self.ui.window.height().max(1);
        let sized = vec![
            self.bg_base.clone().upcast::<gtk::Widget>(),
            self.bg_dim.clone().upcast::<gtk::Widget>(),
            self.bg_hero_scrim.clone().upcast::<gtk::Widget>(),
        ];
        for widget in sized {
            widget.set_size_request(width, height);
        }
        self.bg_cover.set_size_request(width, height);
        self.hero_fallback.set_size_request(width, height);
        self.bg_hero.set_size_request(width, height);
        // The frosted sheet covers the title/Play column. Scaling it with the
        // window keeps the composition intact from 720p to 4K.
        let panel_width = ((width as f64 * 0.56).round() as i32).clamp(440, 1400);
        self.home_blur_panel.set_size_request(panel_width, height);
        self.home_blur.set_size_request(panel_width, height);
        self.home_scrim.set_size_request(width, height);
        self.settings_veil.set_size_request(width, height);
        self.detail_scrim.set_size_request(width, height);
    }

    fn apply_visual_settings(self: &Rc<Self>) {
        let (reduce, dim, dynamic) = {
            let settings = self.ui.state.borrow();
            (
                settings.settings.big_picture_reduce_motion,
                settings.settings.big_picture_background_dim,
                settings.settings.big_picture_dynamic_background,
            )
        };
        if reduce {
            self.root.add_css_class("bp-reduce-motion");
            self.stack.set_transition_duration(0);
        } else {
            self.root.remove_css_class("bp-reduce-motion");
            self.stack.set_transition_duration(SCREEN_FADE_MS);
        }
        self.browser.set_motion(reduce);
        // The Library is a single flat surface, so the dim layer only darkens
        // the Home/Detail artwork.
        self.bg_dim.set_opacity(
            if matches!(self.screen.get(), Screen::Library | Screen::Search) {
                0.0
            } else {
                dim.clamp(0.0, 0.95)
            },
        );
        if !dynamic {
            *self.bg_game.borrow_mut() = None;
            self.clear_backdrop();
            self.hide_hero();
        } else if self.bg_hero.opacity() > 0.0 {
            self.hero_scrim_fade
                .to(dim.max(0.35), if reduce { 0 } else { 320 });
        }
        self.update_home_layers();
        if dynamic
            && self.screen.get() == Screen::Home
            && let Some(id) = self.home.selected_id()
        {
            self.request_home_blur(&id);
        }
    }

    fn selected_game_id(&self) -> Option<String> {
        match self.screen.get() {
            Screen::Home => self.home.selected_id(),
            Screen::Library | Screen::Search => self.browser.selected_id(),
            Screen::Detail => self.detail.current_id(),
            Screen::Settings => None,
        }
    }

    pub(crate) fn request_backdrop(self: &Rc<Self>, game_id: &str) {
        match self.screen.get() {
            Screen::Home => {
                self.request_cover_backdrop(game_id);
                self.request_cover_colors(game_id);
            }
            Screen::Library | Screen::Search => {
                self.clear_backdrop();
                self.request_cover_colors(game_id);
            }
            Screen::Detail => {
                // Detail has no gradient, but its GIOCA pill and secondary
                // actions still follow the selected game's palette.
                self.clear_backdrop();
                self.request_cover_colors(game_id);
            }
            Screen::Settings => {
                self.clear_backdrop();
                self.clear_colors();
            }
        }
    }

    /// Blurred cover behind the Home hero. Library and Detail never show it.
    fn request_cover_backdrop(&self, game_id: &str) {
        let dynamic = self
            .ui
            .state
            .borrow()
            .settings
            .big_picture_dynamic_background;
        if !dynamic {
            return;
        }
        if self.bg_game.borrow().as_deref() == Some(game_id) {
            return;
        }
        let Some(game) = self.ui.state.borrow().library.game(game_id).cloned() else {
            return;
        };
        let Some(path) = self.ui.cover_path_for_game(&game, false) else {
            *self.bg_game.borrow_mut() = Some(game_id.to_string());
            self.clear_backdrop();
            return;
        };
        *self.bg_game.borrow_mut() = Some(game_id.to_string());
        let generation = self.bg_generation.get() + 1;
        self.bg_generation.set(generation);
        self.backdrop_pool.request(game_id, generation, &path);
    }

    /// Library/Search backdrop and the dynamic palette. The palette is always
    /// requested; the flat gradient layers are only shown where needed.
    fn request_cover_colors(self: &Rc<Self>, game_id: &str) {
        let dynamic = self
            .ui
            .state
            .borrow()
            .settings
            .big_picture_dynamic_background;
        let needs_gradient =
            dynamic && matches!(self.screen.get(), Screen::Library | Screen::Search);
        let cached = self.palette_cache.borrow().get(game_id).copied();
        if let Some(palette) = cached {
            // A cached palette is complete (surface/primary containers
            // included). Re-requesting it on every hover decoded the cover
            // again and discarded the previous in-flight result.
            self.queue_palette(palette);
            *self.colors_game.borrow_mut() = Some(game_id.to_string());
            return;
        }
        if self.colors_game.borrow().as_deref() == Some(game_id) && !needs_gradient {
            return;
        }
        let Some(game) = self.ui.state.borrow().library.game(game_id).cloned() else {
            self.clear_colors();
            return;
        };
        let Some(path) = self.ui.cover_path_for_game(&game, false) else {
            self.clear_colors();
            return;
        };
        *self.colors_game.borrow_mut() = Some(game_id.to_string());
        // Debounce uncached decodes: fast D-pad steps in Library/Search
        // enqueue one decode per step otherwise. Cached palettes above
        // still apply immediately.
        *self.palette_pending.borrow_mut() = Some(game_id.to_string());
        if let Some(id) = self.palette_request_debounce.borrow_mut().take() {
            id.remove();
        }
        let weak = Rc::downgrade(self);
        let pending_id = game_id.to_string();
        let source = glib::timeout_add_local_once(Duration::from_millis(120), move || {
            let Some(bp) = weak.upgrade() else {
                return;
            };
            bp.palette_request_debounce.borrow_mut().take();
            if bp.palette_pending.borrow().as_deref() != Some(&pending_id)
                || bp.colors_game.borrow().as_deref() != Some(&pending_id)
            {
                return;
            }
            let generation = bp.colors_generation.get() + 1;
            bp.colors_generation.set(generation);
            bp.palette_pool.request(&pending_id, generation, &path);
        });
        *self.palette_request_debounce.borrow_mut() = Some(source);
    }

    /// Palette for a card focused in the global search.
    ///
    /// The search is opaque, so the palette only has to reach the overlay: it is
    /// cached for later reuse but never queued into the Home palette or the
    /// Library gradient underneath.
    pub(crate) fn request_search_palette(self: &Rc<Self>, game_id: &str) {
        if self.palette_cache.borrow().contains_key(game_id) {
            self.search.palette_arrived(game_id);
            return;
        }
        if self
            .search_palette_request
            .borrow()
            .as_ref()
            .is_some_and(|(id, _)| id == game_id)
        {
            return;
        }
        let Some(game) = self.ui.state.borrow().library.game(game_id).cloned() else {
            return;
        };
        let Some(path) = self.ui.cover_path_for_game(&game, false) else {
            return;
        };
        let generation = self.search_palette_generation.get() + 1;
        self.search_palette_generation.set(generation);
        *self.search_palette_request.borrow_mut() = Some((game_id.to_string(), generation));
        self.search_palette_pool.request(game_id, generation, &path);
    }

    pub(crate) fn apply_cover_colors(
        self: &Rc<Self>,
        game_id: &str,
        generation: u64,
        palette: Option<Palette>,
    ) {
        // A search-only request: cache the palette and hand it to the overlay,
        // leaving the Home palette and the gradient layers untouched.
        let search_hit = self
            .search_palette_request
            .borrow()
            .as_ref()
            .is_some_and(|(id, request)| id == game_id && *request == generation);
        if search_hit {
            self.search_palette_request.borrow_mut().take();
            self.palette_cache
                .borrow_mut()
                .insert(game_id.to_string(), palette.unwrap_or_default());
            self.search.palette_arrived(game_id);
            return;
        }
        if generation != self.colors_generation.get()
            || self.colors_game.borrow().as_deref() != Some(game_id)
        {
            return;
        }
        let palette = palette.unwrap_or_default();
        self.palette_cache
            .borrow_mut()
            .insert(game_id.to_string(), palette);
        self.queue_palette(palette);
        if self.hero_fallback_game.borrow().as_deref() == Some(game_id) {
            self.set_hero_fallback_css(palette);
        }
    }

    fn queue_palette(self: &Rc<Self>, palette: Palette) {
        let token = self.palette_token.get() + 1;
        self.palette_token.set(token);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(90), move || {
            let Some(bp) = weak.upgrade() else {
                return;
            };
            if bp.palette_token.get() != token {
                return;
            }
            bp.transition_palette(palette);
        });
    }

    fn transition_palette(self: &Rc<Self>, target: Palette) {
        if target == self.palette.get() {
            return;
        }
        if !self.active.get() {
            // Debounced requests can land after deactivation: apply the
            // final palette directly instead of animating a hidden page.
            self.palette.set(target);
            self.palette_provider.load_from_string(&target.to_css());
            return;
        }
        stop_animation(&self.palette_animation);
        let reduce = self.ui.state.borrow().settings.big_picture_reduce_motion;
        if reduce {
            self.palette.set(target);
            self.palette_provider.load_from_string(&target.to_css());
            self.detail.update_spotlight(self);
            return;
        }
        let from = self.palette.get();
        let provider = self.palette_provider.clone();
        let weak = Rc::downgrade(self);
        // Quantize to ~12 steps: re-parsing the CSS provider on every one of
        // the ~16 animation frames is wasted style work for a 260 ms fade.
        let step_cell = Rc::new(Cell::new(-1i32));
        let target_animation = adw::CallbackAnimationTarget::new(move |value| {
            let step = (value * 12.0).round() as i32;
            if step == step_cell.get() && value < 1.0 {
                return;
            }
            step_cell.set(step);
            let Some(bp) = weak.upgrade() else {
                return;
            };
            let palette = from.lerp(target, value);
            bp.palette.set(palette);
            bp.detail.update_spotlight(&bp);
            provider.load_from_string(&palette.to_css());
        });
        let animation = adw::TimedAnimation::new(&self.root, 0.0, 1.0, 260, target_animation);
        animation.play();
        *self.palette_animation.borrow_mut() = Some(animation);
    }

    fn clear_colors(self: &Rc<Self>) {
        self.colors_generation.set(self.colors_generation.get() + 1);
        *self.colors_game.borrow_mut() = None;
        self.palette_pending.borrow_mut().take();
        if let Some(id) = self.palette_request_debounce.borrow_mut().take() {
            id.remove();
        }
        self.queue_palette(Palette::default());
    }

    pub(crate) fn preview_game(self: &Rc<Self>, game_id: &str) {
        self.request_backdrop(game_id);
        match self.screen.get() {
            Screen::Home => {}
            Screen::Library | Screen::Search => {
                self.hide_hero();
                self.update_home_layers();
            }
            Screen::Detail => {
                // Keep the game palette for GIOCA and the secondary actions.
                self.apply_cached_hero(game_id);
            }
            Screen::Settings => {
                self.clear_backdrop();
                self.clear_colors();
                self.hide_hero();
            }
        }
    }

    /// Returns to the neutral gradient when the current list has no games.
    pub(crate) fn clear_background(self: &Rc<Self>) {
        *self.bg_game.borrow_mut() = None;
        self.clear_backdrop();
        self.clear_colors();
        self.hide_hero();
    }

    /// Recomputes the backdrop for the current selection. Used when the
    /// dynamic-background switch is turned back on.
    pub(crate) fn refresh_background(self: &Rc<Self>) {
        *self.bg_game.borrow_mut() = None;
        if let Some(id) = self.selected_game_id() {
            self.request_backdrop(&id);
        } else {
            self.clear_backdrop();
        }
    }

    pub(crate) fn asset_paths(&self, game_id: &str) -> ArtworkPaths {
        // Paths are existence-filtered when stored (startup load and
        // `apply_artwork`), so no re-stat per lookup: this runs per game on
        // the Home rebuild path.
        self.artwork
            .borrow()
            .get(game_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Fetches the hero/logo/icon for a game if they are not cached yet.
    pub(crate) fn ensure_artwork(self: &Rc<Self>, game_id: &str) {
        let (game, key) = {
            let state = self.ui.state.borrow();
            let Some(game) = state.library.game(game_id).cloned() else {
                return;
            };
            (game, state.settings.sgdb_key())
        };
        self.apply_cached_hero(game_id);
        let paths = self.asset_paths(game_id);
        if paths.hero.is_some() && paths.logo.is_some() && paths.icon.is_some() {
            return;
        }
        // Steam is keyless: keep fetching even when no SteamGridDB key is
        // configured, so a newly imported game still gets its hero and logo.
        let key = key.unwrap_or_default();
        if !self
            .artwork_requested
            .borrow_mut()
            .insert(game_id.to_string())
        {
            return;
        }
        self.artwork_fetcher.request(&game, &key);
        // A request can be coalesced away while the user scrolls. Release the
        // per-game guard after a short delay so selecting it again retries.
        let weak = Rc::downgrade(self);
        let id = game_id.to_string();
        glib::timeout_add_local_once(Duration::from_secs(20), move || {
            if let Some(bp) = weak.upgrade() {
                bp.artwork_requested.borrow_mut().remove(&id);
            }
        });
    }

    pub(crate) fn apply_artwork(
        self: &Rc<Self>,
        game_id: &str,
        paths: ArtworkPaths,
        error: Option<String>,
    ) {
        if let Some(error) = error {
            tracing::debug!("artwork for {game_id}: {error}");
        }
        self.artwork_requested.borrow_mut().remove(game_id);
        let paths = paths.existing();
        if paths.is_empty() {
            self.artwork.borrow_mut().remove(game_id);
        } else {
            self.artwork
                .borrow_mut()
                .insert(game_id.to_string(), paths.clone());
        }
        self.home.apply_artwork(self, game_id, &paths);
        self.detail.apply_artwork(self, game_id, &paths);
        if self.current_presented_game().as_deref() == Some(game_id)
            && matches!(self.screen.get(), Screen::Home | Screen::Detail)
        {
            let reduce = self.ui.state.borrow().settings.big_picture_reduce_motion;
            self.apply_hero(game_id, paths.hero.as_deref(), reduce);
        }
    }

    fn current_presented_game(&self) -> Option<String> {
        match self.screen.get() {
            Screen::Home => self.home.background_game_id(),
            _ => self.selected_game_id(),
        }
    }

    pub(crate) fn refresh_hero_for_selection(self: &Rc<Self>) {
        if !matches!(self.screen.get(), Screen::Home | Screen::Detail) {
            self.hide_hero();
            return;
        }
        let dynamic = self
            .ui
            .state
            .borrow()
            .settings
            .big_picture_dynamic_background;
        if !dynamic {
            self.hide_hero();
            return;
        }
        let Some(id) = self.selected_game_id() else {
            self.hide_hero();
            return;
        };
        self.apply_cached_hero(&id);
    }

    pub(crate) fn apply_cached_hero(self: &Rc<Self>, game_id: &str) {
        let (dynamic, dim, reduce) = {
            let state = self.ui.state.borrow();
            (
                state.settings.big_picture_dynamic_background,
                state.settings.big_picture_background_dim.clamp(0.0, 0.95),
                state.settings.big_picture_reduce_motion,
            )
        };
        if !matches!(self.screen.get(), Screen::Home | Screen::Detail) || !dynamic {
            self.hide_hero();
            return;
        }
        if self.hero_game.borrow().as_deref() == Some(game_id) && self.bg_hero.opacity() > 0.0 {
            self.hero_scrim_fade
                .to(dim.max(0.35), if reduce { 0 } else { HERO_FADE_MS });
            self.request_home_blur(game_id);
            return;
        }
        let paths = self.asset_paths(game_id);
        self.apply_hero(game_id, paths.hero.as_deref(), reduce);
    }

    /// Keeps the frosted Home sheet in sync with the visible screen: only Home
    /// and Detail have it, and only when the dynamic background is enabled.
    fn update_home_layers(&self) {
        // The left glass sheet is shared by Home and the game detail screen:
        // both put text over the hero, and the blurred copy keeps the clear
        // logo readable. Library/Settings keep the sharp artwork only.
        let show = matches!(self.screen.get(), Screen::Home | Screen::Detail);
        let (dynamic, reduce) = {
            let state = self.ui.state.borrow();
            (
                state.settings.big_picture_dynamic_background,
                state.settings.big_picture_reduce_motion,
            )
        };
        let duration = if reduce { 0 } else { HOME_FADE_MS };
        // The dim darkens artwork only: the Library/Search page is a single
        // flat palette surface, so a dimmed gradient would make its edges and
        // the grid fades disagree.
        let dim = self.ui.state.borrow().settings.big_picture_background_dim;
        self.bg_dim.set_opacity(
            if matches!(self.screen.get(), Screen::Library | Screen::Search) {
                0.0
            } else {
                dim.clamp(0.0, 0.95)
            },
        );
        // Fade instead of toggling visibility, so the left column never pops
        // when the user moves between Home/Detail and the library.
        self.home_scrim_fade
            .to(if show { 1.0 } else { 0.0 }, duration);
        self.home_panel_fade
            .to(if show && dynamic { 1.0 } else { 0.0 }, duration);
        // Settings hides the game artwork completely: its page is inset on the
        // content axis, so the opaque ground must be a full-window layer behind
        // both the top bar and the page margins.
        self.settings_veil_fade.to(
            if self.screen.get() == Screen::Settings {
                1.0
            } else {
                0.0
            },
            if reduce { 0 } else { PAGE_VEIL_FADE_MS },
        );
        // Detail darkens the artwork across the whole screen, not only inside
        // the inset page (which would leave bright strips at the margins).
        self.detail_scrim_fade.to(
            if self.screen.get() == Screen::Detail {
                1.0
            } else {
                0.0
            },
            if reduce { 0 } else { PAGE_VEIL_FADE_MS },
        );
    }

    /// Requests a heavily blurred copy of the hero for the left glass sheet.
    /// The worker is coalescing, so moving quickly across the strip only builds
    /// the last visible game.
    fn request_home_blur(&self, game_id: &str) {
        let (show, dynamic) = {
            let state = self.ui.state.borrow();
            (
                matches!(self.screen.get(), Screen::Home | Screen::Detail),
                state.settings.big_picture_dynamic_background,
            )
        };
        if !show || !dynamic {
            return;
        }
        if self.home_blur_game.borrow().as_deref() == Some(game_id) {
            // Already displayed or already being prepared: a second request
            // would only invalidate the in-flight generation.
            return;
        }
        // Never keep the previous game's blurred sheet under the new hero
        // while its own blur is still being prepared: that is exactly the
        // "two backgrounds mixed together" artifact.
        self.home_blur.reset();
        let paths = self.asset_paths(game_id);
        let Some(hero) = paths.hero else {
            // The new game has no hero: the previous game's blurred sheet must
            // never stay on screen next to unrelated artwork.
            *self.home_blur_game.borrow_mut() = None;
            self.home_blur_generation
                .set(self.home_blur_generation.get() + 1);
            self.home_blur.reset();
            return;
        };
        *self.home_blur_game.borrow_mut() = Some(game_id.to_string());
        let generation = self.home_blur_generation.get() + 1;
        self.home_blur_generation.set(generation);
        self.home_blur_pool.request(game_id, generation, &hero);
    }

    pub(crate) fn apply_home_blur(
        self: &Rc<Self>,
        game_id: &str,
        generation: u64,
        path: Option<PathBuf>,
    ) {
        if generation != self.home_blur_generation.get()
            || self.home_blur_game.borrow().as_deref() != Some(game_id)
        {
            return;
        }
        let Some(path) = path else {
            // Let a later selection retry the sheet instead of caching the
            // failure forever.
            *self.home_blur_game.borrow_mut() = None;
            return;
        };
        let reduce = self.ui.state.borrow().settings.big_picture_reduce_motion;
        self.home_blur
            .show(&path, if reduce { 0 } else { HOME_FADE_MS });
    }

    fn apply_hero(self: &Rc<Self>, game_id: &str, path: Option<&std::path::Path>, reduce: bool) {
        let Some(path) = path else {
            self.show_hero_fallback(game_id, reduce);
            return;
        };
        self.stop_hero_fallback(reduce);
        *self.hero_game.borrow_mut() = Some(game_id.to_string());
        self.bg_hero
            .show(path, if reduce { 0 } else { HERO_FADE_MS });
        let dim = self
            .ui
            .state
            .borrow()
            .settings
            .big_picture_background_dim
            .clamp(0.0, 0.95);
        self.hero_scrim_fade
            .to(dim.max(0.35), if reduce { 0 } else { HERO_FADE_MS });
        self.request_home_blur(game_id);
    }

    /// No hero artwork from SteamGridDB: instead of stretching the cover, the
    /// page gets a muted Material You gradient built from two cover colours.
    fn show_hero_fallback(self: &Rc<Self>, game_id: &str, reduce: bool) {
        self.hide_hero_art(reduce);
        *self.hero_fallback_game.borrow_mut() = Some(game_id.to_string());
        match self.cached_palette(game_id) {
            Some(palette) => self.set_hero_fallback_css(palette),
            None => {
                // Neutral Material You tones until the worker extracts the
                // cover palette; `apply_cover_colors` refreshes them.
                self.set_hero_fallback_css(Palette::default());
                self.request_cover_colors(game_id);
            }
        }
        let duration = if reduce { 0 } else { HERO_FADE_MS };
        self.hero_fallback_fade.to(1.0, duration);
    }

    fn set_hero_fallback_css(&self, palette: Palette) {
        // Two muted cover tones at 45°, the same Material You roles used by
        // the rest of the interface: the dark page tone under the title side,
        // the low-chroma container tone towards the artwork side.
        let (a, b) = (palette.bg, palette.primary_container);
        self.hero_fallback_provider.load_from_string(&format!(
            ".bp-hero-fallback {{ background-image: linear-gradient(45deg, #{a:06x} 0%, #{b:06x} 100%); }}"
        ));
    }

    fn stop_hero_fallback(&self, reduce: bool) {
        *self.hero_fallback_game.borrow_mut() = None;
        let duration = if reduce { 0 } else { HERO_FADE_MS };
        self.hero_fallback_fade.to(0.0, duration);
    }

    /// Hides the hero artwork and its glass sheet, leaving the fallback alone.
    fn hide_hero_art(&self, reduce: bool) {
        *self.hero_game.borrow_mut() = None;
        let duration = if reduce { 0 } else { HERO_FADE_MS };
        self.bg_hero.hide(duration);
        self.hero_scrim_fade.to(0.0, duration);
        // The glass sheet is derived from the hero, so it leaves with it.
        self.home_blur_generation
            .set(self.home_blur_generation.get() + 1);
        *self.home_blur_game.borrow_mut() = None;
        self.home_blur.hide(duration);
    }

    fn hide_hero(self: &Rc<Self>) {
        let reduce = self.ui.state.borrow().settings.big_picture_reduce_motion;
        self.hide_hero_art(reduce);
        self.stop_hero_fallback(reduce);
    }

    fn clear_backdrop(&self) {
        self.bg_generation.set(self.bg_generation.get() + 1);
        let reduce = self.ui.state.borrow().settings.big_picture_reduce_motion;
        self.bg_cover
            .hide(if reduce { 0 } else { BACKGROUND_FADE_MS });
    }

    /// Drops an in-flight cover backdrop request without hiding what is
    /// already on screen. Called when the Home selection starts moving again.
    pub(crate) fn cancel_pending_backdrop(&self) {
        self.bg_generation.set(self.bg_generation.get() + 1);
        // The in-flight result will be dropped by its generation check, so
        // the per-game guard must be released too: returning to this game
        // (A→B→A within the settle window) has to be able to re-request.
        *self.bg_game.borrow_mut() = None;
    }

    pub(crate) fn apply_backdrop(
        self: &Rc<Self>,
        game_id: &str,
        generation: u64,
        path: Option<PathBuf>,
    ) {
        if generation != self.bg_generation.get()
            || self.bg_game.borrow().as_deref() != Some(game_id)
        {
            return;
        }
        match path {
            Some(path) => {
                let reduce = self.ui.state.borrow().settings.big_picture_reduce_motion;
                self.bg_cover
                    .show(&path, if reduce { 0 } else { BACKGROUND_FADE_MS });
            }
            None => {
                // Release the guard so staying on this game can retry once
                // a cover/backdrop becomes available (`refresh_backdrop_for`
                // also clears it, but a plain re-selection must not wedge).
                *self.bg_game.borrow_mut() = None;
                self.clear_backdrop();
            }
        }
    }

    fn refresh_backdrop_for(self: &Rc<Self>, game_id: &str) {
        if self.bg_game.borrow().as_deref() == Some(game_id) {
            *self.bg_game.borrow_mut() = None;
            self.request_backdrop(game_id);
        }
    }

    pub(crate) fn controller_status(&self) -> String {
        let controllers = self.controllers.borrow();
        match controllers.as_slice() {
            [] => i18n::tr(self.lang.get(), "bp_no_controller").to_string(),
            [name] => format!(
                "{name} · {}",
                i18n::tr(self.lang.get(), "bp_controller_connected")
            ),
            names => format!(
                "{name} +{}",
                names.len() - 1,
                name = names.first().map(String::as_str).unwrap_or("")
            ),
        }
    }

    fn update_clock(self: &Rc<Self>) {
        let Ok(now) = glib::DateTime::now_local() else {
            return;
        };
        let Ok(text) = now.format("%H:%M") else {
            return;
        };
        if self.topbar.clock.label().as_str() != text.as_str() {
            self.topbar.clock.set_label(&text);
        }
    }

    fn text_input_focused(&self) -> bool {
        gtk::prelude::RootExt::focus(&self.ui.window)
            .is_some_and(|widget| widget.downcast_ref::<gtk::Text>().is_some())
    }
}

/// Formats a unix timestamp using the same locale convention as the rest of the
/// app, without adding a date-time dependency.
pub(crate) fn format_timestamp(unix: i64, lang: Lang) -> Option<String> {
    if unix <= 0 {
        return None;
    }
    let date = glib::DateTime::from_unix_local(unix).ok()?;
    let format = match lang {
        Lang::It => "%d/%m/%Y",
        Lang::En => "%Y-%m-%d",
    };
    date.format(format).ok().map(|value| value.to_string())
}

fn build_topbar(lang: Lang) -> TopBar {
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .valign(gtk::Align::Center)
        .css_classes(["bp-topbar"])
        .build();

    let nav_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .valign(gtk::Align::Center)
        .css_classes(["bp-nav"])
        .build();
    let home = nav_button(i18n::tr(lang, "bp_home"));
    home.set_tooltip_text(Some(i18n::tr(lang, "bp_home")));
    home.set_valign(gtk::Align::Center);
    home.set_size_request(-1, TOPBAR_CONTROL_HEIGHT);
    let library = nav_button(i18n::tr(lang, "bp_library"));
    library.set_tooltip_text(Some(i18n::tr(lang, "bp_library")));
    library.set_valign(gtk::Align::Center);
    library.set_size_request(-1, TOPBAR_CONTROL_HEIGHT);
    nav_box.append(&home);
    nav_box.append(&library);
    root.append(&nav_box);
    let spacer = gtk::Box::builder().hexpand(true).build();
    root.append(&spacer);

    let search = gtk::ToggleButton::builder()
        .child(&topbar_icon("system-search-symbolic"))
        .tooltip_text(i18n::tr(lang, "bp_search"))
        .css_classes(["circular", "bp-icon-button"])
        .valign(gtk::Align::Center)
        .halign(gtk::Align::Center)
        .build();
    search.set_size_request(TOPBAR_CONTROL_HEIGHT, TOPBAR_CONTROL_HEIGHT);
    root.append(&search);
    let settings = gtk::ToggleButton::builder()
        .child(&topbar_icon("emblem-system-symbolic"))
        .tooltip_text(i18n::tr(lang, "bp_settings"))
        .css_classes(["circular", "bp-icon-button"])
        .valign(gtk::Align::Center)
        .halign(gtk::Align::Center)
        .build();
    settings.set_size_request(TOPBAR_CONTROL_HEIGHT, TOPBAR_CONTROL_HEIGHT);
    root.append(&settings);

    let exit = gtk::Button::builder()
        .child(&topbar_icon("application-exit-symbolic"))
        .tooltip_text(i18n::tr(lang, "exit_big_picture"))
        .css_classes(["circular", "bp-icon-button"])
        .valign(gtk::Align::Center)
        .halign(gtk::Align::Center)
        .build();
    exit.set_size_request(TOPBAR_CONTROL_HEIGHT, TOPBAR_CONTROL_HEIGHT);
    root.append(&exit);

    let clock = gtk::Label::builder()
        .label("")
        .xalign(1.0)
        .valign(gtk::Align::Center)
        .css_classes(["bp-clock"])
        .build();
    clock.set_size_request(-1, TOPBAR_CONTROL_HEIGHT);
    root.append(&clock);

    TopBar {
        root,
        home,
        library,
        search,
        settings,
        clock,
        exit,
    }
}

/// Fixed-size icon so the top-bar buttons stay square and centred.
fn topbar_icon(icon: &str) -> gtk::Image {
    gtk::Image::builder()
        .icon_name(icon)
        .pixel_size(TOPBAR_ICON_SIZE)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .hexpand(false)
        .vexpand(false)
        .build()
}

fn nav_button(label: &str) -> gtk::ToggleButton {
    gtk::ToggleButton::builder()
        .label(label)
        .css_classes(["bp-nav-button"])
        .build()
}

/// Keeps the vertical frame margins on the whole interface, but not the
/// horizontal ones: Big Picture pages manage their own left/right padding so the
/// Dominant hero action and compact secondary actions. CSS mirrors these
/// values; GTK size requests use the same constants.
pub(crate) const HERO_PLAY_HEIGHT: i32 = 64;
pub(crate) const HERO_SECONDARY_HEIGHT: i32 = 52;
/// Full-window veil on Detail plus a local spotlight behind the cover. Dark
/// enough to make the hero read first, light enough to keep the artwork
/// recognisable: their combined strength stays ~0.65. The CSS
/// `.bp-detail-scrim` rule mirrors this value.
pub(crate) const DETAIL_SCRIM_ALPHA: f64 = 0.45;
pub(crate) const DETAIL_SPOTLIGHT_MIN: f64 = 0.20;
pub(crate) const DETAIL_SPOTLIGHT_BASE: f64 = 0.32;
pub(crate) const DETAIL_SPOTLIGHT_MAX: f64 = 0.45;
/// In informational hero chips: fixed height and constant wrap gap.
pub(crate) const HERO_CHIP_HEIGHT: i32 = 28;
pub(crate) const HERO_CHIP_GAP: i32 = 8;

/// Extra room around focusable rows so an outline (2 px + 2 px offset) and a
/// 1.05 scale on a ~240 px cover never touch a scroller's viewport edge.
pub(crate) const FOCUS_BLEED: i32 = 16;

/// Gives a scrolling row bleed space without moving its first child: the
/// scroller grows into the parent margin and the inner box pads the content.
pub(crate) fn apply_focus_bleed(scroller: &gtk::ScrolledWindow, child: &gtk::Widget) {
    scroller.set_margin_start(-FOCUS_BLEED);
    scroller.set_margin_end(-FOCUS_BLEED);
    child.set_margin_start(FOCUS_BLEED);
    child.set_margin_end(FOCUS_BLEED);
    child.set_margin_top(FOCUS_BLEED);
    child.set_margin_bottom(FOCUS_BLEED);
}

/// Home rail can span the full window and show cards to the left of the anchor.
///
/// The horizontal gutter is the same `content_padding` used by the Home rail,
/// so the top bar, the Home hero, the library grid and every other page share
/// one symmetric content axis.
fn apply_margins(
    content: &gtk::Box,
    home: &gtk::Overlay,
    topbar: &gtk::Widget,
    pages: &[&gtk::Widget],
    margin: i32,
    inset: i32,
) {
    content.set_margin_top((margin as f64 * 0.6).round() as i32);
    content.set_margin_bottom((margin as f64 * 0.5).round() as i32);
    content.set_margin_start(0);
    content.set_margin_end(0);
    // The top bar's CSS padding is the focus bleed. Pull the box out by that
    // amount so the visible pill edges (not the box edge) sit on the shared
    // content axis and the focus ring has room outside them.
    let topbar_inset = (inset - FOCUS_BLEED).max(0);
    topbar.set_margin_start(topbar_inset);
    topbar.set_margin_end(topbar_inset);
    for page in pages {
        page.set_margin_start(inset);
        page.set_margin_end(inset);
    }
    // The Home page is deliberately full-bleed: its rail anchors and hero
    // padding are applied inside the page with `content_padding`.
    home.set_margin_start(0);
    home.set_margin_end(0);
}

fn apply_tier(root: &gtk::Overlay, tier: u8) {
    for level in 1..=3 {
        root.remove_css_class(&format!("bp-tier-{level}"));
    }
    root.add_css_class(&format!("bp-tier-{tier}"));
}

fn upgrade<F: FnOnce(&Rc<BigPicture>)>(weak: &std::rc::Weak<BigPicture>, f: F) {
    if let Some(bp) = weak.upgrade() {
        f(&bp);
    }
}

/// Terminates a direct launch and its Proton/Wine children. Only used for
/// non-store launches, which are spawned as their own process group.
fn kill_process_group(pid: u32) {
    if pid == 0 {
        return;
    }
    // SAFETY: kill(2) only reads the integer arguments; the negative pid targets
    // the process group created by `LaunchPlan::spawn` and does not touch memory.
    let result = unsafe { libc::kill(-(pid as i32), libc::SIGTERM) };
    if result != 0 {
        tracing::warn!(
            "could not terminate launch group {pid}: {}",
            std::io::Error::last_os_error()
        );
    }
}

fn install_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("bigpicture.css"));
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
        );
    }
}
