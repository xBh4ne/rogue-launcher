// SPDX-License-Identifier: GPL-3.0-or-later

//! PS5-inspired home screen: a horizontal icon rail, a large contextual hero,
//! the SteamGridDB title logo and the primary Play action.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;

use rogue_launcher_core::artwork::ArtworkPaths;
use rogue_launcher_core::i18n::{self, Lang};
use rogue_launcher_core::model::Game;

use crate::gamepad::Direction;

use super::cards::{ICON_FOCUS_SCALE, IconCard};
use super::layers::stop_animation;
use super::logo::LogoView;
use super::status;
use super::{BigPicture, HERO_PLAY_HEIGHT, format_timestamp};

/// How many viewports of icons keep their covers decoded around the rail.
const ICON_PREFETCH_VIEWPORTS: f64 = 0.75;
const SCROLL_FRAME: Duration = Duration::from_millis(16);
/// Top margin of the rail content (matches `strip_box` below).
const RAIL_TOP: f64 = 30.0;
/// Wait this long after the last rail move before swapping the title logo and
/// metadata. Keyboard/controller repeat is ~105 ms, so this keeps fast
/// scrolling from rebuilding the panel on every step.
const PREVIEW_SETTLE: Duration = Duration::from_millis(400);
/// The blurred cover/hero behind the rail is heavier: wait longer so even a
/// scroll with a short pause between steps never swaps the background.
const BACKGROUND_SETTLE: Duration = Duration::from_millis(550);
/// `.bp-icon-card` padding (2 px per side in bigpicture.css).
const ICON_CARD_PADDING: f64 = 4.0;

/// Maximum width of the centered content column. The margins grow on wide
/// screens instead of stretching covers indefinitely.
pub(crate) const MAX_CONTENT_WIDTH: f64 = 1600.0;

/// Left padding shared by the top bar, the hero content and the fixed card
/// anchor. On very wide windows the content column stops growing, so the covers
/// adapt to the column instead of driving its width.
pub(crate) fn content_padding(window_width: i32) -> f64 {
    let width = if window_width > 0 {
        window_width as f64
    } else {
        1920.0
    };
    let base = (width * 0.08).clamp(48.0, 160.0);
    let content = (width - 2.0 * base).min(MAX_CONTENT_WIDTH);
    ((width - content) / 2.0).max(base)
}

pub(crate) struct Home {
    pub(crate) page: gtk::Overlay,
    stack: gtk::Stack,
    content: gtk::Box,
    strip: gtk::ScrolledWindow,
    strip_box: gtk::Box,
    padding: Cell<f64>,
    card_title: gtk::Label,
    card_title_game: RefCell<Option<String>>,
    card_title_pending: RefCell<Option<String>>,
    card_title_fade: RefCell<Option<adw::TimedAnimation>>,
    card_title_token: Rc<Cell<u64>>,
    cards: RefCell<Vec<Rc<IconCard>>>,
    /// id -> card lookup for thumbnail/artwork jobs, rebuilt with `cards`.
    /// Jobs arrive per game while scrolling; scanning the whole rail (and
    /// cloning every card's id) for each one dominated navigation cost.
    cards_by_id: RefCell<HashMap<String, Rc<IconCard>>>,
    ids: RefCell<Vec<String>>,
    selected: Cell<usize>,
    built: Cell<bool>,
    dirty: Cell<bool>,

    empty: gtk::Label,
    bottom: gtk::Box,
    bottom_margin: Cell<i32>,
    logo: Rc<LogoView>,
    title: gtk::Label,
    meta: gtk::Label,
    status: gtk::Label,
    status_visible: Cell<bool>,
    status_fade: RefCell<Option<adw::TimedAnimation>>,
    play: gtk::Button,
    more: gtk::Button,
    info_game: RefCell<Option<String>>,
    displayed_info: RefCell<Option<String>>,
    pending_info: RefCell<Option<String>>,
    info_transition: Cell<bool>,
    fade: RefCell<Option<adw::TimedAnimation>>,
    fade_token: Rc<Cell<u64>>,
    /// Shared by every tween closure: cloning a `Cell` would copy its value
    /// and leave older tweens running forever.
    scroll_token: Rc<Cell<u64>>,
    /// True while the current rail tween is still writing the adjustment.
    scroll_active: Rc<Cell<bool>>,
    load_source: RefCell<Option<glib::SourceId>>,
    preview_token: Cell<u64>,
    background_token: Cell<u64>,
    background_game: RefCell<Option<String>>,
    hover_game: RefCell<Option<String>>,
    hover_token: Cell<u64>,
    grow_token: Cell<u64>,
}

impl Home {
    pub(crate) fn new(lang: Lang) -> Self {
        let stack = gtk::Stack::builder()
            .hexpand(true)
            .vexpand(true)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(260)
            .build();
        // The caption hangs off the bottom-right corner of the selected card,
        // inside the page overlay. It never participates in the layout of the
        // rail or the info panel, so showing or hiding it cannot move a card.
        let card_title = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .lines(1)
            .max_width_chars(60)
            .can_target(false)
            .can_focus(false)
            .opacity(0.0)
            .css_classes(["bp-card-caption"])
            .build();
        let page = gtk::Overlay::builder()
            .hexpand(true)
            .vexpand(true)
            .child(&stack)
            .build();
        page.add_overlay(&card_title);

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .spacing(10)
            .build();

        let strip_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(10)
            // Internal padding so the selected icon's ring and drop shadow
            // have room inside the scrolling viewport (the scroller must keep
            // clipping the covers themselves).
            .margin_start(0)
            .margin_end(64)
            .margin_top(RAIL_TOP as i32)
            .margin_bottom(46)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .css_classes(["bp-icon-rail"])
            .build();
        let strip = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .kinetic_scrolling(true)
            .hexpand(true)
            .vexpand(false)
            // The rail lists the whole library: without this, the sum of the
            // covers becomes the page's natural width and enlarging them
            // widens every Big Picture page instead of only scrolling the rail.
            .propagate_natural_width(false)
            .propagate_natural_height(false)
            .child(&strip_box)
            .css_classes(["bp-icon-scroller"])
            .build();
        super::apply_focus_bleed(&strip, strip_box.upcast_ref::<gtk::Widget>());
        // The rail owns its fixed-cursor anchoring. GtkScrolledWindow wraps the
        // box in a GtkViewport whose default focus-following animation would
        // also write the adjustment while our tween is running.
        if let Some(child) = strip.child()
            && let Ok(viewport) = child.downcast::<gtk::Viewport>()
        {
            viewport.set_scroll_to_focus(false);
        }
        content.append(&strip);
        let spacer = gtk::Box::builder().vexpand(true).build();
        content.append(&spacer);

        let bottom = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::End)
            .margin_end(24)
            .margin_bottom(8)
            .build();
        let status = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .halign(gtk::Align::Start)
            .visible(false)
            .css_classes(["bp-home-status"])
            .build();
        let title = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .halign(gtk::Align::Start)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .lines(2)
            .max_width_chars(30)
            .margin_bottom(30)
            .css_classes(["bp-home-title"])
            .build();
        let logo = LogoView::new(&title, "bp-home-logo");
        let logo_clamp = logo.clamp.clone();
        // At least 30 px of air below the title image (plus the column
        // spacing) before the secondary information line.
        logo_clamp.set_margin_bottom(30);
        let meta = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .margin_top(10)
            .css_classes(["bp-home-meta"])
            .build();
        let play = gtk::Button::builder()
            .label(i18n::tr(lang, "bp_play"))
            .css_classes(["bp-play-pill"])
            .build();
        let more_icon = gtk::Image::builder()
            .icon_name("view-more-horizontal-symbolic")
            .pixel_size(20)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .hexpand(false)
            .vexpand(false)
            .build();
        let more = gtk::Button::builder()
            .child(&more_icon)
            .tooltip_text(i18n::tr(lang, "bp_details"))
            .css_classes(["bp-more-button"])
            .build();
        more.set_size_request(HERO_PLAY_HEIGHT, HERO_PLAY_HEIGHT);
        let actions = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .margin_top(16)
            .valign(gtk::Align::Center)
            .build();
        actions.append(&play);
        actions.append(&more);
        bottom.append(&status);
        bottom.append(&logo_clamp);
        bottom.append(&title);
        bottom.append(&actions);
        bottom.append(&meta);
        content.append(&bottom);

        let empty = gtk::Label::builder()
            .label(i18n::tr(lang, "bp_empty_library"))
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .wrap(true)
            .hexpand(true)
            .vexpand(true)
            .css_classes(["bp-empty"])
            .build();
        stack.add_named(&content, Some("content"));
        stack.add_named(&empty, Some("empty"));

        Self {
            page,
            stack,
            content,
            strip,
            strip_box,
            padding: Cell::new(-1.0),
            card_title,
            card_title_game: RefCell::new(None),
            card_title_pending: RefCell::new(None),
            card_title_fade: RefCell::new(None),
            card_title_token: Rc::new(Cell::new(0)),
            cards: RefCell::new(Vec::new()),
            cards_by_id: RefCell::new(HashMap::new()),
            ids: RefCell::new(Vec::new()),
            selected: Cell::new(0),
            built: Cell::new(false),
            dirty: Cell::new(true),
            empty,
            bottom,
            bottom_margin: Cell::new(8),
            logo,
            title,
            meta,
            status,
            status_visible: Cell::new(false),
            status_fade: RefCell::new(None),
            play,
            more,
            info_game: RefCell::new(None),
            displayed_info: RefCell::new(None),
            pending_info: RefCell::new(None),
            info_transition: Cell::new(false),
            fade: RefCell::new(None),
            fade_token: Rc::new(Cell::new(0)),
            scroll_token: Rc::new(Cell::new(0)),
            scroll_active: Rc::new(Cell::new(false)),
            load_source: RefCell::new(None),
            preview_token: Cell::new(0),
            background_token: Cell::new(0),
            background_game: RefCell::new(None),
            hover_game: RefCell::new(None),
            hover_token: Cell::new(0),
            grow_token: Cell::new(0),
        }
    }

    pub(crate) fn connect(&self, bp: &Rc<BigPicture>) {
        let weak = Rc::downgrade(bp);
        self.play.connect_clicked(move |_| {
            if let Some(bp) = weak.upgrade()
                && let Some(id) = bp.home.current_game_id()
            {
                bp.launch_game(&id);
            }
        });
        let weak = Rc::downgrade(bp);
        self.more.connect_clicked(move |_| {
            if let Some(bp) = weak.upgrade()
                && let Some(id) = bp.home.current_game_id()
            {
                bp.open_detail(&id);
            }
        });

        // Scrolling the rail is when offscreen icons enter the prefetch window.
        let weak = Rc::downgrade(bp);
        self.strip.hadjustment().connect_value_changed(move |_| {
            if let Some(bp) = weak.upgrade() {
                // While the strip glides the caption stays glued to the card's
                // bottom-right corner.
                bp.home.place_card_title();
                bp.home.schedule_load_visible(&bp);
            }
        });
        let weak = Rc::downgrade(bp);
        self.strip.connect_map(move |_| {
            if let Some(bp) = weak.upgrade() {
                bp.home.update_end_margin(&bp);
                bp.home.repin(&bp);
                bp.home.layout_card_title(&bp);
                bp.home.schedule_load_visible(&bp);
            }
        });
        // The viewport width (and therefore the prefetch window and the scroll
        // range) is only known after allocation; recompute both when it
        // settles.
        let weak = Rc::downgrade(bp);
        self.strip.connect_notify_local(Some("width"), move |_, _| {
            if let Some(bp) = weak.upgrade() {
                bp.home.update_end_margin(&bp);
                bp.home.repin(&bp);
                bp.home.layout_card_title(&bp);
                bp.home.schedule_load_visible(&bp);
            }
        });
        let weak = Rc::downgrade(bp);
        self.strip.hadjustment().connect_changed(move |_| {
            if let Some(bp) = weak.upgrade() {
                bp.home.schedule_load_visible(&bp);
            }
        });
        // A mouse wheel over the horizontal rail moves the selection, so the
        // fixed cursor and the scrolling strip behave like the D-pad even for
        // mouse users.
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let weak = Rc::downgrade(bp);
        let wheel_accumulator = Rc::new(Cell::new(0.0f64));
        wheel.connect_scroll(move |_, _dx, dy| {
            let Some(bp) = weak.upgrade() else {
                return glib::Propagation::Stop;
            };
            wheel_accumulator.set(wheel_accumulator.get() + dy);
            while wheel_accumulator.get().abs() >= 1.0 {
                let direction = if wheel_accumulator.get() > 0.0 {
                    Direction::Right
                } else {
                    Direction::Left
                };
                wheel_accumulator.set(wheel_accumulator.get() - wheel_accumulator.get().signum());
                bp.home.navigate(&bp, direction);
            }
            glib::Propagation::Stop
        });
        self.strip.add_controller(wheel);
    }

    pub(crate) fn mark_dirty(&self) {
        self.dirty.set(true);
    }

    /// Recomputes the shared hero/anchor padding for the current window width.
    /// Called on every resize, even when the card grid metrics do not change.
    pub(crate) fn set_padding(&self, bp: &Rc<BigPicture>) {
        let pad = content_padding(bp.ui.window.width());
        if (self.padding.get() - pad).abs() < 0.5 {
            return;
        }
        self.padding.set(pad);
        let pad = pad.round() as i32;
        // `apply_focus_bleed` pulls the scroller out by FOCUS_BLEED; the rail
        // must add it back so the selected cover lands exactly on the shared
        // content axis while its ring paints in the bleed outside it.
        self.strip_box.set_margin_start(pad + super::FOCUS_BLEED);
        self.bottom.set_margin_start(pad);
        self.update_end_margin(bp);
        self.place_card_title();
    }

    pub(crate) fn ensure_built(&self, bp: &Rc<BigPicture>) {
        if !self.built.get() || self.dirty.get() {
            self.rebuild(bp);
        }
    }

    /// Writes a launch state on the Play pill.
    pub(crate) fn set_play_status(&self, text: &str, sensitive: bool) {
        self.play.set_label(text);
        self.play.set_sensitive(sensitive);
    }

    /// True while the info panel and the Play pill refer to this game.
    pub(crate) fn showing(&self, game_id: &str) -> bool {
        self.info_game.borrow().as_deref() == Some(game_id)
    }

    pub(crate) fn rebuild(&self, bp: &Rc<BigPicture>) {
        let previous = self.selected_id();
        let ids = self.home_ids(bp);
        self.built.set(true);
        self.dirty.set(false);

        let previous_ids = self.ids.borrow().clone();
        let old: Vec<Rc<IconCard>> = std::mem::take(&mut *self.cards.borrow_mut());
        let mut reusable: HashMap<String, Rc<IconCard>> = HashMap::new();
        for card in old {
            if let Some(id) = card.game_id()
                && !reusable.contains_key(&id)
            {
                reusable.insert(id, card);
                continue;
            }
            self.strip_box.remove(&card.button);
        }
        let size = bp.size.get();
        self.logo.set_bounds(size.logo_max, size.logo_height);
        self.bottom_margin
            .set((size.margin as f64 * 1.8).round() as i32);
        self.bottom.set_margin_bottom(self.bottom_margin.get());
        if ids.is_empty() {
            for card in reusable.into_values() {
                self.strip_box.remove(&card.button);
            }
            self.cards_by_id.borrow_mut().clear();
            self.ids.borrow_mut().clear();
            self.stack.set_visible_child_name("empty");
            self.content.set_visible(false);
            self.empty.set_visible(true);
            self.clear_info();
            bp.clear_background();
            return;
        }

        // prepare() only needs the id and name; borrowing the library per
        // card and cloning the whole Game for each was the rebuild cost.
        let mut needs_reorder = previous_ids != ids;
        let mut cards = Vec::with_capacity(ids.len());
        let mut by_id: HashMap<String, Rc<IconCard>> = HashMap::with_capacity(ids.len());
        for id in &ids {
            let name = {
                let state = bp.ui.state.borrow();
                let Some(game) = state.library.game(id) else {
                    continue;
                };
                game.name.clone()
            };
            let fresh = !reusable.contains_key(id);
            let card = reusable.remove(id).unwrap_or_else(|| IconCard::new(bp));
            if fresh {
                needs_reorder = true;
            }
            card.prepare(bp, id, &name, size.icon_size);
            if let Some(icon) = bp.asset_paths(id).icon {
                card.set_asset_icon(&icon);
            }
            if needs_reorder {
                // Reinsert in the new order (recently played games move
                // first) without destroying the widget or decoding again.
                if card.button.parent().is_some() {
                    self.strip_box.remove(&card.button);
                }
                self.strip_box.append(&card.button);
            }
            by_id.insert(id.clone(), card.clone());
            cards.push(card);
        }
        for card in reusable.into_values() {
            self.strip_box.remove(&card.button);
        }
        if cards.is_empty() {
            self.cards_by_id.borrow_mut().clear();
            self.ids.borrow_mut().clear();
            self.stack.set_visible_child_name("empty");
            self.content.set_visible(false);
            self.empty.set_visible(true);
            self.clear_info();
            bp.clear_background();
            return;
        }
        // The row is modular horizontally, but the rail always reserves the
        // focused 2x height vertically so enlarging a square never clips it.
        let focus_size = (size.icon_size as f64 * ICON_FOCUS_SCALE).round() as i32;
        self.strip.set_height_request(focus_size + 64);
        self.update_end_margin(bp);
        self.layout_card_title(bp);
        self.stack.set_visible_child_name("content");
        self.content.set_visible(true);
        self.empty.set_visible(false);
        *self.cards.borrow_mut() = cards;
        *self.cards_by_id.borrow_mut() = by_id;
        *self.ids.borrow_mut() = ids;

        let index = previous
            .as_deref()
            .and_then(|id| self.ids.borrow().iter().position(|item| item == id))
            .unwrap_or(0)
            .min(self.cards.borrow().len().saturating_sub(1));
        self.apply_selection(bp, index, false, false);
        self.schedule_load_visible(bp);
    }

    fn home_ids(&self, bp: &Rc<BigPicture>) -> Vec<String> {
        let state = bp.ui.state.borrow();
        let mut games: Vec<&Game> = state
            .library
            .games()
            .iter()
            .filter(|game| !game.hidden)
            .collect();
        // The Home rail is the unfiltered library: every visible game appears,
        // and the most recently played ones move to the front automatically
        // after each launch.
        games.sort_by_cached_key(|game| {
            (
                std::cmp::Reverse(game.last_played > 0),
                std::cmp::Reverse(game.last_played),
                game.name.to_lowercase(),
            )
        });
        games.into_iter().map(|game| game.id.clone()).collect()
    }

    /// Maps the horizontal viewport to card indices. All cards exist as cheap
    /// widgets so the rail can show the whole library, but only the ones near
    /// the viewport ask the thumbnail pool for a cover.
    fn schedule_load_visible(&self, bp: &Rc<BigPicture>) {
        if self.load_source.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(bp);
        let source = glib::timeout_add_local_once(Duration::from_millis(16), move || {
            let Some(bp) = weak.upgrade() else {
                return;
            };
            bp.home.load_source.borrow_mut().take();
            bp.home.load_visible_covers(&bp);
        });
        *self.load_source.borrow_mut() = Some(source);
    }

    fn load_visible_covers(&self, bp: &Rc<BigPicture>) {
        let total = self.cards.borrow().len();
        if total == 0 {
            return;
        }
        // The viewport width is only reliable after the first allocation; keep
        // the trailing space in sync here, where map/scroll/width all converge.
        let margin = self.strip_box.margin_end();
        self.update_end_margin(bp);
        if self.strip_box.margin_end() != margin {
            // The scroll range just grew: put the selected card back on the
            // anchor with the real viewport width.
            self.repin(bp);
        }
        // The card's real bounds are only known after allocation; attach the
        // caption now that they exist.
        self.place_card_title();
        let adjustment = self.strip.hadjustment();
        let page = adjustment.page_size().max(320.0);
        let left = (adjustment.value() - page * ICON_PREFETCH_VIEWPORTS).max(0.0);
        let right = adjustment.value() + page * (1.0 + ICON_PREFETCH_VIEWPORTS);
        // Unselected cards define the pitch; the selected one is wider, and
        // the generous prefetch absorbs the difference.
        let pitch =
            (bp.size.get().icon_size as f64 + ICON_CARD_PADDING + self.strip_box.spacing() as f64)
                .max(1.0);
        let first = ((left - self.padding.get()) / pitch).floor().max(0.0) as usize;
        let last = (((right - self.padding.get()) / pitch).ceil() as usize).min(total - 1);
        let cards = self.cards.borrow();
        for card in cards.iter().take(last + 1).skip(first) {
            card.load_cover(bp);
        }
        // Evict textures well outside the prefetch window so scrolling
        // through a large library does not retain every visited cover.
        // The keep range is generous, so normal back-and-forth navigation
        // within it never reloads.
        const EVICT_MARGIN_CARDS: usize = 24;
        let keep_first = first.saturating_sub(EVICT_MARGIN_CARDS);
        let keep_last = (last + EVICT_MARGIN_CARDS).min(total - 1);
        for (index, card) in cards.iter().enumerate() {
            if index < keep_first || index > keep_last {
                card.unload();
            }
        }
    }

    pub(crate) fn navigate(&self, bp: &Rc<BigPicture>, direction: Direction) {
        let action_focus = self.play.has_focus() || self.more.has_focus();
        if action_focus {
            match direction {
                Direction::Up => self.focus_selected(bp),
                Direction::Left => {
                    if self.play.is_sensitive() {
                        self.play.grab_focus();
                    } else {
                        self.more.grab_focus();
                    }
                }
                Direction::Right => {
                    self.more.grab_focus();
                }
                Direction::Down => {}
            }
            return;
        }
        let total = self.cards.borrow().len();
        if total == 0 {
            return;
        }
        let index = self.selected.get().min(total - 1);
        match direction {
            Direction::Up => bp.focus_topbar_from_content(),
            Direction::Left if index > 0 => self.apply_selection(bp, index - 1, true, true),
            Direction::Right if index + 1 < total => {
                self.apply_selection(bp, index + 1, true, true)
            }
            Direction::Down => {
                if self.play.is_sensitive() {
                    self.play.grab_focus();
                } else {
                    self.more.grab_focus();
                }
            }
            _ => {}
        }
    }

    pub(crate) fn focus_selected(&self, bp: &Rc<BigPicture>) {
        self.ensure_built(bp);
        let total = self.cards.borrow().len();
        if total == 0 {
            return;
        }
        let index = self.selected.get().min(total - 1);
        self.apply_selection(bp, index, true, false);
    }

    pub(crate) fn selected_id(&self) -> Option<String> {
        self.ids.borrow().get(self.selected.get()).cloned()
    }

    /// The game currently presented in the lower panel. It follows mouse hover,
    /// so clicking Play while previewing another icon starts that game.
    pub(crate) fn current_game_id(&self) -> Option<String> {
        self.info_game
            .borrow()
            .clone()
            .or_else(|| self.selected_id())
    }

    /// Game whose artwork is allowed behind the Home rail. It follows the
    /// background settle, not the title preview, so a late artwork response
    /// cannot swap the hero while the rail is still moving.
    pub(crate) fn background_game_id(&self) -> Option<String> {
        self.background_game
            .borrow()
            .clone()
            .or_else(|| self.selected_id())
    }

    pub(crate) fn set_selected_by_id(&self, bp: &Rc<BigPicture>, game_id: &str) {
        if self.selected_id().as_deref() == Some(game_id) {
            return;
        }
        if let Some(index) = self.ids.borrow().iter().position(|id| id == game_id) {
            self.apply_selection(bp, index, false, false);
        }
    }

    fn apply_selection(&self, bp: &Rc<BigPicture>, index: usize, focus: bool, animate: bool) {
        let total = self.cards.borrow().len();
        if total == 0 {
            return;
        }
        let index = index.min(total - 1);
        self.cancel_grow();
        // Keep exactly one card selected/zoomed/ringed. This also repairs any
        // stale state left by a page remap or a library reorder.
        let cards = self.cards.borrow();
        for (position, card) in cards.iter().enumerate() {
            if position != index && card.needs_reset() {
                card.set_selected_scrolling(false);
            }
        }
        drop(cards);
        self.selected.set(index);
        let Some(id) = self.ids.borrow().get(index).cloned() else {
            return;
        };
        let motion = animate && !bp.reduce_motion();
        if let Some(card) = self.cards.borrow().get(index) {
            card.set_selected_scrolling(true);
            if !motion && !bp.navigation_held() {
                card.grow_selected();
            }
            if focus {
                card.button.grab_focus();
            }
        }
        let grow = motion.then(|| {
            let weak = Rc::downgrade(bp);
            let id = id.clone();
            Box::new(move || {
                if let Some(bp) = weak.upgrade() {
                    bp.home.grow_settled(&bp, &id);
                }
            }) as Box<dyn FnOnce()>
        });
        if !motion {
            // A click or focus jump must not leave an earlier glide writing
            // the adjustment behind the new fixed value.
            self.scroll_token.set(self.scroll_token.get() + 1);
        }
        self.scroll_to_selection(bp, index, motion, grow);
        self.place_card_title();
        if motion {
            // Fast rail scrolling is dominated by the cards themselves. Keep
            // the big cover and title on the previous game until the selection
            // settles, then crossfade once instead of thrashing every frame.
            if self.info_game.borrow().as_deref() != Some(id.as_str()) {
                self.clear_card_title();
            }
            self.schedule_preview(bp, &id);
            self.schedule_background(bp, &id);
        } else {
            self.cancel_preview();
            self.cancel_background();
            self.commit_preview(bp, &id, false, true);
            self.commit_background(bp, &id);
        }
    }

    fn cancel_grow(&self) {
        self.grow_token.set(self.grow_token.get() + 1);
    }

    /// Called when the controller/keyboard direction is released. While it is
    /// held the selected icon stays at 1x; once the rail is at rest it grows.
    pub(crate) fn navigation_released(&self, bp: &Rc<BigPicture>) {
        if bp.screen.get() != super::Screen::Home || self.scroll_active.get() {
            return;
        }
        if let Some(id) = self.selected_id() {
            self.grow_settled(bp, &id);
        }
    }

    /// Grows the newly selected icon once its scroll tween has reached the
    /// fixed anchor. Growing during the tween would reflow the row under it.
    fn grow_settled(&self, bp: &Rc<BigPicture>, game_id: &str) {
        let token = self.grow_token.get();
        if bp.navigation_held()
            || bp.screen.get() != super::Screen::Home
            || self.selected_id().as_deref() != Some(game_id)
        {
            return;
        }
        if let Some(card) = self.cards.borrow().get(self.selected.get()) {
            card.grow_selected();
        }
        let weak = Rc::downgrade(bp);
        let id = game_id.to_string();
        glib::timeout_add_local_once(Duration::from_millis(120), move || {
            let Some(bp) = weak.upgrade() else {
                return;
            };
            if bp.home.grow_token.get() != token
                || bp.screen.get() != super::Screen::Home
                || bp.home.selected_id().as_deref() != Some(id.as_str())
            {
                return;
            }
            bp.home.set_card_title(&bp, &id);
        });
    }

    fn schedule_background(&self, bp: &Rc<BigPicture>, game_id: &str) {
        self.cancel_background();
        bp.cancel_pending_backdrop();
        let token = self.background_token.get();
        let weak = Rc::downgrade(bp);
        let id = game_id.to_string();
        glib::timeout_add_local_once(BACKGROUND_SETTLE, move || {
            let Some(bp) = weak.upgrade() else {
                return;
            };
            if bp.home.background_token.get() != token
                || bp.screen.get() != super::Screen::Home
                || bp.home.selected_id().as_deref() != Some(id.as_str())
            {
                return;
            }
            bp.home.commit_background(&bp, &id);
        });
    }

    fn cancel_background(&self) {
        self.background_token.set(self.background_token.get() + 1);
    }

    fn commit_background(&self, bp: &Rc<BigPicture>, game_id: &str) {
        if bp.screen.get() == super::Screen::Home {
            *self.background_game.borrow_mut() = Some(game_id.to_string());
            bp.preview_game(game_id);
            bp.ensure_artwork(game_id);
        }
    }

    fn schedule_preview(&self, bp: &Rc<BigPicture>, game_id: &str) {
        self.abort_info_transition();
        self.cancel_preview();
        let token = self.preview_token.get();
        let weak = Rc::downgrade(bp);
        let id = game_id.to_string();
        // The timeout is one-shot and owns no stored SourceId: the token is
        // enough to ignore a stale callback, and removing an already-fired
        // source would panic in glib.
        glib::timeout_add_local_once(PREVIEW_SETTLE, move || {
            let Some(bp) = weak.upgrade() else {
                return;
            };
            if bp.home.preview_token.get() != token
                || bp.screen.get() != super::Screen::Home
                || bp.home.selected_id().as_deref() != Some(id.as_str())
            {
                return;
            }
            bp.home.commit_preview(&bp, &id, true, false);
        });
    }

    fn cancel_preview(&self) {
        self.preview_token.set(self.preview_token.get() + 1);
    }

    /// Stops an in-flight info fade and puts the last fully displayed game
    /// back on screen. A fast scroll must never leave an intermediate game
    /// half-dissolved over the previous one.
    fn abort_info_transition(&self) {
        if !self.info_transition.get() {
            return;
        }
        self.fade_token.set(self.fade_token.get() + 1);
        stop_animation(&self.fade);
        *self.pending_info.borrow_mut() = None;
        self.info_transition.set(false);
        self.bottom.set_opacity(1.0);
        self.bottom.set_margin_bottom(self.bottom_margin.get());
        *self.info_game.borrow_mut() = self.displayed_info.borrow().clone();
    }

    fn commit_preview(&self, bp: &Rc<BigPicture>, game_id: &str, animate: bool, caption: bool) {
        if caption {
            self.set_card_title(bp, game_id);
        }
        if animate {
            self.show_info(bp, game_id);
        } else {
            self.show_info_inner(bp, game_id, false);
        }
        // The cover/hero is handled by commit_background on its own, longer
        // settle: the title panel may refresh while the background keeps the
        // previous game.
    }

    /// Scrolls the strip so the selected card lands exactly on the fixed
    /// anchor. Every card is 1x while the tween runs (the previous selection
    /// is collapsed first), so the stable position of card `i` is `i * pitch`.
    fn scroll_to_selection(
        &self,
        bp: &Rc<BigPicture>,
        index: usize,
        animate: bool,
        settled: Option<Box<dyn FnOnce()>>,
    ) {
        let size = bp.size.get();
        let pitch =
            (size.icon_size as f64 + ICON_CARD_PADDING + self.strip_box.spacing() as f64).max(1.0);
        let adjustment = self.strip.hadjustment();
        let upper = (adjustment.upper() - adjustment.page_size()).max(adjustment.lower());
        let target = (index as f64 * pitch).clamp(adjustment.lower(), upper);
        if animate {
            self.animate_adjustment(adjustment, target, settled);
        } else {
            self.scroll_active.set(false);
            adjustment.set_value(target);
            if let Some(settled) = settled {
                settled();
            }
        }
    }

    /// Re-applies the fixed anchor without animating, e.g. after a resize or
    /// when the rail first gets its real viewport width.
    fn repin(&self, bp: &Rc<BigPicture>) {
        let total = self.cards.borrow().len();
        if total == 0 {
            return;
        }
        let index = self.selected.get().min(total - 1);
        self.scroll_to_selection(bp, index, false, None);
    }

    /// Reserves enough trailing space for the last game to reach the fixed
    /// anchor too, so the selected card never drifts at the end of the rail.
    fn update_end_margin(&self, bp: &Rc<BigPicture>) {
        let adjustment = self.strip.hadjustment();
        let page = if adjustment.page_size() > 1.0 {
            adjustment.page_size()
        } else {
            let width = bp.ui.window.width();
            (width as f64 - 2.0 * content_padding(width)).max(320.0)
        };
        let base = bp.size.get().icon_size as f64 + ICON_CARD_PADDING;
        let trailing = (page - self.padding.get() - base + 8.0).max(64.0) as i32;
        if self.strip_box.margin_end() != trailing {
            self.strip_box.set_margin_end(trailing);
        }
    }

    /// Smooth horizontal glide, matching the console feel. A shared token
    /// cancels the previous tween when the user moves again before it settles.
    fn animate_adjustment(
        &self,
        adjustment: gtk::Adjustment,
        target: f64,
        settled: Option<Box<dyn FnOnce()>>,
    ) {
        let token = self.scroll_token.get() + 1;
        self.scroll_token.set(token);
        let from = adjustment.value();
        let mut settled = settled;
        if (from - target).abs() < 0.5 {
            self.scroll_active.set(false);
            adjustment.set_value(target);
            if let Some(settled) = settled.take() {
                settled();
            }
            return;
        }
        self.scroll_active.set(true);
        let active = self.scroll_active.clone();
        let cell = self.scroll_token.clone();
        let mut step = 0u32;
        const STEPS: u32 = 22;
        glib::timeout_add_local(SCROLL_FRAME, move || {
            if cell.get() != token {
                return glib::ControlFlow::Break;
            }
            step += 1;
            let progress = (step as f64 / STEPS as f64).min(1.0);
            let eased = 1.0 - (1.0 - progress).powi(3);
            adjustment.set_value(from + (target - from) * eased);
            if step >= STEPS {
                active.set(false);
                if let Some(settled) = settled.take() {
                    settled();
                }
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    /// The caption sits beside the selected card and is anchored to the page
    /// bottom with a 20 px inset from the card's lower edge, so it reads as
    /// part of the card instead of hanging below it.
    fn layout_card_title(&self, bp: &Rc<BigPicture>) {
        let size = bp.size.get();
        let card_bottom = RAIL_TOP + size.icon_size as f64 * ICON_FOCUS_SCALE + ICON_CARD_PADDING;
        // `measure` includes the widget margins in this GTK version, and the
        // margin we set last time is exactly what we are about to replace:
        // subtracting it keeps the measured line height stable instead of
        // oscillating between the text height and text + old margin.
        let measured = self.card_title.measure(gtk::Orientation::Vertical, -1).1;
        let margins = self.card_title.margin_top() + self.card_title.margin_bottom();
        let label_h = (measured - margins).max(0) as f64;
        let top = (card_bottom - 20.0 - label_h).max(0.0);
        self.card_title.set_margin_top(top.round() as i32);
        self.place_card_title();
    }

    fn place_card_title(&self) {
        let Some(card) = self.cards.borrow().get(self.selected.get()).cloned() else {
            return;
        };
        let Some(bounds) = card.button.compute_bounds(&self.page) else {
            return;
        };
        let x = bounds.x() as f64 + bounds.width() as f64 + 10.0;
        self.card_title.set_margin_start(x.round() as i32);
    }

    fn set_card_title(&self, bp: &Rc<BigPicture>, game_id: &str) {
        let name = match bp.ui.state.borrow().library.game(game_id) {
            Some(game) => game.name.clone(),
            None => String::new(),
        };
        if self.card_title_game.borrow().as_deref() == Some(game_id)
            && self.card_title.text() == name
        {
            return;
        }
        *self.card_title_game.borrow_mut() = Some(game_id.to_string());
        if name.is_empty() {
            self.clear_card_title();
            return;
        }
        *self.card_title_pending.borrow_mut() = Some(name);
        let token = self.card_title_token.get() + 1;
        self.card_title_token.set(token);
        stop_animation(&self.card_title_fade);
        if bp.reduce_motion()
            || !self.page.is_mapped()
            || self.card_title.opacity() < 0.01
            || self.card_title.text().is_empty()
        {
            self.commit_card_title(bp, token);
            return;
        }
        let label = self.card_title.clone();
        let target = adw::CallbackAnimationTarget::new(move |value| label.set_opacity(value));
        let animation = adw::TimedAnimation::new(
            &self.card_title,
            self.card_title.opacity(),
            0.0,
            240,
            target,
        );
        let weak = Rc::downgrade(bp);
        let cell = self.card_title_token.clone();
        animation.connect_done(move |_| {
            if cell.get() != token {
                return;
            }
            if let Some(bp) = weak.upgrade() {
                bp.home.commit_card_title(&bp, token);
            }
        });
        animation.play();
        *self.card_title_fade.borrow_mut() = Some(animation);
    }

    fn commit_card_title(&self, bp: &Rc<BigPicture>, token: u64) {
        if token != self.card_title_token.get() {
            return;
        }
        let Some(name) = self.card_title_pending.borrow_mut().take() else {
            return;
        };
        if name.is_empty() {
            self.card_title.set_label("");
            self.card_title.set_opacity(0.0);
            return;
        }
        self.card_title.set_label(&name);
        // The label has text now: re-place it so its measured line height
        // anchors the readable edge the requested inset above the card bottom.
        self.layout_card_title(bp);
        if bp.reduce_motion() || !self.page.is_mapped() {
            self.card_title.set_opacity(1.0);
            return;
        }
        self.card_title.set_opacity(0.0);
        let label = self.card_title.clone();
        let target = adw::CallbackAnimationTarget::new(move |value| label.set_opacity(value));
        let animation = adw::TimedAnimation::new(&self.card_title, 0.0, 1.0, 300, target);
        animation.play();
        *self.card_title_fade.borrow_mut() = Some(animation);
    }

    fn clear_card_title(&self) {
        self.card_title_token.set(self.card_title_token.get() + 1);
        stop_animation(&self.card_title_fade);
        *self.card_title_game.borrow_mut() = None;
        *self.card_title_pending.borrow_mut() = None;
        self.card_title.set_label("");
        self.card_title.set_opacity(0.0);
    }

    pub(crate) fn show_info(&self, bp: &Rc<BigPicture>, game_id: &str) {
        self.show_info_inner(bp, game_id, true);
    }

    pub(crate) fn preview_info(&self, bp: &Rc<BigPicture>, game_id: &str) {
        self.show_info_inner(bp, game_id, false);
    }

    /// Hover previews are debounced like the rail: moving the mouse across a
    /// scrolling strip must not rebuild the title panel for every card passed.
    pub(crate) fn hover_info(&self, bp: &Rc<BigPicture>, game_id: &str) {
        *self.hover_game.borrow_mut() = Some(game_id.to_string());
        let token = self.hover_token.get() + 1;
        self.hover_token.set(token);
        let weak = Rc::downgrade(bp);
        let id = game_id.to_string();
        glib::timeout_add_local_once(Duration::from_millis(180), move || {
            let Some(bp) = weak.upgrade() else {
                return;
            };
            if bp.home.hover_token.get() != token
                || bp.screen.get() != super::Screen::Home
                || bp.home.hover_game.borrow().as_deref() != Some(id.as_str())
            {
                return;
            }
            bp.home.preview_info(&bp, &id);
        });
    }

    pub(crate) fn end_hover_info(&self, bp: &Rc<BigPicture>) {
        *self.hover_game.borrow_mut() = None;
        self.hover_token.set(self.hover_token.get() + 1);
        if self.info_transition.get() {
            // A navigation dissolve owns the panel right now; a preview call
            // would be ignored and the hovered game would stay on screen.
            // Commit the real selection once the dissolve has settled.
            let weak = Rc::downgrade(bp);
            glib::timeout_add_local_once(Duration::from_millis(280), move || {
                let Some(bp) = weak.upgrade() else {
                    return;
                };
                if !bp.home.info_transition.get()
                    && let Some(id) = bp.home.selected_id()
                {
                    bp.home.preview_info(&bp, &id);
                }
            });
            return;
        }
        if let Some(id) = self.selected_id() {
            self.preview_info(bp, &id);
        }
    }

    fn show_info_inner(&self, bp: &Rc<BigPicture>, game_id: &str, animate: bool) {
        // A mouse hover must never cut into a navigation dissolve: snapping the
        // panel back to full opacity mid-fade is what made the old and new
        // titles flash over each other.
        if !animate && self.info_transition.get() {
            return;
        }
        let same = self.info_game.borrow().as_deref() == Some(game_id);
        *self.info_game.borrow_mut() = Some(game_id.to_string());
        if same {
            // Restarting the same game must never leave the panel half faded.
            self.fade_token.set(self.fade_token.get() + 1);
            stop_animation(&self.fade);
            *self.pending_info.borrow_mut() = None;
            self.info_transition.set(false);
            self.bottom.set_opacity(1.0);
            self.bottom.set_margin_bottom(self.bottom_margin.get());
            self.fill_info(bp, game_id);
            return;
        }
        if !animate || bp.reduce_motion() || !self.bottom.is_mapped() {
            self.fade_token.set(self.fade_token.get() + 1);
            stop_animation(&self.fade);
            *self.pending_info.borrow_mut() = None;
            self.info_transition.set(false);
            self.fill_info(bp, game_id);
            self.bottom.set_opacity(1.0);
            self.bottom.set_margin_bottom(self.bottom_margin.get());
            return;
        }
        // Fade the previous title/metadata out, swap the content while it is
        // invisible, then bring the new game in from slightly below.
        *self.pending_info.borrow_mut() = Some(game_id.to_string());
        self.info_transition.set(true);
        let token = self.fade_token.get() + 1;
        self.fade_token.set(token);
        stop_animation(&self.fade);
        if self.bottom.opacity() <= 0.01 {
            // Already invisible (rapid navigation): swap immediately instead of
            // animating a fade-out that would not be visible.
            self.commit_info(bp);
            return;
        }
        let bottom = self.bottom.clone();
        let target = adw::CallbackAnimationTarget::new(move |value| bottom.set_opacity(value));
        let animation =
            adw::TimedAnimation::new(&self.bottom, self.bottom.opacity(), 0.0, 240, target);
        let cell = self.fade_token.clone();
        let weak = Rc::downgrade(bp);
        animation.connect_done(move |_| {
            if cell.get() != token {
                return;
            }
            if let Some(bp) = weak.upgrade() {
                bp.home.commit_info(&bp);
            }
        });
        animation.play();
        *self.fade.borrow_mut() = Some(animation);
    }

    /// Applies the content prepared by the fade-out. Only called from the
    /// animation completion, once the old labels are fully transparent.
    fn commit_info(&self, bp: &Rc<BigPicture>) {
        let Some(game_id) = self.pending_info.borrow_mut().take() else {
            return;
        };
        self.fill_info(bp, &game_id);
        // Let the old hero (whose artwork often has a readable title) finish
        // stepping aside before the new title fades in.
        let token = self.fade_token.get();
        let weak = Rc::downgrade(bp);
        let cell = self.fade_token.clone();
        glib::timeout_add_local_once(Duration::from_millis(80), move || {
            if cell.get() != token {
                return;
            }
            if let Some(bp) = weak.upgrade() {
                bp.home.fade_info_in(&bp, token);
            }
        });
    }

    fn fade_info_in(&self, bp: &Rc<BigPicture>, token: u64) {
        if token != self.fade_token.get() {
            return;
        }
        if bp.reduce_motion() || !self.bottom.is_mapped() {
            self.bottom.set_opacity(1.0);
            self.bottom.set_margin_bottom(self.bottom_margin.get());
            self.info_transition.set(false);
            return;
        }
        let base = self.bottom_margin.get();
        self.bottom.set_margin_bottom(base + 18);
        let bottom = self.bottom.clone();
        let target = adw::CallbackAnimationTarget::new(move |value| {
            bottom.set_opacity(value);
            bottom.set_margin_bottom(base + ((1.0 - value) * 18.0).round() as i32);
        });
        let animation = adw::TimedAnimation::new(&self.bottom, 0.0, 1.0, 400, target);
        let weak = Rc::downgrade(bp);
        let cell = self.fade_token.clone();
        animation.connect_done(move |_| {
            if cell.get() != token {
                return;
            }
            if let Some(bp) = weak.upgrade() {
                bp.home.info_transition.set(false);
            }
        });
        animation.play();
        *self.fade.borrow_mut() = Some(animation);
    }

    fn fill_info(&self, bp: &Rc<BigPicture>, game_id: &str) {
        let Some(game) = bp.ui.state.borrow().library.game(game_id).cloned() else {
            return;
        };
        *self.displayed_info.borrow_mut() = Some(game_id.to_string());
        self.title.set_label(&game.name);
        let last = if game.last_played > 0 {
            format_timestamp(game.last_played, bp.lang())
                .map(|date| format!("{}: {date}", i18n::tr(bp.lang(), "bp_last_played")))
                .unwrap_or_default()
        } else {
            i18n::tr(bp.lang(), "bp_never_played").to_string()
        };
        let source = match game.source {
            rogue_launcher_core::model::Source::Steam => i18n::tr(bp.lang(), "steam"),
            rogue_launcher_core::model::Source::Epic => i18n::tr(bp.lang(), "epic"),
            rogue_launcher_core::model::Source::Local => i18n::tr(bp.lang(), "local_single"),
        };
        let platform = i18n::tr(
            bp.lang(),
            if game.is_windows() {
                "windows"
            } else {
                "linux"
            },
        );
        self.meta
            .set_label(&format!("{source}  ·  {platform}  ·  {last}"));
        self.update_status_visuals(bp, &game);
        let paths = bp.asset_paths(game_id);
        self.logo
            .set_logo(paths.logo.as_deref(), bp.reduce_motion());
        self.more.set_sensitive(true);
    }

    fn update_status_visuals(&self, bp: &Rc<BigPicture>, game: &Game) {
        let current = bp.ui.game_status(&game.id);
        let visual = status::visual(bp.lang(), current);
        for class in status::CLASSES {
            self.status.remove_css_class(class);
        }
        self.status.add_css_class(visual.class);
        self.status.set_label(visual.text);
        let visible = !visual.idle;
        let was_visible = self.status_visible.replace(visible);
        self.status.set_visible(visible);
        if !visible {
            stop_animation(&self.status_fade);
            self.status.set_opacity(1.0);
        } else if !was_visible && !bp.reduce_motion() && self.status.is_mapped() {
            stop_animation(&self.status_fade);
            self.status.set_opacity(0.0);
            let status = self.status.clone();
            let target = adw::CallbackAnimationTarget::new(move |value| status.set_opacity(value));
            let animation = adw::TimedAnimation::new(&self.status, 0.0, 1.0, 280, target);
            animation.play();
            *self.status_fade.borrow_mut() = Some(animation);
        }
        self.play.set_label(visual.play_label);
        self.play.set_sensitive(visual.play_enabled);
    }

    pub(crate) fn update_statuses(&self, bp: &Rc<BigPicture>) {
        if let Some(id) = self.info_game.borrow().clone()
            && let Some(game) = bp.ui.state.borrow().library.game(&id)
        {
            self.update_status_visuals(bp, game);
        }
    }

    pub(crate) fn apply_artwork(&self, bp: &Rc<BigPicture>, game_id: &str, paths: &ArtworkPaths) {
        if let Some(icon) = paths.icon.as_deref()
            && let Some(card) = self.cards_by_id.borrow().get(game_id)
        {
            card.apply_icon(icon);
        }
        if self.info_game.borrow().as_deref() == Some(game_id) {
            self.logo
                .set_logo(paths.logo.as_deref(), bp.reduce_motion());
        }
    }

    pub(crate) fn apply_thumbnail(&self, game_id: &str, generation: u64, path: Option<&Path>) {
        if let Some(path) = path
            && let Some(card) = self.cards_by_id.borrow().get(game_id)
            && card.generation() == generation
        {
            card.apply_thumbnail(path);
        }
    }

    pub(crate) fn refresh_game(&self, bp: &Rc<BigPicture>, game_id: &str) {
        let Some(game) = bp.ui.state.borrow().library.game(game_id).cloned() else {
            return;
        };
        let size = bp.size.get();
        if let Some(card) = self.cards_by_id.borrow().get(game_id).cloned() {
            card.reload(bp, &game, size.icon_size);
            if let Some(icon) = bp.asset_paths(game_id).icon {
                card.set_asset_icon(&icon);
            }
        }
        if self.info_game.borrow().as_deref() == Some(game_id) {
            self.show_info_inner(bp, game_id, false);
        }
        if self.selected_id().as_deref() == Some(game_id) {
            self.set_card_title(bp, game_id);
        }
    }

    fn clear_info(&self) {
        self.cancel_preview();
        self.abort_info_transition();
        *self.info_game.borrow_mut() = None;
        *self.displayed_info.borrow_mut() = None;
        *self.background_game.borrow_mut() = None;
        *self.pending_info.borrow_mut() = None;
        self.info_transition.set(false);
        self.clear_card_title();
        self.fade_token.set(self.fade_token.get() + 1);
        stop_animation(&self.fade);
        self.title.set_label("");
        self.meta.set_label("");
        self.status.set_visible(false);
        self.status_visible.set(false);
        stop_animation(&self.status_fade);
        self.status.set_opacity(1.0);
        self.logo.set_logo(None, true);
        self.bottom.set_opacity(1.0);
    }
}
