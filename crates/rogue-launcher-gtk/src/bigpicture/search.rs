// SPDX-License-Identifier: GPL-3.0-or-later

//! Fullscreen global search with an in-app virtual keyboard.
//!
//! The Library keeps no search entry of its own: this overlay is the single
//! search surface, reachable from the top bar with A, Y, keyboard or mouse.
//! Filtering is a pure, debounced pass over the already loaded library, so a
//! controller-driven keyboard never blocks the main loop.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::prelude::*;

use rogue_launcher_core::i18n::{self, Lang};
use rogue_launcher_core::model::Game;

use crate::app::AppState;
use crate::dynamic_theme::Palette;
use crate::gamepad::Direction;
use crate::jobs::CoverTarget;

use super::home::content_padding;
use super::layers::stop_animation;
use super::{BigPicture, apply_focus_bleed};

const FADE_MS: u32 = 160;
const DEBOUNCE_MS: u64 = 130;
const MAX_RESULTS: usize = 40;
const KEY_GAP: i32 = 10;
const RESULT_GAP: i32 = 12;
const KEY_W: i32 = 64;
const KEY_H: i32 = 68;
/// Single-line title height under every cover. Long names never wrap, so the
/// text sits right under the artwork instead of floating in a reserved
/// two-line box.
const TITLE_HEIGHT: i32 = 22;
/// Gap between the cover and its title.
const TITLE_GAP: i32 = 4;
/// Ring and 1.05 focus-scale headroom around the cover.
const RING_HEADROOM: i32 = 16;
const COVER_MIN_H: i32 = 225;
/// Bottom gap of the keyboard panel, same role as the app content margins.
const SEARCH_KEYBOARD_BOTTOM_MARGIN: i32 = 48;
const COVER_MAX_H: i32 = 360;

/// Symbolic icon or short glyph for an action key. `Symbols` stays textual:
/// no symbolic icon communicates "switch to numbers/symbols" clearly.
fn action_icon(key: &Key, lang: Lang) -> gtk::Widget {
    match key {
        Key::Space => symbolic_image("space-symbolic"),
        Key::Backspace => symbolic_image("edit-delete-symbolic"),
        Key::Clear => symbolic_image("user-trash-symbolic"),
        Key::Shift => symbolic_image("go-up-symbolic"),
        Key::Symbols => gtk::Label::builder()
            .label(action_symbols_label(false, lang))
            .css_classes(["bp-search-symbols-label"])
            .build()
            .upcast::<gtk::Widget>(),
        Key::Go => symbolic_image("go-next-symbolic"),
        Key::Char(_) => gtk::Label::builder()
            .label("")
            .build()
            .upcast::<gtk::Widget>(),
    }
}

fn symbolic_image(name: &str) -> gtk::Widget {
    gtk::Image::builder()
        .icon_name(name)
        .pixel_size(20)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build()
        .upcast()
}

fn action_symbols_label(symbols: bool, _lang: Lang) -> &'static str {
    if symbols { "ABC" } else { "123" }
}

fn action_tooltip(key: &Key, lang: Lang) -> &'static str {
    match key {
        Key::Space => i18n::tr(lang, "bp_search_space"),
        Key::Backspace => i18n::tr(lang, "bp_search_backspace"),
        Key::Clear => i18n::tr(lang, "bp_search_clear"),
        Key::Shift => i18n::tr(lang, "bp_search_shift"),
        Key::Symbols => i18n::tr(lang, "bp_search_symbols"),
        Key::Go => i18n::tr(lang, "bp_search_go"),
        Key::Char(_) => "",
    }
}

#[derive(Clone, Copy)]
enum Key {
    Char(&'static str),
    Space,
    Backspace,
    Clear,
    Shift,
    Symbols,
    Go,
}

const LETTERS: [&[Key]; 5] = [
    &[
        Key::Char("q"),
        Key::Char("w"),
        Key::Char("e"),
        Key::Char("r"),
        Key::Char("t"),
        Key::Char("y"),
        Key::Char("u"),
        Key::Char("i"),
        Key::Char("o"),
        Key::Char("p"),
    ],
    &[
        Key::Char("a"),
        Key::Char("s"),
        Key::Char("d"),
        Key::Char("f"),
        Key::Char("g"),
        Key::Char("h"),
        Key::Char("j"),
        Key::Char("k"),
        Key::Char("l"),
        Key::Char("ù"),
    ],
    &[
        Key::Char("z"),
        Key::Char("x"),
        Key::Char("c"),
        Key::Char("v"),
        Key::Char("b"),
        Key::Char("n"),
        Key::Char("m"),
        Key::Char("à"),
        Key::Char("è"),
        Key::Char("é"),
    ],
    &[
        Key::Char("ì"),
        Key::Char("ò"),
        Key::Char("+"),
        Key::Char("-"),
        Key::Char("'"),
        Key::Char("?"),
        Key::Char("!"),
        Key::Char("."),
        Key::Char(","),
        Key::Char(":"),
    ],
    &[
        Key::Space,
        Key::Backspace,
        Key::Clear,
        Key::Shift,
        Key::Symbols,
        Key::Go,
    ],
];

const SYMBOLS: [&[Key]; 5] = [
    &[
        Key::Char("1"),
        Key::Char("2"),
        Key::Char("3"),
        Key::Char("4"),
        Key::Char("5"),
        Key::Char("6"),
        Key::Char("7"),
        Key::Char("8"),
        Key::Char("9"),
        Key::Char("0"),
    ],
    &[
        Key::Char("&"),
        Key::Char("@"),
        Key::Char("#"),
        Key::Char("€"),
        Key::Char("%"),
        Key::Char("("),
        Key::Char(")"),
        Key::Char("="),
        Key::Char("/"),
        Key::Char("*"),
    ],
    &[
        Key::Char(":"),
        Key::Char(";"),
        Key::Char("\""),
        Key::Char("_"),
        Key::Char("|"),
        Key::Char("["),
        Key::Char("]"),
        Key::Char("{"),
        Key::Char("}"),
        Key::Char("™"),
    ],
    &[
        Key::Char("°"),
        Key::Char("<"),
        Key::Char(">"),
        Key::Char("^"),
        Key::Char("~"),
        Key::Char("§"),
        Key::Char("©"),
        Key::Char("."),
        Key::Char(","),
        Key::Char("ù"),
    ],
    &[
        Key::Space,
        Key::Backspace,
        Key::Clear,
        Key::Shift,
        Key::Symbols,
        Key::Go,
    ],
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Key(usize),
    Result(usize),
}

/// State saved when a result opens a game, so B can return to the exact
/// search context instead of the generic previous screen.
#[derive(Clone, Debug)]
pub(crate) struct SearchSnapshot {
    pub query: String,
    pub result: Option<usize>,
    pub key: usize,
    pub scroll: f64,
    pub shift: bool,
    pub symbols: bool,
}

/// Case- and accent-insensitive folding used by the search filter.
pub(crate) fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ä' | 'ã' => 'a',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ò' | 'ó' | 'ô' | 'ö' | 'õ' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            '™' | '®' | '©' => ' ',
            _ => c,
        })
        .collect()
}

/// Test-only convenience over the folded cache used by `update_results`.
#[cfg(test)]
pub(crate) fn matches(game: &Game, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    fold(&game.name).contains(needle) || fold(game.search_title()).contains(needle)
}

/// Result tile: square-cropped 2:3 cover with its title below the artwork,
/// matching the Library's geometry without painting the title over the cover.
struct ResultCard {
    button: gtk::Button,
    cover: gtk::Overlay,
    picture: gtk::Picture,
    placeholder: gtk::Box,
    title: gtk::Label,
    title_area: gtk::Overlay,
    marquee: RefCell<Option<glib::SourceId>>,
    reduce_motion: Cell<bool>,
    game_id: RefCell<Option<String>>,
    bound_key: RefCell<Option<(String, i32, i32)>>,
    generation: Cell<u64>,
    width: Cell<i32>,
    height: Cell<i32>,
}

impl ResultCard {
    fn new(width: i32, height: i32) -> Self {
        let button = gtk::Button::builder()
            .css_classes(["bp-search-result"])
            .build();
        button.set_focus_on_click(true);
        button.set_size_request(width, -1);
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .width_request(width)
            .height_request(height)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Fill)
            .css_classes(["bp-search-result-cover", "bp-focus"])
            .build();
        let placeholder = gtk::Box::builder()
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Fill)
            .css_classes(["bp-cover-placeholder"])
            .build();
        let icon = gtk::Image::builder()
            .icon_name("game-controller-symbolic")
            .pixel_size(42)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .vexpand(true)
            .build();
        placeholder.append(&icon);
        let placeholder_ref = placeholder.clone();
        picture.connect_paintable_notify(move |picture| {
            placeholder_ref.set_visible(picture.paintable().is_none());
        });
        // Same guard as the grid cards: a bigger thumbnail for the same game
        // (the Detail asks for one) must not widen the result tile.
        let cover = super::cards::cover_frame(&picture);
        cover.set_size_request(width, height);
        cover.add_overlay(&placeholder);
        cover.set_measure_overlay(&placeholder, false);
        let title = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Center)
            .height_request(TITLE_HEIGHT)
            .wrap(false)
            .lines(1)
            .css_classes(["bp-search-result-title"])
            .build();
        // One line, clipped at the tile edge: the marquee slides the full
        // label only while the card has focus. The label is a non-measured
        // overlay child, so a long title can never widen the tile (the
        // Library's hover marquee, driven by focus here).
        let title_area = gtk::Overlay::builder()
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .width_request(width)
            .height_request(TITLE_HEIGHT)
            .overflow(gtk::Overflow::Hidden)
            .build();
        title_area.set_child(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));
        title_area.add_overlay(&title);
        title_area.set_measure_overlay(&title, false);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(TITLE_GAP)
            .halign(gtk::Align::Start)
            .hexpand(false)
            .build();
        content.append(&cover);
        content.append(&title_area);
        button.set_child(Some(&content));
        Self {
            button,
            cover,
            picture,
            placeholder,
            title,
            title_area,
            marquee: RefCell::new(None),
            reduce_motion: Cell::new(false),
            game_id: RefCell::new(None),
            bound_key: RefCell::new(None),
            generation: Cell::new(0),
            width: Cell::new(width),
            height: Cell::new(height),
        }
    }

    /// Marquee lives on the card, not on its own widget tree, so recycled
    /// cards keep a single connection.
    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.button
            .connect_notify_local(Some("has-focus"), move |button, _| {
                let Some(card) = weak.upgrade() else {
                    return;
                };
                card.stop_marquee();
                if button.has_focus() {
                    card.start_marquee();
                } else {
                    card.title.set_margin_start(0);
                }
            });
    }

    fn stop_marquee(&self) {
        if let Some(source) = self.marquee.borrow_mut().take() {
            source.remove();
        }
    }

    /// Restarts the focus marquee from the beginning. Idempotent: used after
    /// the overlay is remapped, where the tile is already focused and GTK does
    /// not emit a new `has-focus` notification.
    pub(crate) fn refresh_marquee(self: &Rc<Self>) {
        self.stop_marquee();
        self.title.set_margin_start(0);
        if self.button.has_focus() {
            self.start_marquee();
        }
    }

    /// Scrolls the title from left to right when it does not fit, with the
    /// same end/loop pauses as the desktop Library tile.
    fn start_marquee(self: &Rc<Self>) {
        if self.reduce_motion.get() {
            return;
        }
        let label_w = self.title.measure(gtk::Orientation::Horizontal, -1).1 as f64;
        let range = (label_w - self.width.get() as f64).max(0.0);
        if range <= 2.0 {
            return;
        }
        const FRAME_MS: u64 = 33;
        const END_PAUSE_TICKS: u32 = 60;
        const LOOP_PAUSE_TICKS: u32 = 15;
        #[derive(Clone, Copy)]
        enum Phase {
            Scrolling,
            EndPause,
            LoopPause,
        }
        let phase = Rc::new(Cell::new(Phase::Scrolling));
        let ticks = Rc::new(Cell::new(0u32));
        let offset = Rc::new(Cell::new(0.0f64));
        let weak = Rc::downgrade(self);
        let source = glib::timeout_add_local(Duration::from_millis(FRAME_MS), move || {
            let Some(card) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let tick = ticks.get() + 1;
            ticks.set(tick);
            match phase.get() {
                Phase::Scrolling => {
                    let next = offset.get() + 1.0;
                    if next >= range {
                        offset.set(range);
                        phase.set(Phase::EndPause);
                        ticks.set(0);
                    } else {
                        offset.set(next);
                    }
                }
                Phase::EndPause => {
                    if tick >= END_PAUSE_TICKS {
                        offset.set(0.0);
                        phase.set(Phase::LoopPause);
                        ticks.set(0);
                    }
                }
                Phase::LoopPause => {
                    if tick >= LOOP_PAUSE_TICKS {
                        phase.set(Phase::Scrolling);
                        ticks.set(0);
                    }
                }
            }
            card.title.set_margin_start(-offset.get().round() as i32);
            glib::ControlFlow::Continue
        });
        *self.marquee.borrow_mut() = Some(source);
    }

    fn resize(&self, bp: &Rc<BigPicture>, width: i32, height: i32) {
        self.width.set(width);
        self.height.set(height);
        self.button.set_size_request(width, -1);
        self.cover.set_size_request(width, height);
        self.picture.set_size_request(width, height);
        self.title_area.set_width_request(width);
        self.title_area.set_height_request(TITLE_HEIGHT);
        let id = self.game_id.borrow().clone();
        if let Some(id) = id
            && let Some(game) = bp.ui.state.borrow().library.game(&id).cloned()
        {
            self.bind(bp, &game, width, height);
        }
    }

    fn bind(&self, bp: &Rc<BigPicture>, game: &Game, width: i32, height: i32) {
        *self.game_id.borrow_mut() = Some(game.id.clone());
        self.title.set_label(&game.name);
        self.reduce_motion.set(bp.reduce_motion());
        self.button.set_tooltip_text(Some(&game.name));
        // Same game and size as last bind with a picture already present:
        // keep the texture instead of clearing to the placeholder and
        // re-requesting the identical thumbnail on every keystroke.
        let key = (game.id.clone(), width, height);
        let same = self
            .bound_key
            .borrow()
            .as_ref()
            .is_some_and(|current| current == &key)
            && self.picture.paintable().is_some();
        if same {
            return;
        }
        *self.bound_key.borrow_mut() = Some(key);
        self.picture.set_paintable(None::<&gtk::gdk::Texture>);
        self.picture.set_file(None::<&gio::File>);
        self.placeholder.set_visible(true);
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let Some(path) = bp.ui.cover_path_for_game(game, false) else {
            return;
        };
        let scale = bp.ui.thumb_scale();
        bp.ui.request_cover_thumb(
            CoverTarget::BigPicture(game.id.clone()),
            generation,
            &path,
            (width * scale).max(1) as u32,
            (height * scale).max(1) as u32,
        );
    }

    fn game_id(&self) -> Option<String> {
        self.game_id.borrow().clone()
    }

    fn generation(&self) -> u64 {
        self.generation.get()
    }

    fn apply_thumbnail(&self, path: &Path) {
        self.picture.set_file(Some(&gio::File::for_path(path)));
    }

    fn unbind(&self) {
        self.stop_marquee();
        self.title.set_margin_start(0);
        self.generation.set(self.generation.get() + 1);
        self.game_id.borrow_mut().take();
        self.title.set_label("");
        // The picture and bound_key stay: pooled cards are detached from
        // the grid while pooled, and rebinding the same game/size then
        // reuses the texture instead of flashing the placeholder.
    }
}

/// Horizontal comfort-zone scroll target. `scroll` is the current adjustment
/// value, `viewport_w` its page size and `upper` the maximum scroll value.
/// Returns `None` when the card is already fully inside the comfort zone, so a
/// held key or stick cannot accumulate extra scroll.
fn scroll_target(
    card_x: f64,
    card_w: f64,
    scroll: f64,
    viewport_w: f64,
    margin: f64,
    upper: f64,
) -> Option<f64> {
    if viewport_w <= 0.0 {
        return None;
    }
    let target = if card_x < scroll + margin {
        card_x - margin
    } else if card_x + card_w > scroll + viewport_w - margin {
        card_x + card_w + margin - viewport_w
    } else {
        return None;
    };
    Some(target.clamp(0.0, upper.max(0.0)))
}

/// Content x of the card at `index`. `inset` is the rail's leading padding
/// (`content_padding + FOCUS_BLEED`): without it the comfort zone was computed
/// as if the rail started at the screen edge.
fn card_offset(index: usize, inset: f64, card_w: f64) -> f64 {
    inset + index as f64 * (card_w + RESULT_GAP as f64)
}

/// (library generation, folded entries) for the search title cache.
type FoldCache = (u64, Vec<(String, String, String)>);

pub(crate) struct SearchOverlay {
    pub(crate) root: gtk::Overlay,
    panel: gtk::Box,
    header: gtk::Box,
    entry: gtk::Entry,
    clear: gtk::Button,
    count: gtk::Label,
    keys: Vec<gtk::Button>,
    keyboard: gtk::Grid,
    actions: gtk::Grid,
    keyboard_panel: gtk::Box,
    results: gtk::Grid,
    results_scroll: gtk::ScrolledWindow,
    results_stack: gtk::Stack,
    empty: gtk::Box,
    fade_left: gtk::Box,
    fade_right: gtk::Box,
    cards: RefCell<Vec<Rc<ResultCard>>>,
    card_pool: RefCell<Vec<Rc<ResultCard>>>,
    filtered: RefCell<Vec<String>>,
    /// Folded (name, search title) per visible game, rebuilt only when the
    /// library generation changes instead of folding every title per keystroke.
    fold_cache: RefCell<FoldCache>,
    match_count: Cell<usize>,
    card_w: Cell<i32>,
    card_h: Cell<i32>,
    rail_h: Cell<i32>,
    content_start: Cell<i32>,
    focus: Cell<Focus>,
    last_key: Cell<usize>,
    preferred_col: Cell<f64>,
    /// Remembers a result by game id, not by index, so filter updates and
    /// resizes cannot make the keyboard-to-rail jump land on another game.
    last_card_id: RefCell<Option<String>>,
    shift: Cell<bool>,
    symbols: Cell<bool>,
    debounce: RefCell<Option<glib::SourceId>>,
    fade: RefCell<Option<adw::TimedAnimation>>,
    rail_fade: RefCell<Option<adw::TimedAnimation>>,
    scroll_animation: RefCell<Option<adw::TimedAnimation>>,
    palette_provider: gtk::CssProvider,
    palette_animation: RefCell<Option<adw::TimedAnimation>>,
    palette_debounce: RefCell<Option<glib::SourceId>>,
    palette: Cell<Palette>,
    palette_game: RefCell<Option<String>>,
    visible: Cell<bool>,
    weak_bp: RefCell<Option<Weak<BigPicture>>>,
    weak_self: RefCell<Option<Weak<Self>>>,
}

impl SearchOverlay {
    pub(crate) fn new(lang: Lang) -> Self {
        let root = gtk::Overlay::builder()
            .visible(false)
            .opacity(0.0)
            .hexpand(true)
            .vexpand(true)
            .build();
        let scrim = gtk::Box::builder()
            .css_classes(["bp-search-scrim"])
            .hexpand(true)
            .vexpand(true)
            .build();
        root.add_overlay(&scrim);

        let panel = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(0)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Fill)
            .hexpand(true)
            .vexpand(true)
            .css_classes(["bp-search-panel"])
            .build();
        // Only the rail escapes the content axis; other blocks get margins.
        root.add_overlay(&panel);

        // The clear button lives inside the field, not next to it. The entry
        // must be the Overlay's main child, otherwise the field measures zero
        // height and the keyboard overlaps it.
        let entry = gtk::Entry::builder()
            .placeholder_text(i18n::tr(lang, "bp_search_global_placeholder"))
            .hexpand(true)
            .css_classes(["bp-search-entry"])
            .build();
        entry.set_icon_from_icon_name(
            gtk::EntryIconPosition::Primary,
            Some("system-search-symbolic"),
        );
        let field = gtk::Overlay::builder()
            .child(&entry)
            .hexpand(true)
            .halign(gtk::Align::Fill)
            .build();
        let clear = gtk::Button::builder()
            .icon_name("edit-clear-symbolic")
            .tooltip_text(i18n::tr(lang, "bp_search_clear"))
            .halign(gtk::Align::End)
            .valign(gtk::Align::Center)
            .margin_end(10)
            .visible(false)
            .css_classes(["bp-search-clear", "circular"])
            .build();
        field.add_overlay(&clear);
        let header = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .halign(gtk::Align::Fill)
            .margin_bottom(24)
            .build();
        header.append(&field);

        let count = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .halign(gtk::Align::Start)
            .margin_bottom(16)
            .css_classes(["bp-search-count"])
            .build();

        // Single horizontal rail: one row of fixed-size cards, scrolled only
        // on X. A Grid keeps each button directly focusable.
        let results = gtk::Grid::builder()
            .column_homogeneous(false)
            .row_homogeneous(true)
            .column_spacing(RESULT_GAP)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .margin_top(4)
            .margin_bottom(16)
            .css_classes(["bp-search-results"])
            .build();
        let results_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(false)
            .hexpand(true)
            .vexpand(false)
            .child(&results)
            .build();
        results_scroll.set_size_request(-1, 292);
        apply_focus_bleed(&results_scroll, results.upcast_ref::<gtk::Widget>());
        crate::smooth_scroll::install(&results_scroll);
        let empty = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .vexpand(true)
            .css_classes(["bp-search-empty"])
            .build();
        let empty_icon = gtk::Image::builder()
            .icon_name("system-search-symbolic")
            .pixel_size(48)
            .build();
        let empty_label = gtk::Label::builder()
            .label(i18n::tr(lang, "no_matches"))
            .css_classes(["bp-empty"])
            .build();
        let empty_hint = gtk::Label::builder()
            .label(i18n::tr(lang, "bp_search_empty_hint"))
            .css_classes(["bp-search-empty-hint"])
            .build();
        empty.append(&empty_icon);
        empty.append(&empty_label);
        empty.append(&empty_hint);
        let results_stack = gtk::Stack::builder()
            .hhomogeneous(true)
            .vhomogeneous(true)
            .hexpand(true)
            .vexpand(false)
            .build();
        results_stack.set_size_request(-1, 292);
        results_stack.add_named(&results_scroll, Some("results"));
        results_stack.add_named(&empty, Some("empty"));
        let results_area = gtk::Overlay::builder()
            .child(&results_stack)
            .hexpand(true)
            .vexpand(false)
            .build();
        let fade_left = gtk::Box::builder()
            .width_request(80)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Fill)
            .can_target(false)
            .visible(false)
            .css_classes(["bp-search-fade-left"])
            .build();
        let fade_right = gtk::Box::builder()
            .width_request(80)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Fill)
            .can_target(false)
            .css_classes(["bp-search-fade-right"])
            .build();
        results_area.add_overlay(&fade_left);
        results_area.add_overlay(&fade_right);

        let spacer = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .hexpand(true)
            .vexpand(true)
            .build();

        // Full-width keyboard anchored at the bottom of the content column.
        let keyboard_panel = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(16)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::End)
            .margin_top(24)
            .margin_bottom(0)
            .css_classes(["bp-search-keyboard-panel"])
            .build();
        let keyboard = gtk::Grid::builder()
            .row_spacing(KEY_GAP)
            .column_spacing(KEY_GAP)
            .row_homogeneous(true)
            .column_homogeneous(true)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::End)
            .hexpand(true)
            .css_classes(["bp-search-keyboard"])
            .build();
        let actions = gtk::Grid::builder()
            .column_homogeneous(true)
            .row_homogeneous(true)
            .column_spacing(KEY_GAP)
            .row_spacing(KEY_GAP)
            .halign(gtk::Align::Fill)
            .hexpand(true)
            .css_classes(["bp-search-key-actions"])
            .build();
        let mut keys = Vec::new();
        let mut action_col = 0;
        for (row, defs) in LETTERS.iter().enumerate() {
            for (col, key) in defs.iter().enumerate() {
                let is_action = row + 1 == LETTERS.len();
                let mut classes = vec!["bp-search-key", "bp-icon-button"];
                if is_action {
                    classes.push("bp-search-action");
                    if matches!(key, Key::Go) {
                        classes.push("bp-search-go");
                    }
                }
                let button = gtk::Button::builder().css_classes(classes).build();
                button.set_size_request(KEY_W, KEY_H);
                button.set_hexpand(true);
                if is_action {
                    let child = action_icon(key, lang);
                    button.set_child(Some(&child));
                    button.set_tooltip_text(Some(action_tooltip(key, lang)));
                    let (col, span) = match action_col {
                        0 => (0, 4),
                        1 => (4, 1),
                        2 => (5, 1),
                        3 => (6, 1),
                        4 => (7, 1),
                        _ => (8, 2),
                    };
                    actions.attach(&button, col, 0, span, 1);
                    action_col += 1;
                } else {
                    keyboard.attach(&button, col as i32, row as i32, 1, 1);
                }
                keys.push(button);
            }
        }
        keyboard_panel.append(&keyboard);
        keyboard_panel.append(&actions);

        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .build();
        body.append(&header);
        body.append(&count);
        body.append(&results_area);
        body.append(&spacer);
        body.append(&keyboard_panel);
        panel.append(&body);

        let palette_provider = gtk::CssProvider::new();
        palette_provider.load_from_string(&Palette::default().search_css());

        let overlay = Self {
            root,
            panel,
            header,
            entry,
            clear,
            count,
            keys,
            keyboard,
            actions,
            keyboard_panel,
            results,
            results_scroll,
            results_stack,
            empty,
            fade_left,
            fade_right,
            cards: RefCell::new(Vec::new()),
            card_pool: RefCell::new(Vec::new()),
            filtered: RefCell::new(Vec::new()),
            fold_cache: RefCell::new((u64::MAX, Vec::new())),
            match_count: Cell::new(0),
            card_w: Cell::new(150),
            card_h: Cell::new(225),
            rail_h: Cell::new(292),
            content_start: Cell::new(48),
            focus: Cell::new(Focus::Key(0)),
            last_key: Cell::new(5),
            preferred_col: Cell::new(4.5),
            last_card_id: RefCell::new(None),
            shift: Cell::new(false),
            symbols: Cell::new(false),
            debounce: RefCell::new(None),
            fade: RefCell::new(None),
            rail_fade: RefCell::new(None),
            scroll_animation: RefCell::new(None),
            palette_provider,
            palette_animation: RefCell::new(None),
            palette_debounce: RefCell::new(None),
            palette: Cell::new(Palette::default()),
            palette_game: RefCell::new(None),
            visible: Cell::new(false),
            weak_bp: RefCell::new(None),
            weak_self: RefCell::new(None),
        };
        overlay.apply_key_labels(lang);
        overlay
    }

    pub(crate) fn connect(self: &Rc<Self>, bp: &Rc<BigPicture>) {
        *self.weak_bp.borrow_mut() = Some(Rc::downgrade(bp));
        *self.weak_self.borrow_mut() = Some(Rc::downgrade(self));
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &self.palette_provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 4,
            );
        }
        let weak = Rc::downgrade(self);
        self.entry.connect_changed(move |_| {
            let Some(search) = weak.upgrade() else {
                return;
            };
            search.clear.set_visible(!search.entry.text().is_empty());
            search.last_card_id.borrow_mut().take();
            if let Some(source) = search.debounce.borrow_mut().take() {
                source.remove();
            }
            let weak = Rc::downgrade(&search);
            let source =
                glib::timeout_add_local_once(Duration::from_millis(DEBOUNCE_MS), move || {
                    let Some(search) = weak.upgrade() else {
                        return;
                    };
                    search.debounce.borrow_mut().take();
                    search.update_results();
                });
            *search.debounce.borrow_mut() = Some(source);
        });

        let weak = Rc::downgrade(self);
        self.results_scroll
            .hadjustment()
            .connect_value_changed(move |_| {
                if let Some(search) = weak.upgrade() {
                    search.update_fades();
                }
            });

        let weak = Rc::downgrade(self);
        self.clear.connect_clicked(move |_| {
            if let Some(search) = weak.upgrade() {
                search.entry.set_text("");
                search.entry.grab_focus();
            }
        });

        for (index, key) in self.keys.iter().enumerate() {
            let weak = Rc::downgrade(self);
            key.connect_clicked(move |_| {
                if let Some(search) = weak.upgrade() {
                    search.focus.set(Focus::Key(index));
                    search.press_key(index);
                }
            });
        }
    }

    fn bp(&self) -> Option<Rc<BigPicture>> {
        self.weak_bp.borrow().as_ref().and_then(Weak::upgrade)
    }

    /// Reuses the app's shared content axis: the same `content_padding` and
    /// `MAX_CONTENT_WIDTH` as the top bar, Home and Library.
    fn apply_layout(&self, window_width: i32, window_height: i32) {
        let pad = content_padding(window_width).round() as i32;
        self.content_start.set(pad);
        // The rail (panel/body/results_area) is full-bleed; only the other
        // blocks carry the shared content margins.
        self.panel.set_margin_start(0);
        self.panel.set_margin_end(0);
        self.panel.set_margin_top(48);
        self.panel.set_margin_bottom(SEARCH_KEYBOARD_BOTTOM_MARGIN);
        self.panel.set_width_request(-1);
        for block in [
            self.header.upcast_ref::<gtk::Widget>(),
            self.count.upcast_ref::<gtk::Widget>(),
            self.keyboard_panel.upcast_ref::<gtk::Widget>(),
            self.empty.upcast_ref::<gtk::Widget>(),
        ] {
            block.set_margin_start(pad);
            block.set_margin_end(pad);
        }
        // First/last card rest on the content axis; bleed space still allows
        // the focus ring and 1.05 scale to draw past it.
        self.results.set_margin_start(pad + super::FOCUS_BLEED);
        self.results.set_margin_end(pad + super::FOCUS_BLEED);

        // Both keyboard grids fill the content width: homogeneous columns,
        // no centred inner box and no fixed per-key width.
        self.keyboard.set_width_request(-1);
        self.actions.set_width_request(-1);
        self.keyboard_panel.set_width_request(-1);
        self.keyboard_panel.set_height_request(-1);

        // Cover size is derived from the space actually available between the
        // heading and the bottom-anchored keyboard.
        let keyboard_h = 4 * KEY_H + 3 * KEY_GAP + KEY_H + KEY_GAP + 2 * 18 + 24;
        let top_overhead = 48 + 60 + 24 + 19 + 16 + 24;
        let available =
            (window_height - top_overhead - SEARCH_KEYBOARD_BOTTOM_MARGIN - keyboard_h).max(160);
        let cover_h = (available - TITLE_HEIGHT - RING_HEADROOM).clamp(COVER_MIN_H, COVER_MAX_H);
        let cover_w = ((cover_h as f64 * 2.0 / 3.0).round() as i32).max(150);
        let rail_h = cover_h + TITLE_HEIGHT + RING_HEADROOM;
        let old_w = self.card_w.replace(cover_w);
        let old_h = self.card_h.replace(cover_h);
        if (old_w != cover_w || old_h != cover_h)
            && let Some(bp) = self.bp()
        {
            for card in self
                .cards
                .borrow()
                .iter()
                .chain(self.card_pool.borrow().iter())
            {
                card.resize(&bp, cover_w, cover_h);
            }
        }
        self.rail_h.set(rail_h);
        self.results_scroll.set_size_request(-1, rail_h);
        self.results_stack.set_size_request(-1, rail_h);
    }

    pub(crate) fn show(&self) {
        if let Some(bp) = self.bp() {
            self.apply_layout(bp.ui.window.width(), bp.ui.window.height());
        }
        stop_animation(&self.fade);
        self.visible.set(true);
        if let Some(bp) = self.bp() {
            bp.set_search_background_interactive(false);
        }
        self.root.set_visible(true);
        self.entry.set_text("");
        self.focus.set(Focus::Key(0));
        self.set_palette_game(None, true);
        self.update_results();
        self.apply_fade(0.0, 1.0);
        self.entry.grab_focus();
    }

    pub(crate) fn snapshot(&self) -> SearchSnapshot {
        SearchSnapshot {
            query: self.entry.text().to_string(),
            result: match self.focus.get() {
                Focus::Result(index) => Some(index),
                Focus::Key(_) => None,
            },
            key: self.last_key.get(),
            scroll: self.results_scroll.hadjustment().value(),
            shift: self.shift.get(),
            symbols: self.symbols.get(),
        }
    }

    /// Reopens the overlay from a saved result context. The overlay widget is
    /// kept alive while the game is shown, so neither the results nor their
    /// cached thumbnails have to be rebuilt from scratch.
    pub(crate) fn restore(&self, saved: &SearchSnapshot) {
        stop_animation(&self.fade);
        self.visible.set(true);
        if let Some(bp) = self.bp() {
            bp.set_search_background_interactive(false);
            self.apply_layout(bp.ui.window.width(), bp.ui.window.height());
        }
        self.root.set_visible(true);
        self.shift.set(saved.shift);
        self.symbols.set(saved.symbols);
        if let Some(lang) = self.bp().map(|bp| bp.lang()) {
            self.apply_key_labels(lang);
        }
        self.entry.set_text(&saved.query);
        self.update_results();
        self.apply_fade(0.0, 1.0);
        if let Some(index) = saved.result {
            self.focus_card_at(index, false);
        } else {
            self.focus_key(saved.key);
        }
        // Restore the exact offset after focusing: the rail must come back
        // where the user left it, even when the focused tile sits at an edge.
        let adjustment = self.results_scroll.hadjustment();
        adjustment.set_value(saved.scroll.min(adjustment.upper()));
        self.update_fades();
    }

    /// True while the text field owns the GTK focus. `GtkEntry` delegates the
    /// focus to its internal `GtkText`, so `entry.has_focus()` alone is always
    /// false and D-pad Down used to walk the on-screen keyboard instead of
    /// entering the results.
    fn entry_focused(&self) -> bool {
        let Some(bp) = self.bp() else {
            return self.entry.has_focus();
        };
        gtk::prelude::RootExt::focus(&bp.ui.window)
            .is_some_and(|focus| focus == self.entry || focus.is_ancestor(&self.entry))
    }

    pub(crate) fn hide(&self) {
        if let Some(source) = self.debounce.borrow_mut().take() {
            source.remove();
        }
        // A tile keeps focus while the overlay is hidden: stop its marquee so
        // no timer keeps running behind the game page.
        for card in self.cards.borrow().iter() {
            card.stop_marquee();
        }
        self.visible.set(false);
        if let Some(bp) = self.bp() {
            bp.set_search_background_interactive(true);
        }
        self.apply_fade(1.0, 0.0);
    }

    fn apply_fade(&self, from: f64, to: f64) {
        stop_animation(&self.fade);
        let reduce = self.bp().is_some_and(|bp| bp.reduce_motion());
        if reduce {
            self.root.set_opacity(to);
            if to == 0.0 {
                self.root.set_visible(false);
            }
            return;
        }
        let root = self.root.clone();
        let target = adw::CallbackAnimationTarget::new(move |value| root.set_opacity(value));
        let animation = adw::TimedAnimation::new(&self.root, from, to, FADE_MS, target);
        if to == 0.0 {
            let root = self.root.clone();
            animation.connect_done(move |_| root.set_visible(false));
        }
        animation.play();
        *self.fade.borrow_mut() = Some(animation);
    }

    fn apply_key_labels(&self, lang: Lang) {
        let rows = if self.symbols.get() {
            &SYMBOLS
        } else {
            &LETTERS
        };
        let shift = self.shift.get();
        let letter_keys = LETTERS.iter().take(4).map(|defs| defs.len()).sum::<usize>();
        for (index, (button, key)) in self
            .keys
            .iter()
            .zip(rows.iter().flat_map(|defs| defs.iter()))
            .enumerate()
        {
            if index >= letter_keys {
                if matches!(key, Key::Symbols)
                    && let Some(child) = button.child()
                    && let Ok(label) = child.downcast::<gtk::Label>()
                {
                    label.set_label(action_symbols_label(self.symbols.get(), lang));
                }
                continue;
            }
            let label = match key {
                Key::Char(text) if shift => text.to_uppercase(),
                Key::Char(text) => (*text).to_string(),
                Key::Space => i18n::tr(lang, "bp_search_space").to_string(),
                Key::Backspace => i18n::tr(lang, "bp_search_backspace").to_string(),
                Key::Clear => i18n::tr(lang, "bp_search_clear").to_string(),
                Key::Shift => i18n::tr(lang, "bp_search_shift").to_string(),
                Key::Symbols => i18n::tr(lang, "bp_search_symbols").to_string(),
                Key::Go => i18n::tr(lang, "bp_search_go").to_string(),
            };
            button.set_label(&label);
            if let Some(child) = button.child()
                && let Ok(text) = child.downcast::<gtk::Label>()
            {
                text.set_ellipsize(gtk::pango::EllipsizeMode::End);
                text.set_max_width_chars(9);
            }
        }
    }

    fn rows(&self) -> &'static [&'static [Key]] {
        if self.symbols.get() {
            &SYMBOLS
        } else {
            &LETTERS
        }
    }

    fn key_at(&self, index: usize) -> Key {
        self.rows()
            .iter()
            .flat_map(|defs| defs.iter())
            .nth(index)
            .copied()
            .unwrap_or(Key::Go)
    }

    fn insert(&self, text: &str) {
        let mut value = self.entry.text().to_string();
        value.push_str(text);
        self.entry.set_text(&value);
        self.entry.set_position(-1);
    }

    fn press_key(&self, index: usize) {
        let lang = self.bp().map(|bp| bp.lang()).unwrap_or(Lang::It);
        match self.key_at(index) {
            Key::Char(text) => {
                let value = if self.shift.get() {
                    text.to_uppercase()
                } else {
                    text.to_string()
                };
                self.insert(&value);
            }
            Key::Space => self.insert(" "),
            Key::Backspace => {
                let mut value = self.entry.text().to_string();
                value.pop();
                self.entry.set_text(&value);
            }
            Key::Clear => self.entry.set_text(""),
            Key::Shift => {
                let active = !self.shift.get();
                self.shift.set(active);
                if let Some(button) = self.keys.get(43) {
                    if active {
                        button.add_css_class("bp-search-shift-active");
                    } else {
                        button.remove_css_class("bp-search-shift-active");
                    }
                }
                self.apply_key_labels(lang);
            }
            Key::Symbols => {
                self.symbols.set(!self.symbols.get());
                self.apply_key_labels(lang);
            }
            Key::Go => self.go_to_results(),
        }
    }

    pub(crate) fn backspace(&self) {
        let mut value = self.entry.text().to_string();
        value.pop();
        self.entry.set_text(&value);
    }

    pub(crate) fn space(&self) {
        self.insert(" ");
    }

    fn focus_key(&self, index: usize) {
        let total = self.keys.len();
        let index = index.min(total.saturating_sub(1));
        self.focus.set(Focus::Key(index));
        self.last_key.set(index);
        let preferred = self.preferred_col.get();
        self.preferred_col
            .set(preferred_for_index(index, preferred));
        self.keys[index].grab_focus();
    }

    pub(crate) fn go_to_results(&self) {
        let total = self.filtered.borrow().len();
        if total > 0 {
            self.focus_first_card();
        } else {
            self.shake_feedback();
        }
    }

    fn shake_feedback(&self) {
        let count = self.count.clone();
        count.set_opacity(0.45);
        if !self.bp().is_some_and(|bp| bp.reduce_motion()) {
            let weak = self.weak_bp.clone();
            glib::timeout_add_local_once(Duration::from_millis(180), move || {
                if weak.borrow().as_ref().and_then(Weak::upgrade).is_some() {
                    count.set_opacity(1.0);
                }
            });
        } else {
            count.set_opacity(1.0);
        }
    }

    fn guide_game_id(&self) -> Option<String> {
        match self.focus.get() {
            Focus::Result(index) => self.filtered.borrow().get(index).cloned(),
            // Only a card the user actually focused can drive the palette.
            // Falling back to the first result made the whole overlay change
            // colour on every keystroke.
            Focus::Key(_) => {
                let remembered = self.last_card_id.borrow().clone();
                remembered.filter(|id| self.filtered.borrow().contains(id))
            }
        }
    }

    fn apply_for_game(&self, game_id: &str) {
        let Some(bp) = self.bp() else {
            return;
        };
        *self.palette_game.borrow_mut() = Some(game_id.to_string());
        match bp.cached_palette(game_id) {
            Some(palette) => self.apply_search_palette(palette),
            // Not extracted yet: ask the palette worker. `palette_arrived`
            // applies it when the job comes back, so the overlay never has to
            // wait for a cover that was never visited on Home.
            None => bp.request_search_palette(game_id),
        }
    }

    /// Called by the palette worker (through `BigPicture`) when the palette of
    /// the guide game is now cached.
    pub(crate) fn palette_arrived(&self, game_id: &str) {
        if !self.visible.get() || self.palette_game.borrow().as_deref() != Some(game_id) {
            return;
        }
        if let Some(palette) = self.bp().and_then(|bp| bp.cached_palette(game_id)) {
            self.apply_search_palette(palette);
        }
    }

    /// The overlay owns a separate set of palette variables. The Home palette
    /// provider is untouched, so scrolling results never repaints the page
    /// underneath.
    fn set_palette_game(&self, game_id: Option<&str>, immediate: bool) {
        let Some(game_id) = game_id else {
            if let Some(source) = self.palette_debounce.borrow_mut().take() {
                source.remove();
            }
            if self.palette_game.borrow().is_some() {
                self.palette_game.borrow_mut().take();
                self.apply_search_palette(Palette::default());
            }
            return;
        };
        if !immediate && self.palette_game.borrow().as_deref() == Some(game_id) {
            return;
        }
        if let Some(source) = self.palette_debounce.borrow_mut().take() {
            source.remove();
        }
        if immediate {
            self.apply_for_game(game_id);
            return;
        }
        let id = game_id.to_string();
        let weak = self.weak_self.borrow().as_ref().cloned();
        let Some(weak) = weak else {
            return;
        };
        let source = glib::timeout_add_local_once(Duration::from_millis(180), move || {
            let Some(search) = weak.upgrade() else { return };
            search.palette_debounce.borrow_mut().take();
            search.apply_for_game(&id);
        });
        *self.palette_debounce.borrow_mut() = Some(source);
    }

    fn apply_search_palette(&self, target: Palette) {
        stop_animation(&self.palette_animation);
        let from = self.palette.get();
        if from == target {
            return;
        }
        let reduce = self.bp().is_some_and(|bp| bp.reduce_motion());
        if reduce {
            self.palette.set(target);
            self.palette_provider.load_from_string(&target.search_css());
            return;
        }
        let provider = self.palette_provider.clone();
        let weak = self.weak_self.borrow().as_ref().cloned();
        let Some(weak) = weak else {
            return;
        };
        // Quantized like the main palette fade: ~12 CSS parses per fade
        // instead of one per animation frame.
        let step_cell = Rc::new(Cell::new(-1i32));
        let anim_target = adw::CallbackAnimationTarget::new(move |value| {
            let step = (value * 12.0).round() as i32;
            if step == step_cell.get() && value < 1.0 {
                return;
            }
            step_cell.set(step);
            let Some(search) = weak.upgrade() else { return };
            let palette = from.lerp(target, value);
            search.palette.set(palette);
            provider.load_from_string(&palette.search_css());
        });
        let animation = adw::TimedAnimation::new(&self.root, 0.0, 1.0, 300, anim_target);
        animation.play();
        *self.palette_animation.borrow_mut() = Some(animation);
    }

    fn update_fades(&self) {
        let adj = self.results_scroll.hadjustment();
        let x = adj.value();
        self.fade_left.set_visible(x > 1.0);
        self.fade_right
            .set_visible(x + adj.page_size() < adj.upper() - 1.0);
    }

    fn animate_rail(&self) {
        stop_animation(&self.rail_fade);
        let reduce = self.bp().is_some_and(|bp| bp.reduce_motion());
        if reduce {
            self.results.set_opacity(1.0);
            return;
        }
        let rail = self.results.clone();
        rail.set_opacity(0.45);
        let target = adw::CallbackAnimationTarget::new(move |value| rail.set_opacity(value));
        let animation = adw::TimedAnimation::new(&self.results, 0.0, 1.0, 160, target);
        animation.play();
        *self.rail_fade.borrow_mut() = Some(animation);
    }

    /// Keeps the focused card comfortably inside the horizontal viewport.
    fn scroll_to_card(&self, index: usize) {
        stop_animation(&self.scroll_animation);
        let adjustment = self.results_scroll.hadjustment();
        let page = adjustment.page_size().max(1.0);
        let card_w = self.card_w.get() as usize;
        // Cards start after the rail's leading inset (`content_padding` plus
        // the focus bleed). Leaving it out of `card_x` made the comfort zone
        // ignore the page margin, so the focus reached the screen edge before
        // the rail moved.
        let inset = (self.content_start.get() + super::FOCUS_BLEED) as f64;
        let card_x = card_offset(index, inset, card_w as f64);
        let from = adjustment.value();
        let upper = (adjustment.upper() - page).max(adjustment.lower());
        let Some(target) = scroll_target(card_x, card_w as f64, from, page, inset, upper) else {
            return;
        };
        if self.bp().is_some_and(|bp| bp.reduce_motion()) || (from - target).abs() < 1.0 {
            adjustment.set_value(target);
            return;
        }
        let adj = adjustment.clone();
        let anim_target = adw::CallbackAnimationTarget::new(move |value| adj.set_value(value));
        let animation =
            adw::TimedAnimation::new(&self.results_scroll, from, target, 200, anim_target);
        animation.play();
        *self.scroll_animation.borrow_mut() = Some(animation);
    }

    fn focus_card(&self, index: usize) {
        self.focus_card_at(index, true);
    }

    /// Focuses a result tile without touching the rail when `scroll` is false.
    /// Restoring a saved search must keep the exact previous offset: the
    /// scroller is still hidden at that point, so its page size is stale and
    /// the comfort-zone math would push the rail far to the right.
    fn focus_card_at(&self, index: usize, scroll: bool) {
        let cards = self.cards.borrow();
        if cards.is_empty() {
            return;
        }
        let index = index.min(cards.len() - 1);
        self.focus.set(Focus::Result(index));
        *self.last_card_id.borrow_mut() = self.filtered.borrow().get(index).cloned();
        let card = cards[index].clone();
        card.button.grab_focus();
        drop(cards);
        let guide = self.guide_game_id();
        self.set_palette_game(guide.as_deref(), true);
        if scroll {
            self.scroll_to_card(index);
        }
        card.refresh_marquee();
    }

    /// Vai/Start: always the first result, with the rail back at its left edge.
    fn focus_first_card(&self) {
        if self.cards.borrow().is_empty() {
            return;
        }
        self.results_scroll.hadjustment().set_value(0.0);
        self.update_fades();
        self.focus_card(0);
    }

    /// Enters the rail from the keyboard at the last visited game when it is
    /// still present; otherwise at the first card. No x-coordinate heuristics.
    fn enter_rail_from_keyboard(&self) {
        if self.cards.borrow().is_empty() {
            self.entry.grab_focus();
            return;
        }
        let remembered = self.last_card_id.borrow().clone();
        let index = remembered
            .clone()
            .and_then(|id| self.filtered.borrow().iter().position(|game| game == &id))
            .unwrap_or(0);
        if index == 0 && remembered.is_none() {
            self.focus_first_card();
            return;
        }
        let card_w = self.card_w.get() as f64;
        let inset = (self.content_start.get() + super::FOCUS_BLEED) as f64;
        let x = card_offset(index, inset, card_w);
        let adj = self.results_scroll.hadjustment();
        let visible =
            x >= adj.value() + inset && x + card_w <= adj.value() + adj.page_size() - inset;
        if visible {
            self.focus.set(Focus::Result(index));
            if let Some(card) = self.cards.borrow().get(index) {
                card.button.grab_focus();
            }
        } else {
            self.focus_card(index);
        }
    }

    pub(crate) fn navigate(&self, direction: Direction) {
        if self.entry_focused() {
            if direction == Direction::Down {
                if self.cards.borrow().is_empty() {
                    self.focus_key(10);
                } else {
                    self.focus_first_card();
                }
            }
            return;
        }
        let rows = self.rows();
        match self.focus.get() {
            Focus::Key(index) => {
                let mut row = 0;
                let mut col = 0;
                let mut offset = 0;
                for (r, defs) in rows.iter().enumerate() {
                    if index < offset + defs.len() {
                        row = r;
                        col = index - offset;
                        break;
                    }
                    offset += defs.len();
                }
                let next = match direction {
                    Direction::Left => {
                        let len = rows[row].len();
                        offset + (col + len - 1) % len
                    }
                    Direction::Right if col + 1 == rows[row].len() => {
                        self.go_to_results();
                        return;
                    }
                    Direction::Right => offset + col + 1,
                    Direction::Up if row == 0 => {
                        self.enter_rail_from_keyboard();
                        return;
                    }
                    Direction::Up => {
                        let target = vertical_target(row - 1, self.preferred_col.get());
                        self.focus_key(target);
                        return;
                    }
                    Direction::Down if row + 1 < rows.len() => {
                        let target = vertical_target(row + 1, self.preferred_col.get());
                        self.focus_key(target);
                        return;
                    }
                    Direction::Down => {
                        self.enter_rail_from_keyboard();
                        return;
                    }
                };
                self.focus_key(next);
            }
            Focus::Result(index) => match direction {
                Direction::Up => {
                    self.entry.grab_focus();
                }
                Direction::Left => {
                    if index > 0 {
                        self.focus_card(index - 1);
                    } else {
                        self.shake_feedback();
                    }
                }
                Direction::Down => {
                    let key = self.last_key.get();
                    self.focus_key(key);
                }
                Direction::Right => {
                    let total = self.cards.borrow().len();
                    if total == 0 || index + 1 >= total {
                        return;
                    }
                    self.focus_card(index + 1);
                }
            },
        }
    }

    /// B/Esc: from results returns to the last key, from the keyboard clears
    /// text first and only then lets the caller close the overlay.
    pub(crate) fn back(&self) -> bool {
        if matches!(self.focus.get(), Focus::Result(_)) {
            let key = self.last_key.get();
            self.focus_key(key);
            return true;
        }
        if !self.entry.text().is_empty() {
            self.entry.set_text("");
            return true;
        }
        false
    }

    pub(crate) fn confirm(&self) {
        // The logical focus starts on the keyboard for the virtual keys, but
        // physical typing leaves the GTK focus in the entry. Enter there must
        // open the result rail, not type the first key ("q").
        if self.entry_focused() {
            self.go_to_results();
            return;
        }
        match self.focus.get() {
            Focus::Key(index) => self.press_key(index),
            Focus::Result(index) => {
                if let Some(id) = self.filtered.borrow().get(index).cloned()
                    && let Some(bp) = self.bp()
                {
                    bp.home.set_selected_by_id(&bp, &id);
                    bp.browser.set_selected_by_id(&bp, &id);
                    bp.open_search_result(&id);
                }
            }
        }
    }

    fn update_results(&self) {
        let needle = fold(self.entry.text().trim());
        let Some(bp) = self.bp() else {
            return;
        };
        let lang = bp.lang();
        let (ids, total) = {
            let state: std::cell::Ref<'_, AppState> = bp.ui.state.borrow();
            let generation = bp.ui.content_generation.get();
            let mut cache = self.fold_cache.borrow_mut();
            if cache.0 != generation {
                cache.1 = state
                    .library
                    .games()
                    .iter()
                    .filter(|game| !game.hidden)
                    .map(|game| (game.id.clone(), fold(&game.name), fold(game.search_title())))
                    .collect();
                cache.0 = generation;
            }
            let mut found: Vec<&(String, String, String)> = cache
                .1
                .iter()
                .filter(|entry| {
                    needle.is_empty() || entry.1.contains(&needle) || entry.2.contains(&needle)
                })
                .collect();
            found.sort_by(|a, b| a.1.cmp(&b.1));
            let total = found.len();
            (
                found
                    .into_iter()
                    .take(MAX_RESULTS)
                    .map(|entry| entry.0.clone())
                    .collect::<Vec<_>>(),
                total,
            )
        };
        self.match_count.set(total);
        let unchanged = *self.filtered.borrow() == ids;
        *self.filtered.borrow_mut() = ids;

        if unchanged {
            // Same results in the same order (e.g. the needle changed but
            // the matched set did not): cards, covers and scroll stay put.
            self.update_fades();
        } else {
            // Recycle result tiles so typing never rebuilds hundreds of widgets
            // and a focused card can keep its identity across filter updates.
            for card in self.cards.borrow_mut().drain(..) {
                self.results.remove(&card.button);
                card.unbind();
                self.card_pool.borrow_mut().push(card);
            }
            let state = bp.ui.state.borrow();
            let (card_w, card_h) = (self.card_w.get(), self.card_h.get());
            for (position, id) in self.filtered.borrow().iter().enumerate() {
                let Some(game) = state.library.game(id) else {
                    continue;
                };
                let card = match self.card_pool.borrow_mut().pop() {
                    Some(card) => card,
                    None => {
                        let card = Rc::new(ResultCard::new(card_w, card_h));
                        card.connect();
                        card
                    }
                };
                card.bind(&bp, game, card_w, card_h);
                self.results.attach(&card.button, position as i32, 0, 1, 1);
                self.cards.borrow_mut().push(card);
            }
            drop(state);
            let keep_scroll = matches!(self.focus.get(), Focus::Result(index) if index < self.cards.borrow().len());
            if !keep_scroll {
                self.results_scroll.hadjustment().set_value(0.0);
            }
            self.update_fades();
            self.animate_rail();
        }

        // A focused card can disappear when the filter changes. Move the
        // single focus indicator to another card, or back to the keyboard.
        if let Focus::Result(index) = self.focus.get() {
            let count = self.cards.borrow().len();
            if index >= count {
                if count == 0 {
                    let key = self.last_key.get();
                    self.focus.set(Focus::Key(key));
                    self.keys[key].grab_focus();
                } else {
                    self.focus_first_card();
                }
            }
        }

        let shown = self.filtered.borrow().is_empty();
        self.results_stack
            .set_visible_child_name(if shown { "empty" } else { "results" });
        let query = self.entry.text().trim().to_string();
        let label = if query.is_empty() {
            format!("{} · {}", i18n::tr(lang, "bp_search_all_games"), total)
        } else {
            format!(
                "{total} {} «{query}»",
                i18n::tr(lang, "bp_search_results_for")
            )
        };
        self.count.set_label(&label);
    }

    /// A thumbnail finished on the shared worker; route it to the search
    /// cards as well as to Home/Library.
    pub(crate) fn apply_thumbnail(&self, game_id: &str, generation: u64, path: Option<&Path>) {
        for card in self.cards.borrow().iter() {
            if card.game_id().as_deref() == Some(game_id)
                && card.generation() == generation
                && let Some(path) = path
            {
                card.apply_thumbnail(path);
            }
        }
    }
}

/// Grid geometry shared by construction and navigation: (row, col_start, span).
fn key_geometry(index: usize) -> (usize, usize, usize) {
    if index < 40 {
        (index / 10, index % 10, 1)
    } else {
        let (col, span) = match index - 40 {
            0 => (0, 4),
            1 => (4, 1),
            2 => (5, 1),
            3 => (6, 1),
            4 => (7, 1),
            _ => (8, 2),
        };
        (4, col, span)
    }
}

/// Keeps a "desired column" across vertical moves. Wide keys clamp the column
/// to the part of the key nearest to where the pointer/focus came from.
fn preferred_for_index(index: usize, previous: f64) -> f64 {
    let (_, col, span) = key_geometry(index);
    previous.clamp(col as f64, col as f64 + span as f64 - 1.0)
}

/// Pure vertical navigation: choose a key in the target row whose column span
/// contains the preferred column, or the closest one.
fn vertical_target(row: usize, preferred: f64) -> usize {
    if row == 4 {
        for index in 40..46 {
            let (_, col, span) = key_geometry(index);
            if preferred >= col as f64 && preferred < (col + span) as f64 {
                return index;
            }
        }
        return 45;
    }
    let col = preferred.round().clamp(0.0, 9.0) as usize;
    row * 10 + col
}

#[cfg(test)]
mod tests {
    use super::*;
    use rogue_launcher_core::model::{LaunchMode, Source};

    fn game(name: &str) -> Game {
        Game::new(name, name, Source::Local, LaunchMode::Umu)
    }

    #[test]
    fn rail_comfort_zone_is_symmetric_and_does_not_accumulate() {
        let (w, card_w, margin, upper) = (1000.0, 150.0, 154.0, 4000.0);
        // First card is pinned to the left margin at rest.
        assert_eq!(
            scroll_target(16.0, card_w, 0.0, w, margin, upper),
            Some(0.0)
        );
        // A card already inside the zone never moves the rail.
        assert_eq!(scroll_target(500.0, card_w, 0.0, w, margin, upper), None);
        // Right overflow uses the same margin as the left edge.
        let right = scroll_target(900.0, card_w, 0.0, w, margin, upper).unwrap();
        assert!((right - (900.0 + card_w + margin - w)).abs() < 1e-6);
        // After the tween settles, the held key produces no further scroll.
        assert_eq!(scroll_target(900.0, card_w, right, w, margin, upper), None);
        // The last card is clamped by the adjustment instead of overshooting.
        let last = scroll_target(3900.0, card_w, 0.0, w, margin, upper).unwrap();
        assert!(last <= upper);
    }

    #[test]
    fn focused_card_settles_on_the_content_axis() {
        // 1920 px window: the rail scroller bleeds FOCUS_BLEED on each side
        // (page 1952) and the results start at content_padding + FOCUS_BLEED.
        let (page, pad, bleed, card_w) = (1952.0, 160.0, 16.0, 230.0);
        let inset = pad + bleed;
        let x = card_offset(7, inset, card_w);
        let target = scroll_target(x, card_w, 0.0, page, inset, 4000.0).unwrap();
        // In window coordinates the card's right edge sits on the content axis
        // (1920 - 160), not on the screen edge.
        let screen_right = x + card_w - target - bleed;
        assert!((screen_right - (1920.0 - pad)).abs() < 0.01);
        // Moving the rail by one card keeps the same comfort zone.
        let next = card_offset(8, inset, card_w);
        let next_target = scroll_target(next, card_w, target, page, inset, 4000.0).unwrap();
        assert!((next + card_w - next_target - bleed - (1920.0 - pad)).abs() < 0.01);
    }

    #[test]
    fn search_is_case_and_accent_insensitive() {
        let game = game("Città di Como™");
        assert!(matches(&game, &fold("citta")));
        assert!(matches(&game, &fold("COMO")));
    }

    #[test]
    fn vertical_navigation_uses_columns_not_indices() {
        // Action keys: Space index 40 (cols 0-3), Backspace 41 (col 4),
        // Clear 42 (col 5), Shift 43 (col 6), Symbols 44 (col 7), Go 45 (8-9).
        assert_eq!(vertical_target(3, 5.0), 35); // Clear -> "?"
        assert_eq!(vertical_target(3, 4.0), 34); // Backspace -> "'"
        assert_eq!(vertical_target(3, 6.0), 36); // Shift -> "!"
        assert_eq!(vertical_target(3, 7.0), 37); // Symbols -> "."
        assert_eq!(vertical_target(4, 2.0), 40); // "+" -> Space
        assert_eq!(vertical_target(4, 5.0), 42); // "?" -> Clear
        assert_eq!(vertical_target(4, 6.0), 43); // "!" -> Shift
        assert_eq!(vertical_target(4, 7.0), 44); // "." -> Symbols
        assert_eq!(vertical_target(4, 9.0), 45); // ":" -> Vai
    }

    #[test]
    fn preferred_column_survives_wide_keys() {
        let start = preferred_for_index(40, 6.0); // Space, cols 0-3
        assert_eq!(start, 3.0);
        assert_eq!(vertical_target(0, start), 3); // up from Space -> "r"
        assert_eq!(preferred_for_index(45, 1.0), 8.0); // Vai, cols 8-9
    }
}
