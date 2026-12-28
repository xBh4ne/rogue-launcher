// SPDX-License-Identifier: GPL-3.0-or-later

//! Library and search, rendered as a virtualized grid.
//!
//! Only the rows around the viewport own card widgets. A library with
//! thousands of games therefore keeps a constant number of textures alive and
//! starts instantly, while navigation remains completely predictable because
//! the column count is known from the card width.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;

use rogue_launcher_core::i18n::{self, Lang};
use rogue_launcher_core::model::{Game, Source};

use crate::app::Filter;
use crate::gamepad::Direction;

use super::cards::Card;
use super::{BigPicture, BpSize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum BrowserMode {
    Library,
    Search,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortMode {
    Title,
    LastPlayed,
    Added,
}

impl SortMode {
    fn next(self) -> Self {
        match self {
            SortMode::Title => SortMode::LastPlayed,
            SortMode::LastPlayed => SortMode::Added,
            SortMode::Added => SortMode::Title,
        }
    }

    fn label(self) -> &'static str {
        match self {
            SortMode::Title => "bp_sort_title",
            SortMode::LastPlayed => "bp_sort_recent",
            SortMode::Added => "bp_sort_added",
        }
    }
}

const ROW_GAP: i32 = 16;
const CARD_GAP: i32 = 10;
/// Room kept under the last row so the selected cover's `0 16px 38px` shadow
/// is fully visible instead of being sliced by the viewport edge.
const GRID_SHADOW_ROOM: f64 = 56.0;
/// Height of the background fade that hides the viewport edge while the grid
/// scrolls: the covers are cut by the scroller, never by a lifted padding.
const GRID_FADE_HEIGHT: i32 = 56;
/// Spacing between filter chips and around the header row.
const CHIP_GAP: i32 = 8;
/// Gap between a translated chip label and its numeric badge.
const CHIP_COUNT_GAP: i32 = 6;
/// Room inside the scroller for the focus ring and the selected card's shadow.
/// The scroller grows by this amount and the inner box gives it back, so the
/// visible covers still sit exactly on the shared content axis.
const GRID_BLEED: i32 = 72;
const PREFETCH_ROWS: usize = 2;

/// Total counts per filter chip, from the whole model (not the current result
/// set). Hidden games are excluded exactly as in `refresh_items`.
fn filter_counts(games: &[Game]) -> [usize; 5] {
    let mut counts = [0usize; 5];
    for game in games.iter().filter(|game| !game.hidden) {
        counts[0] += 1;
        match game.source {
            Source::Steam => counts[1] += 1,
            Source::Epic => counts[2] += 1,
            Source::Local => counts[3] += 1,
        }
        if game.online_fix {
            counts[4] += 1;
        }
    }
    counts
}

pub(crate) struct Browser {
    pub(crate) page: gtk::Box,
    sort_button: gtk::Button,
    chips: [gtk::ToggleButton; 5],
    chip_counts: [gtk::Label; 5],
    chips_row: gtk::Box,
    header_index: Cell<usize>,
    updating_chips: Cell<bool>,
    scroller: gtk::ScrolledWindow,
    rows_box: gtk::Box,
    empty: gtk::Label,
    grid_stack: gtk::Stack,
    fade_top: gtk::Box,
    fade_bottom: gtk::Box,
    mode: Cell<BrowserMode>,
    filter: Cell<Filter>,
    sort: Cell<SortMode>,
    items: RefCell<Vec<String>>,
    selected: Cell<usize>,
    cols: Cell<i32>,
    card_w: Cell<i32>,
    card_h: Cell<i32>,
    cover_w: Cell<i32>,
    cover_h: Cell<i32>,
    /// Leftover pixels added after the last card of each row so the grid ends
    /// exactly on the right content edge.
    gap_extra: Cell<i32>,
    rows: RefCell<Vec<gtk::Box>>,
    rendered: RefCell<HashMap<usize, Vec<Rc<Card>>>>,
    pool: RefCell<Vec<Rc<Card>>>,
    last_range: Cell<(usize, usize)>,
    render_source: RefCell<Option<glib::SourceId>>,
    scroll_token: Rc<Cell<u64>>,
    dirty: Cell<bool>,
    weak_bp: RefCell<Option<std::rc::Weak<BigPicture>>>,
}

/// Columns, cover width, gap and the exact row width for a content axis.
///
/// The remainder of the integer division is returned separately so the caller
/// can add it after the last card. That makes the row end exactly on the right
/// edge for every cover size, instead of rounding the gap and leaving a thin
/// unused strip that changed whenever the cover-size slider picked a new
/// column count.
/// Fits the grid to the exact content width: the column count follows the
/// preferred cover size, then the covers grow or shrink so the row touches
/// both content edges.
fn grid_fit(available: i32, target: i32) -> (i32, i32, i32, i32, i32) {
    let available = available.max(320);
    let target = target.max(96);
    let cols = ((available + CARD_GAP) / (target + CARD_GAP)).clamp(1, 12);
    let gap_total = (cols - 1) * CARD_GAP;
    let slot_w = ((available - gap_total) / cols).max(84);
    let leftover = available - cols * slot_w;
    let gap = if cols > 1 { leftover / (cols - 1) } else { 0 };
    let gap_extra = if cols > 1 { leftover % (cols - 1) } else { 0 };
    let row_width = cols * slot_w + (cols - 1) * gap + gap_extra;
    (cols, slot_w, gap, gap_extra, row_width)
}

impl Browser {
    pub(crate) fn new(lang: Lang) -> Self {
        let page = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .hexpand(true)
            .vexpand(true)
            .build();

        // The Library pill in the top bar already says where we are, so the
        // header is a single row: filters on the left, sort on the right.
        let header = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(CHIP_GAP)
            .valign(gtk::Align::Center)
            .css_classes(["bp-browser-header"])
            .build();
        let chips_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(CHIP_GAP)
            .halign(gtk::Align::Start)
            .css_classes(["bp-chips"])
            .build();
        let chip_labels = [
            i18n::tr(lang, "bp_all"),
            i18n::tr(lang, "steam"),
            i18n::tr(lang, "epic"),
            i18n::tr(lang, "local"),
            i18n::tr(lang, "online_fix"),
        ];
        let chips: [gtk::ToggleButton; 5] = std::array::from_fn(|index| {
            let content = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(CHIP_COUNT_GAP)
                .halign(gtk::Align::Center)
                .valign(gtk::Align::Center)
                .build();
            let label = gtk::Label::builder()
                .label(chip_labels[index])
                .css_classes(["bp-chip-label"])
                .build();
            let count = gtk::Label::builder()
                .label("0")
                .css_classes(["bp-chip-count"])
                .build();
            count.set_size_request(20, 20);
            content.append(&label);
            content.append(&count);
            let chip = gtk::ToggleButton::builder()
                .child(&content)
                .css_classes(["bp-chip"])
                .build();
            chips_row.append(&chip);
            chip
        });
        let chip_counts: [gtk::Label; 5] = std::array::from_fn(|index| {
            let content = chips[index]
                .child()
                .unwrap()
                .downcast::<gtk::Box>()
                .unwrap();
            content
                .last_child()
                .unwrap()
                .downcast::<gtk::Label>()
                .unwrap()
        });
        header.append(&chips_row);
        let spacer = gtk::Box::builder().hexpand(true).build();
        header.append(&spacer);
        let sort_button = gtk::Button::builder()
            .label(i18n::tr(lang, "bp_sort_title"))
            .tooltip_text(i18n::tr(lang, "bp_sort"))
            .css_classes(["flat", "bp-sort-button"])
            .build();
        header.append(&sort_button);
        page.append(&header);

        let rows_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(ROW_GAP)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Start)
            .vexpand(false)
            .margin_top(4)
            .margin_bottom(12)
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::External)
            .hexpand(true)
            .vexpand(true)
            // The rows already carry the exact fitted width derived from the
            // window. Never let the covers propagate a larger natural width
            // back to the page: that feedback loop widens the whole interface
            // when the cover-size setting grows.
            .propagate_natural_width(false)
            .child(&rows_box)
            .build();

        super::apply_focus_bleed(&scroller, rows_box.upcast_ref::<gtk::Widget>());
        crate::smooth_scroll::install(&scroller);
        // Wider horizontal bleed: the selected cover's shadow is blurred much
        // further than a focus ring and was clipped at the scroller edges.
        scroller.set_margin_start(-GRID_BLEED);
        scroller.set_margin_end(-GRID_BLEED);
        rows_box.set_margin_start(GRID_BLEED);
        rows_box.set_margin_end(GRID_BLEED);
        // Trailing pad so the last row can be scrolled `GRID_SHADOW_ROOM` above
        // the viewport edge and show its full shadow.
        rows_box.set_margin_bottom(super::FOCUS_BLEED + GRID_SHADOW_ROOM as i32);
        // Horizontal focus bleed only: the visible pills sit on the content
        // axis while their rings paint in the reserved space. Vertical bleed
        // here used to inflate every chip to 68 px (taller than the top bar)
        // and pushed the focus ring outside the header's clipped bounds; the
        // ring's vertical room now comes from the header's CSS padding.
        header.set_margin_start(-super::FOCUS_BLEED);
        header.set_margin_end(-super::FOCUS_BLEED);
        header.set_overflow(gtk::Overflow::Visible);
        chips_row.set_margin_start(super::FOCUS_BLEED);
        chips_row.set_margin_end(super::FOCUS_BLEED);
        sort_button.set_margin_start(super::FOCUS_BLEED);
        sort_button.set_margin_end(super::FOCUS_BLEED);

        let empty = gtk::Label::builder()
            .label("")
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .justify(gtk::Justification::Center)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .vexpand(true)
            .css_classes(["bp-empty"])
            .build();
        let empty_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .build();
        empty_box.append(&empty);

        let grid_stack = gtk::Stack::builder()
            .hexpand(true)
            .vexpand(true)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(320)
            .build();
        grid_stack.add_named(&scroller, Some("results"));
        grid_stack.add_named(&empty_box, Some("empty"));
        // The grid reserves `GRID_BLEED` on each side for the selected cover's
        // shadow. Those margins inflate the scroller's minimum width, which
        // would make the whole GtkStack (and the content box above it) 2 *
        // GRID_BLEED wider than the window and shift the top bar and the
        // filter row to the right. The overlay ignores the grid when measuring
        // its own minimum, so the page keeps the exact content-axis width while
        // the scroller is still allocated that width plus its bleed.
        let grid_frame = gtk::Overlay::builder().hexpand(true).vexpand(true).build();
        grid_frame.set_child(Some(&gtk::Box::new(gtk::Orientation::Vertical, 0)));
        grid_frame.add_overlay(&grid_stack);
        grid_frame.set_measure_overlay(&grid_stack, false);
        grid_frame.set_clip_overlay(&grid_stack, false);
        // Screen-edge fades in the page colour, like the search rail: the grid
        // keeps cutting its covers at the viewport edge instead of lifting them
        // away from it, and the cut dissolves into the background.
        let fade_top = gtk::Box::builder()
            .height_request(GRID_FADE_HEIGHT)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Start)
            .can_target(false)
            .opacity(0.0)
            .css_classes(["bp-grid-fade-top"])
            .build();
        let fade_bottom = gtk::Box::builder()
            .height_request(GRID_FADE_HEIGHT)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::End)
            .can_target(false)
            .opacity(0.0)
            .css_classes(["bp-grid-fade-bottom"])
            .build();
        grid_frame.add_overlay(&fade_top);
        grid_frame.add_overlay(&fade_bottom);
        grid_frame.set_measure_overlay(&fade_top, false);
        grid_frame.set_measure_overlay(&fade_bottom, false);
        page.append(&grid_frame);

        Self {
            page,
            sort_button,
            chips,
            chip_counts,
            chips_row,
            header_index: Cell::new(0),
            updating_chips: Cell::new(false),
            scroller,
            rows_box,
            empty,
            grid_stack,
            fade_top,
            fade_bottom,
            mode: Cell::new(BrowserMode::Library),
            filter: Cell::new(Filter::All),
            sort: Cell::new(SortMode::Title),
            items: RefCell::new(Vec::new()),
            selected: Cell::new(0),
            cols: Cell::new(0),
            card_w: Cell::new(220),
            card_h: Cell::new(350),
            cover_w: Cell::new(198),
            cover_h: Cell::new(297),
            gap_extra: Cell::new(0),
            rows: RefCell::new(Vec::new()),
            rendered: RefCell::new(HashMap::new()),
            pool: RefCell::new(Vec::new()),
            last_range: Cell::new((usize::MAX, usize::MAX)),
            render_source: RefCell::new(None),
            scroll_token: Rc::new(Cell::new(0)),
            dirty: Cell::new(true),
            weak_bp: RefCell::new(None),
        }
    }

    pub(crate) fn connect(&self, bp: &Rc<BigPicture>) {
        *self.weak_bp.borrow_mut() = Some(Rc::downgrade(bp));
        // The grid tracks the real content width, not only the card metrics,
        // so covers keep filling both edges while the window is resized.
        let weak = Rc::downgrade(bp);
        self.scroller
            .connect_notify_local(Some("width"), move |_, _| {
                if let Some(bp) = weak.upgrade()
                    && bp.browser.scroller.width() > 1
                {
                    bp.browser.layout_changed(&bp);
                }
            });
        let weak = Rc::downgrade(bp);
        self.sort_button.connect_clicked(move |_| {
            if let Some(bp) = weak.upgrade() {
                bp.browser.cycle_sort(&bp);
            }
        });

        for (index, chip) in self.chips.iter().enumerate() {
            let weak = Rc::downgrade(bp);
            chip.connect_clicked(move |_| {
                let Some(bp) = weak.upgrade() else {
                    return;
                };
                if bp.browser.updating_chips.get() {
                    return;
                }
                bp.browser.header_index.set(index);
                let filters = [
                    Filter::All,
                    Filter::Steam,
                    Filter::Epic,
                    Filter::Local,
                    Filter::Fixed,
                ];
                bp.browser.filter.set(filters[index]);
                bp.browser.update_chips();
                bp.browser.refresh_items(&bp);
                bp.browser.focus_results(&bp);
            });
        }

        let weak = Rc::downgrade(bp);
        let retune = Rc::new(move || {
            let Some(bp) = weak.upgrade() else {
                return;
            };
            if bp.browser.render_source.borrow().is_some() {
                return;
            }
            let weak = Rc::downgrade(&bp);
            let source = glib::timeout_add_local_once(Duration::from_millis(16), move || {
                let Some(bp) = weak.upgrade() else {
                    return;
                };
                bp.browser.render_source.borrow_mut().take();
                bp.browser.render_visible(&bp, false);
            });
            *bp.browser.render_source.borrow_mut() = Some(source);
        });
        let retune_scroll = retune.clone();
        self.scroller
            .vadjustment()
            .connect_value_changed(move |_| retune_scroll());
        let retune_map = retune.clone();
        self.scroller.connect_map(move |_| retune_map());
        let retune_height = retune.clone();
        self.scroller
            .connect_notify_local(Some("height"), move |_, _| retune_height());

        // Top/bottom fades only appear while there is more grid in that
        // direction, so the first row is never dimmed at rest.
        let weak = Rc::downgrade(bp);
        self.scroller.vadjustment().connect_value_changed(move |_| {
            if let Some(bp) = weak.upgrade() {
                bp.browser.update_fades();
            }
        });
        let weak = Rc::downgrade(bp);
        self.scroller
            .connect_notify_local(Some("height"), move |_, _| {
                if let Some(bp) = weak.upgrade() {
                    bp.browser.update_fades();
                }
            });
        self.update_fades();

        self.update_chips();
        self.sort_button
            .set_label(i18n::tr(bp.lang(), SortMode::Title.label()));
    }

    pub(crate) fn mark_dirty(&self) {
        self.dirty.set(true);
    }

    /// Keeps the results/empty crossfade in step with the reduced-motion switch.
    pub(crate) fn set_motion(&self, reduce: bool) {
        self.grid_stack.set_transition_type(if reduce {
            gtk::StackTransitionType::None
        } else {
            gtk::StackTransitionType::Crossfade
        });
        self.grid_stack
            .set_transition_duration(if reduce { 0 } else { 320 });
    }

    pub(crate) fn set_mode(&self, bp: &Rc<BigPicture>, mode: BrowserMode) {
        let changed = self.mode.get() != mode;
        self.mode.set(mode);
        // Source filters belong to the full library only.
        self.chips_row.set_visible(mode == BrowserMode::Library);
        self.sort_button
            .set_label(i18n::tr(bp.lang(), self.sort.get().label()));
        if changed || self.dirty.get() {
            self.refresh_items(bp);
        }
    }

    pub(crate) fn refresh_items(&self, bp: &Rc<BigPicture>) {
        self.dirty.set(false);
        self.update_chip_counts(bp);
        let previous_id = self.selected_id();
        let mode = self.mode.get();
        let filter = if mode == BrowserMode::Library {
            self.filter.get()
        } else {
            Filter::All
        };
        let mut items: Vec<(String, String, i64, i64)> = {
            let state = bp.ui.state.borrow();
            state
                .library
                .games()
                .iter()
                .filter(|game| !game.hidden)
                .filter(|game| match filter {
                    Filter::All => true,
                    Filter::Steam => game.source == rogue_launcher_core::model::Source::Steam,
                    Filter::Epic => game.source == rogue_launcher_core::model::Source::Epic,
                    Filter::Local => game.source == rogue_launcher_core::model::Source::Local,
                    Filter::Fixed => game.online_fix,
                })
                .map(|game| {
                    (
                        game.id.clone(),
                        game.name.to_lowercase(),
                        game.last_played,
                        game.added,
                    )
                })
                .collect()
        };
        match self.sort.get() {
            SortMode::Title => items.sort_by(|a, b| a.1.cmp(&b.1)),
            SortMode::LastPlayed => items.sort_by(|a, b| {
                b.2.cmp(&a.2)
                    .then_with(|| b.3.cmp(&a.3))
                    .then_with(|| a.1.cmp(&b.1))
            }),
            SortMode::Added => items.sort_by(|a, b| b.3.cmp(&a.3).then_with(|| a.1.cmp(&b.1))),
        }
        let ids: Vec<String> = items.into_iter().map(|item| item.0).collect();
        let total = ids.len();
        // Same games in the same order as already rendered: only the layout
        // could need work. `layout_changed` is a no-op when the grid metrics
        // also match, which avoids draining and rebinding every row (and
        // flickering every cover) for a rename/status-only refresh.
        let unchanged = total > 0 && !self.rows.borrow().is_empty() && *self.items.borrow() == ids;
        *self.items.borrow_mut() = ids;

        let empty_key = if bp.ui.state.borrow().library.games().is_empty() {
            "bp_empty_library"
        } else {
            "no_matches"
        };
        self.empty.set_label(i18n::tr(bp.lang(), empty_key));
        if total == 0 {
            self.grid_stack.set_visible_child_name("empty");
            self.unrender_all();
            self.rebuild_rows(bp, 0);
            bp.clear_background();
            return;
        }
        self.grid_stack.set_visible_child_name("results");
        if unchanged {
            self.layout_changed(bp);
            return;
        }
        self.rebuild_rows(bp, total);

        let selected = previous_id
            .as_deref()
            .and_then(|id| self.items.borrow().iter().position(|item| item == id))
            .unwrap_or(0)
            .min(total - 1);
        self.select_index(bp, selected, false);
    }

    fn rebuild_rows(&self, bp: &Rc<BigPicture>, total: usize) {
        self.unrender_all();
        let size = bp.size.get();
        let (cols, cover_w, cover_h, slot_w, slot_h, gap, gap_extra) = self.grid_metrics(bp, size);
        self.cols.set(cols);
        self.card_w.set(slot_w);
        self.card_h.set(slot_h);
        self.cover_w.set(cover_w);
        self.cover_h.set(cover_h);
        self.gap_extra.set(gap_extra);
        let rows_needed = total.div_ceil(cols.max(1) as usize);

        for child in self.rows.borrow_mut().drain(..) {
            self.rows_box.remove(&child);
        }
        self.last_range.set((usize::MAX, usize::MAX));
        if rows_needed == 0 {
            return;
        }
        let row_width = cols * slot_w + (cols.saturating_sub(1)) * gap + gap_extra;
        for _ in 0..rows_needed {
            let row = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(gap)
                .halign(gtk::Align::Start)
                .valign(gtk::Align::Start)
                .width_request(row_width)
                .height_request(slot_h)
                .build();
            self.rows_box.append(&row);
            self.rows.borrow_mut().push(row);
        }
        // Deferred: the adjustment's page size updates after the next layout.
        let weak = self.weak_bp.borrow().as_ref().cloned();
        if let Some(weak) = weak {
            glib::timeout_add_local_once(Duration::from_millis(0), move || {
                if let Some(bp) = weak.upgrade() {
                    bp.browser.update_fades();
                }
            });
        }
    }

    /// Fits the grid to the exact content width: the column count follows the
    /// preferred cover size, then the covers grow or shrink so the row touches
    /// both content edges.
    #[allow(clippy::type_complexity)]
    fn grid_metrics(
        &self,
        bp: &Rc<BigPicture>,
        size: BpSize,
    ) -> (i32, i32, i32, i32, i32, i32, i32) {
        let window_width = bp.ui.window.width();
        // Always derive the grid from the shared content axis. Using the
        // scroller width here creates a feedback loop: the row raises the
        // page minimum width, the page grows, the row grows again.
        let available = (window_width as f64 - 2.0 * super::home::content_padding(window_width))
            .round()
            .max(320.0) as i32;
        let target = (size.grid_w as f64).max(96.0).round() as i32;
        let (cols, slot_w, gap, gap_extra, _) = grid_fit(available, target);
        let cover_w = slot_w;
        let cover_h = (cover_w as f64 * 1.5).floor() as i32;
        let slot_h = cover_h;
        (cols, cover_w, cover_h, slot_w, slot_h, gap, gap_extra)
    }

    pub(crate) fn layout_changed(&self, bp: &Rc<BigPicture>) {
        let size = bp.size.get();
        let (cols, cover_w, cover_h, slot_w, slot_h, _, gap_extra) = self.grid_metrics(bp, size);
        if cols == self.cols.get()
            && cover_w == self.cover_w.get()
            && cover_h == self.cover_h.get()
            && slot_w == self.card_w.get()
            && slot_h == self.card_h.get()
            && gap_extra == self.gap_extra.get()
        {
            return;
        }
        let selected = self.selected_id();
        self.rebuild_rows(bp, self.items.borrow().len());
        if let Some(id) = selected
            && let Some(index) = self.items.borrow().iter().position(|item| item == &id)
        {
            self.select_index(bp, index, false);
        }
        self.render_visible(bp, true);
    }

    fn header_widgets(&self) -> Vec<gtk::Widget> {
        let mut widgets: Vec<gtk::Widget> = self
            .chips
            .iter()
            .map(|chip| chip.clone().upcast::<gtk::Widget>())
            .collect();
        widgets.push(self.sort_button.clone().upcast::<gtk::Widget>());
        widgets
    }

    fn header_focus_index(&self, bp: &Rc<BigPicture>) -> Option<usize> {
        let focus = gtk::prelude::RootExt::focus(&bp.ui.window)?;
        self.header_widgets()
            .iter()
            .position(|widget| focus == *widget || focus.is_ancestor(widget))
    }

    fn focus_header(&self, index: usize) {
        let widgets = self.header_widgets();
        let index = index.min(widgets.len().saturating_sub(1));
        self.header_index.set(index);
        widgets[index].grab_focus();
    }

    pub(crate) fn navigate(&self, bp: &Rc<BigPicture>, direction: Direction) {
        if let Some(index) = self.header_focus_index(bp) {
            let widgets = self.header_widgets();
            match direction {
                Direction::Left => {
                    let next = (index + widgets.len() - 1) % widgets.len();
                    self.focus_header(next);
                }
                Direction::Right => self.focus_header((index + 1) % widgets.len()),
                Direction::Down => self.focus_results(bp),
                Direction::Up => bp.focus_top_bar_from_browser(),
            }
            return;
        }
        if self.items.borrow().is_empty() {
            // With no results the chips are the only focusable content. Do not
            // leave focus on a hidden page: Up/Down reach the header, and Up
            // from the header then reaches the top bar.
            if matches!(direction, Direction::Up | Direction::Down) {
                self.focus_header(self.header_index.get());
            }
            return;
        }
        let cols = self.cols.get().max(1) as usize;
        let index = self.selected.get();
        if direction == Direction::Up && index < cols {
            self.focus_header(self.header_index.get());
            return;
        }
        let col = index % cols;
        let next = match direction {
            Direction::Left if col > 0 => Some(index - 1),
            Direction::Right if col + 1 < cols && index + 1 < self.items.borrow().len() => {
                Some(index + 1)
            }
            Direction::Up if index >= cols => Some(index - cols),
            Direction::Down if index + cols < self.items.borrow().len() => Some(index + cols),
            _ => None,
        };
        if let Some(next) = next {
            self.select_index(bp, next, true);
        }
    }

    pub(crate) fn focus_results(&self, bp: &Rc<BigPicture>) {
        let total = self.items.borrow().len();
        if total == 0 {
            self.focus_header(self.header_index.get());
            return;
        }
        let selected = self.selected.get().min(total - 1);
        self.selected.set(selected);
        let id = self.items.borrow()[selected].clone();
        self.render_visible(bp, true);
        if let Some(card) = self.card_for_id(&id) {
            card.button.grab_focus();
        }
    }

    pub(crate) fn select_index(&self, bp: &Rc<BigPicture>, index: usize, focus: bool) {
        let total = self.items.borrow().len();
        if total == 0 {
            return;
        }
        let index = index.min(total - 1);
        self.selected.set(index);
        let Some(id) = self.items.borrow().get(index).cloned() else {
            return;
        };
        self.scroll_to_index(index, !bp.reduce_motion());
        // render_visible already refreshed the selection classes.
        self.render_visible(bp, true);
        if focus && let Some(card) = self.card_for_id(&id) {
            card.button.grab_focus();
        }
        if bp.screen.get().browser_mode().is_some() {
            bp.preview_game(&id);
        }
    }

    pub(crate) fn set_selected_by_id(&self, bp: &Rc<BigPicture>, game_id: &str) {
        if let Some(index) = self.items.borrow().iter().position(|id| id == game_id) {
            if self.selected.get() == index {
                return;
            }
            self.selected.set(index);
            self.apply_selection_classes(!bp.reduce_motion());
            if bp.screen.get().browser_mode().is_some() {
                bp.preview_game(game_id);
            }
        }
    }

    pub(crate) fn focus_selected(&self, bp: &Rc<BigPicture>) {
        if self.dirty.get() {
            self.refresh_items(bp);
        }
        if self.items.borrow().is_empty() {
            self.focus_header(self.header_index.get());
            return;
        }
        let index = self.selected.get();
        self.select_index(bp, index, true);
        // A section change may leave focus on a hidden page's widget.
        // Explicitly focus the selected card so D-pad navigation works
        // immediately after switching section.
        self.focus_results(bp);
    }

    pub(crate) fn selected_id(&self) -> Option<String> {
        self.items.borrow().get(self.selected.get()).cloned()
    }

    pub(crate) fn cycle_sort(&self, bp: &Rc<BigPicture>) {
        self.sort.set(self.sort.get().next());
        self.sort_button
            .set_label(i18n::tr(bp.lang(), self.sort.get().label()));
        let selected = self.selected_id();
        self.refresh_items(bp);
        if let Some(id) = selected
            && let Some(index) = self.items.borrow().iter().position(|item| item == &id)
        {
            self.select_index(bp, index, true);
        } else {
            self.focus_results(bp);
        }
    }

    pub(crate) fn shift_filter(&self, bp: &Rc<BigPicture>, delta: i32) {
        let filters = [
            Filter::All,
            Filter::Steam,
            Filter::Epic,
            Filter::Local,
            Filter::Fixed,
        ];
        let current = filters
            .iter()
            .position(|filter| *filter == self.filter.get())
            .unwrap_or(0) as i32;
        let next = (current + delta).rem_euclid(filters.len() as i32) as usize;
        self.filter.set(filters[next]);
        self.update_chips();
        self.refresh_items(bp);
        self.focus_results(bp);
    }

    /// Keeps the numeric badges in sync with the library model. An empty
    /// filter stays visible but dimmed so the five-position controller
    /// navigation never changes shape while the library changes.
    fn update_chip_counts(&self, bp: &Rc<BigPicture>) {
        let counts = {
            let state = bp.ui.state.borrow();
            filter_counts(state.library.games())
        };
        for (index, (label, count)) in self.chip_counts.iter().zip(counts).enumerate() {
            label.set_label(&count.to_string());
            let content = self.chips[index]
                .child()
                .unwrap()
                .downcast::<gtk::Box>()
                .unwrap();
            let text = content
                .first_child()
                .unwrap()
                .downcast::<gtk::Label>()
                .unwrap();
            if count == 0 {
                label.add_css_class("bp-chip-count-empty");
                text.add_css_class("bp-chip-label-empty");
            } else {
                label.remove_css_class("bp-chip-count-empty");
                text.remove_css_class("bp-chip-label-empty");
            }
        }
    }

    fn update_chips(&self) {
        self.updating_chips.set(true);
        let filters = [
            Filter::All,
            Filter::Steam,
            Filter::Epic,
            Filter::Local,
            Filter::Fixed,
        ];
        for (chip, filter) in self.chips.iter().zip(filters) {
            chip.set_active(filter == self.filter.get());
        }
        self.updating_chips.set(false);
    }

    fn update_fades(&self) {
        let adjustment = self.scroller.vadjustment();
        let value = adjustment.value();
        let rows = self.rows.borrow().len();
        // Bottom of the last row in the scroller's own coordinates. The fade is
        // only a hint that more grid exists below: once the last row is on
        // screen it must disappear instead of dimming the covers.
        let content_last = if rows == 0 {
            0.0
        } else {
            (super::FOCUS_BLEED
                + (rows as i32 - 1) * (self.card_h.get() + ROW_GAP)
                + self.card_h.get()) as f64
        };
        let bottom = value + adjustment.page_size();
        // At the resting position the first row sits only the focus bleed below
        // the viewport top: masking it would dim the covers, so the top fade
        // only appears once the content is really scrolled.
        self.fade_top
            .set_opacity(if value > super::FOCUS_BLEED as f64 {
                1.0
            } else {
                0.0
            });
        self.fade_bottom
            .set_opacity(if bottom + 24.0 < content_last {
                1.0
            } else {
                0.0
            });
    }

    fn scroll_to_index(&self, index: usize, animate: bool) {
        let cols = self.cols.get().max(1) as usize;
        let row = index / cols;
        // Rows start after the grid's top focus bleed, so the scroll targets
        // must include it: otherwise the last row stopped 8 px below the
        // viewport edge and its covers stayed cut.
        let row_top = super::FOCUS_BLEED as f64 + row as f64 * (self.card_h.get() + ROW_GAP) as f64;
        let row_bottom = row_top + self.card_h.get() as f64;
        let adjustment = self.scroller.vadjustment();
        let top = adjustment.value();
        let bottom = top + adjustment.page_size().max(1.0);
        // Keep the selected row a shadow-height above the viewport edge so its
        // `0 16px 38px` shadow is never sliced; the bottom fade only covers the
        // band under it (and disappears at the last row, where the shadow is
        // shown in full).
        let target = if row_top < top {
            (row_top - 8.0).max(adjustment.lower())
        } else if row_bottom + GRID_SHADOW_ROOM > bottom {
            (row_bottom - adjustment.page_size() + GRID_SHADOW_ROOM)
                .min(adjustment.upper() - adjustment.page_size())
        } else {
            return;
        };
        if animate {
            self.animate_scroll(adjustment, target);
        } else {
            adjustment.set_value(target);
        }
    }

    fn animate_scroll(&self, adjustment: gtk::Adjustment, target: f64) {
        let token = self.scroll_token.get() + 1;
        self.scroll_token.set(token);
        let from = adjustment.value();
        if (from - target).abs() < 0.5 {
            adjustment.set_value(target);
            return;
        }
        let cell = self.scroll_token.clone();
        let mut step = 0u32;
        const STEPS: u32 = 20;
        glib::timeout_add_local(Duration::from_millis(16), move || {
            if cell.get() != token {
                return glib::ControlFlow::Break;
            }
            step += 1;
            let progress = (step as f64 / STEPS as f64).min(1.0);
            let eased = 1.0 - (1.0 - progress).powi(3);
            adjustment.set_value(from + (target - from) * eased);
            if step >= STEPS {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    fn render_visible(&self, bp: &Rc<BigPicture>, force: bool) {
        let total = self.items.borrow().len();
        if total == 0 || self.rows.borrow().is_empty() {
            return;
        }
        let cols = self.cols.get().max(1) as usize;
        let row_height = (self.card_h.get() + ROW_GAP).max(1) as f64;
        let adjustment = self.scroller.vadjustment();
        let top = adjustment.value().max(0.0);
        let viewport = self.scroller.height().max(1) as f64;
        let bottom = top + viewport;
        let first = ((top / row_height).floor() as usize).saturating_sub(PREFETCH_ROWS);
        let last = (((bottom / row_height).ceil() as usize) + PREFETCH_ROWS)
            .min(self.rows.borrow().len().saturating_sub(1));
        if !force && self.last_range.get() == (first, last) {
            return;
        }
        self.last_range.set((first, last));

        let stale: Vec<usize> = {
            let rendered = self.rendered.borrow();
            rendered
                .keys()
                .copied()
                .filter(|row| *row < first || *row > last)
                .collect()
        };
        for row in stale {
            if let Some(cards) = self.rendered.borrow_mut().remove(&row)
                && let Some(row_box) = self.rows.borrow().get(row).cloned()
            {
                for card in cards {
                    row_box.remove(&card.button);
                    card.set_selected(false, false);
                    card.unbind();
                    self.pool.borrow_mut().push(card);
                }
            }
        }

        for row_index in first..=last {
            if self.rendered.borrow().contains_key(&row_index) {
                continue;
            }
            let Some(row_box) = self.rows.borrow().get(row_index).cloned() else {
                continue;
            };
            let mut cards = Vec::with_capacity(cols);
            let in_row = (total - row_index * cols).min(cols);
            for col in 0..cols {
                let index = row_index * cols + col;
                if index >= total {
                    break;
                }
                let id = self.items.borrow()[index].clone();
                let Some(game) = bp.ui.state.borrow().library.game(&id).cloned() else {
                    continue;
                };
                let card = self.take_card(bp);
                card.bind(bp, &game, self.cover_w.get(), self.cover_h.get());
                card.set_selected(false, false);
                // The row has one uniform spacing; the few leftover pixels are
                // added after its last cover so the grid ends flush right.
                if col + 1 == in_row {
                    card.button.set_margin_end(self.gap_extra.get());
                }
                row_box.append(&card.button);
                cards.push(card);
            }
            self.rendered.borrow_mut().insert(row_index, cards);
        }
        self.apply_selection_classes(false);
    }

    fn take_card(&self, bp: &Rc<BigPicture>) -> Rc<Card> {
        let card = self
            .pool
            .borrow_mut()
            .pop()
            .unwrap_or_else(|| Card::new(bp));
        // Cards are recycled across layouts with different column counts.
        card.button.set_margin_end(0);
        card
    }

    fn apply_selection_classes(&self, animate: bool) {
        let Some(selected_id) = self.selected_id() else {
            return;
        };
        for cards in self.rendered.borrow().values() {
            for card in cards {
                let selected = card.is_game(&selected_id);
                card.set_selected(selected, animate);
            }
        }
    }

    fn card_for_id(&self, game_id: &str) -> Option<Rc<Card>> {
        for cards in self.rendered.borrow().values() {
            for card in cards {
                if card.is_game(game_id) {
                    return Some(card.clone());
                }
            }
        }
        None
    }

    fn unrender_all(&self) {
        let rows = self.rendered.borrow_mut().drain().collect::<Vec<_>>();
        for (row, cards) in rows {
            if let Some(row_box) = self.rows.borrow().get(row).cloned() {
                for card in cards {
                    row_box.remove(&card.button);
                    card.set_selected(false, false);
                    card.unbind();
                    self.pool.borrow_mut().push(card);
                }
            }
        }
        self.last_range.set((usize::MAX, usize::MAX));
    }

    pub(crate) fn update_statuses(&self, bp: &Rc<BigPicture>) {
        let lang = bp.lang();
        for cards in self.rendered.borrow().values() {
            for card in cards {
                if let Some(id) = card.game_id() {
                    card.set_status(lang, bp.ui.game_status(&id), bp.reduce_motion());
                }
            }
        }
    }

    pub(crate) fn apply_thumbnail(&self, game_id: &str, generation: u64, path: Option<&Path>) {
        for cards in self.rendered.borrow().values() {
            for card in cards {
                if card.is_game(game_id)
                    && card.generation() == generation
                    && let Some(path) = path
                {
                    card.apply_thumbnail(path);
                }
            }
        }
    }

    pub(crate) fn refresh_game(&self, bp: &Rc<BigPicture>, game_id: &str) {
        let Some(game) = bp.ui.state.borrow().library.game(game_id).cloned() else {
            return;
        };
        // Use the fitted cover metrics, not `size.grid_w`: the latter is only
        // the preferred width used to choose the column count. Rebinding a card
        // at that size makes it overflow its row and push the grid wider.
        let cover_w = self.cover_w.get();
        let cover_h = self.cover_h.get();
        for cards in self.rendered.borrow().values() {
            for card in cards {
                if card.is_game(game_id) {
                    card.reload(bp, &game, cover_w, cover_h);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rogue_launcher_core::model::LaunchMode;

    #[test]
    fn chip_counts_come_from_the_whole_model() {
        let steam = Game::new("steam:1", "A", Source::Steam, LaunchMode::Steam);
        let epic = Game::new("epic:1", "B", Source::Epic, LaunchMode::Epic);
        let mut local = Game::new("local:1", "C", Source::Local, LaunchMode::Umu);
        local.online_fix = true;
        let mut hidden = Game::new("steam:2", "D", Source::Steam, LaunchMode::Steam);
        hidden.hidden = true;
        let games = [steam, epic, local, hidden];
        assert_eq!(filter_counts(&games), [3, 1, 1, 1, 1]);
    }

    #[test]
    fn grid_rows_end_exactly_on_the_content_edge_at_every_cover_size() {
        // The preferred cover is fixed; only the window width changes the
        // number of columns and the stretch of the row.
        for available in [640, 1024, 1280, 1614, 1760] {
            for target in [96, 139, 198, 240, 297, 594] {
                let (cols, slot_w, gap, gap_extra, row_width) = grid_fit(available, target);
                assert_eq!(
                    row_width, available,
                    "available={available} target={target}"
                );
                assert!((1..=12).contains(&cols));
                assert!(slot_w >= 84);
                assert!(gap >= CARD_GAP || cols == 1);
                assert!(gap_extra < cols.saturating_sub(1).max(1));
            }
        }
    }
}
