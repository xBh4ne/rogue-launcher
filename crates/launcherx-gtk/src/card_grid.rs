// SPDX-License-Identifier: GPL-3.0-or-later

//! Card grid with a fixed gap and cards that stretch to fill the row.
//!
//! GTK has no CSS `repeat(auto-fill, minmax(180px, 1fr))`. A `GtkFlowBox`
//! cannot do it either: its children are padded by the theme (3 px per side),
//! the leftover is distributed between them, and the widget has no hook that
//! runs on every allocation, so a timer was needed to follow the window size.
//!
//! This module owns a real `GtkLayoutManager` for the desktop grid. The maths
//! lives in [metrics_for] and [column_bounds], pure functions covered by tests:
//! cards never go below the configured minimum (default [MIN_CARD_W]), grow to
//! absorb the slack, and the gap is
//! exactly [GRID_GAP] between every pair, with the last card ending on the
//! right edge. Everything is computed during allocation, so a resize never
//! shows a frame with the wrong gap.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;

/// Default smallest card width; the cover-size preset can lower or raise it.
pub(crate) const MIN_CARD_W: i32 = 180;
/// The only gap source: spacing between cards, horizontally and vertically.
pub(crate) const GRID_GAP: i32 = 14;

/// Geometry for one grid width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GridMetrics {
    pub cols: i32,
    /// Width used for the card height. Columns differ by at most one pixel;
    /// using the nominal value keeps every card in a row the same height.
    pub card_w: i32,
    /// Effective width the columns are laid out in. It only differs from the
    /// requested width when the grid is narrower than a single card, which the
    /// window minimum prevents; then the card is clipped instead of shrinking
    /// below the configured minimum.
    pub width: i32,
}

/// Columns and nominal card width for an available `width`.
pub(crate) fn metrics_for(width: i32, min_width: i32, gap: i32) -> GridMetrics {
    let min_width = min_width.max(1);
    let gap = gap.max(0);
    let width = width.max(min_width);
    let cols = (((width + gap) as f64) / ((min_width + gap) as f64))
        .floor()
        .max(1.0) as i32;
    let card_w = ((width - (cols - 1) * gap) as f64 / cols as f64).round() as i32;
    GridMetrics {
        cols,
        card_w,
        width,
    }
}

/// Like [`metrics_for`], optionally capping the number of columns. A cap makes
/// the remaining cards stretch to the row width (used by the cover manager,
/// whose slots have a fixed maximum column count).
pub(crate) fn metrics_for_capped(
    width: i32,
    min_width: i32,
    gap: i32,
    max_cols: i32,
) -> GridMetrics {
    let mut metrics = metrics_for(width, min_width, gap);
    if max_cols > 0 && metrics.cols > max_cols {
        metrics.cols = max_cols;
        metrics.card_w =
            ((metrics.width - (max_cols - 1) * gap.max(0)) as f64 / max_cols as f64).round() as i32;
    }
    metrics
}

/// Exact pixel bounds of one column.
///
/// `x_i = round(i * step)` with `step = (width + gap) / cols`, and the card is
/// as wide as the distance to the next column minus the gap. Rounding the
/// boundaries instead of the width keeps every gap at exactly `gap` and makes
/// the last card end on `width`, with no accumulated drift.
pub(crate) fn column_bounds(width: i32, cols: i32, gap: i32, index: i32) -> (i32, i32) {
    let cols = cols.max(1);
    let step = (width + gap) as f64 / cols as f64;
    let x = (index as f64 * step).round() as i32;
    let next = ((index + 1) as f64 * step).round() as i32;
    (x, (next - gap - x).max(1))
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct GridLayout {
        pub min_width: Cell<i32>,
        pub gap: Cell<i32>,
        /// Zero means unlimited; a positive value caps the columns.
        pub max_cols: Cell<i32>,
        /// Last allocated size, used to notice resizes and layout changes.
        pub allocated: Cell<(i32, i32)>,
        pub on_layout_changed: RefCell<Option<Rc<dyn Fn()>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for GridLayout {
        const NAME: &'static str = "LxCardGridLayout";
        type Type = super::GridLayoutObj;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for GridLayout {}

    impl LayoutManagerImpl for GridLayout {
        fn request_mode(&self, _widget: &gtk::Widget) -> gtk::SizeRequestMode {
            // The height depends on the width: cards are exactly the 2:3 cover.
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(
            &self,
            widget: &gtk::Widget,
            orientation: gtk::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let min_width = self.min_width.get().max(1);
            let gap = self.gap.get().max(0);
            if orientation == gtk::Orientation::Horizontal {
                // One card is the minimum, so the window can always shrink to
                // the width of a single column.
                return (min_width, min_width, -1, -1);
            }
            let width = if for_size >= 0 { for_size } else { min_width };
            let metrics = metrics_for_capped(width, min_width, gap, self.max_cols.get());
            let visible = visible_children(widget);
            if visible == 0 {
                return (0, 0, -1, -1);
            }
            let card_h = card_height(widget, metrics.card_w);
            let rows = (visible + metrics.cols - 1) / metrics.cols;
            let total = rows * card_h + (rows - 1).max(0) * gap;
            (total, total, -1, -1)
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, _baseline: i32) {
            let min_width = self.min_width.get().max(1);
            let gap = self.gap.get().max(0);
            let metrics = metrics_for_capped(width, min_width, gap, self.max_cols.get());
            if metrics.cols < 1 {
                return;
            }
            let card_h = card_height(widget, metrics.card_w);
            if card_h <= 0 {
                return;
            }
            let mut child = widget.first_child();
            let mut index = 0;
            while let Some(current) = child {
                child = current.next_sibling();
                if !current.should_layout() {
                    continue;
                }
                let col = index % metrics.cols;
                let row = index / metrics.cols;
                let (x, card_w) = column_bounds(metrics.width, metrics.cols, gap, col);
                let y = row * (card_h + gap);
                if x >= width {
                    continue;
                }
                let card_w = card_w.min(width - x).max(1);
                // GTK4 positions a child through the transform passed to
                // allocate(); there is no x/y property to set.
                let transform = gtk::gsk::Transform::new()
                    .translate(&gtk::graphene::Point::new(x as f32, y as f32));
                current.allocate(card_w, card_h, -1, Some(transform));
                index += 1;
            }
            if self.allocated.replace((width, height)) != (width, height) {
                let callback = self.on_layout_changed.borrow().clone();
                if let Some(callback) = callback {
                    callback();
                }
            }
        }
    }

    #[derive(Default)]
    pub struct CardGrid;

    #[glib::object_subclass]
    impl ObjectSubclass for CardGrid {
        const NAME: &'static str = "LxCardGrid";
        type Type = super::CardGrid;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for CardGrid {
        fn constructed(&self) {
            self.parent_constructed();
            let layout = super::GridLayoutObj::with_metrics(MIN_CARD_W, GRID_GAP, 0);
            self.obj().set_layout_manager(Some(layout));
        }

        fn dispose(&self) {
            // Manually parented children must be unparented before the grid is
            // finalized. Otherwise GTK warns and leaves them with a dangling
            // parent pointer, which segfaults on the next style pass (e.g.
            // opening Big Picture after the cover manager closed).
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for CardGrid {}
}

glib::wrapper! {
    pub struct GridLayoutObj(ObjectSubclass<imp::GridLayout>) @extends gtk::LayoutManager;
}

impl GridLayoutObj {
    fn with_metrics(min_width: i32, gap: i32, max_cols: i32) -> Self {
        let layout: Self = glib::Object::new();
        let imp = layout.imp();
        imp.min_width.set(min_width);
        imp.gap.set(gap);
        imp.max_cols.set(max_cols);
        layout
    }
}

impl Default for GridLayoutObj {
    fn default() -> Self {
        Self::with_metrics(MIN_CARD_W, GRID_GAP, 0)
    }
}

glib::wrapper! {
    /// Container for the cover grid: plain children, laid out by
    /// [GridLayoutObj]. It owns no spacing of its own.
    pub struct CardGrid(ObjectSubclass<imp::CardGrid>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for CardGrid {
    fn default() -> Self {
        Self::new()
    }
}

impl CardGrid {
    pub(crate) fn new() -> Self {
        glib::Object::new()
    }

    /// Grid with custom metrics: minimum card width, gap and optional column
    /// cap (zero means unlimited).
    pub(crate) fn with_metrics(min_width: i32, gap: i32, max_cols: i32) -> Self {
        let grid: Self = glib::Object::new();
        if let Some(layout) = grid.layout_manager().and_downcast::<GridLayoutObj>() {
            let imp = layout.imp();
            imp.min_width.set(min_width.max(1));
            imp.gap.set(gap.max(0));
            imp.max_cols.set(max_cols.max(0));
        }
        grid
    }

    pub(crate) fn append(&self, child: &impl IsA<gtk::Widget>) {
        let child = child.as_ref();
        child.unparent();
        child.set_parent(self);
    }

    pub(crate) fn remove(&self, child: &impl IsA<gtk::Widget>) {
        child.as_ref().unparent();
    }

    /// Runs `callback` whenever the grid allocation changes size. Used to
    /// re-evaluate visible animated covers after the compositor resizes the
    /// window or the sidebar/cover size changes the layout.
    pub(crate) fn connect_layout_changed(&self, callback: impl Fn() + 'static) {
        if let Some(layout) = self.layout_manager().and_downcast::<GridLayoutObj>() {
            layout
                .imp()
                .on_layout_changed
                .replace(Some(Rc::new(callback)));
        }
    }

    /// Base card width, from the desktop preset. The layout recalculates at
    /// the next allocation; no timer involved.
    pub(crate) fn set_min_width(&self, width: i32) {
        let width = width.clamp(120, 320);
        if let Some(layout) = self.layout_manager().and_downcast::<GridLayoutObj>() {
            let imp = layout.imp();
            if imp.min_width.get() != width {
                imp.min_width.set(width);
                // The minimum changes the measure, not just the placement.
                self.queue_resize();
            }
        }
    }

    /// Columns at the current allocation. Index based navigation uses it
    /// instead of widget coordinates.
    #[allow(dead_code)]
    pub(crate) fn columns(&self) -> i32 {
        let (min_width, gap, max_cols) = self
            .layout_manager()
            .and_downcast::<GridLayoutObj>()
            .map(|layout| {
                let imp = layout.imp();
                (imp.min_width.get(), imp.gap.get(), imp.max_cols.get())
            })
            .unwrap_or((MIN_CARD_W, GRID_GAP, 0));
        metrics_for_capped(self.width(), min_width, gap, max_cols).cols
    }

    #[allow(dead_code)]
    pub(crate) fn card_width(&self) -> i32 {
        let (min_width, gap, max_cols) = self
            .layout_manager()
            .and_downcast::<GridLayoutObj>()
            .map(|layout| {
                let imp = layout.imp();
                (imp.min_width.get(), imp.gap.get(), imp.max_cols.get())
            })
            .unwrap_or((MIN_CARD_W, GRID_GAP, 0));
        metrics_for_capped(self.width(), min_width, gap, max_cols).card_w
    }
}

/// Natural height of the first visible card at `card_w`. Every card has the
/// same height: the 2:3 cover; the title is an overlay and never measured.
fn card_height(widget: &gtk::Widget, card_w: i32) -> i32 {
    let mut child = widget.first_child();
    while let Some(current) = child {
        if current.should_layout() {
            let (_, natural, _, _) = current.measure(gtk::Orientation::Vertical, card_w.max(1));
            return natural.max(1);
        }
        child = current.next_sibling();
    }
    0
}

fn visible_children(widget: &gtk::Widget) -> i32 {
    let mut count = 0;
    let mut child = widget.first_child();
    while let Some(current) = child {
        if current.should_layout() {
            count += 1;
        }
        child = current.next_sibling();
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i32 = 180;
    const GAP: i32 = 14;

    fn sum_row(width: i32, cols: i32) -> i32 {
        (0..cols)
            .map(|index| column_bounds(width, cols, GAP, index).1)
            .sum::<i32>()
            + (cols - 1) * GAP
    }

    #[test]
    fn column_cap_stretches_cards_to_fill_the_row() {
        let metrics = metrics_for_capped(900, 118, 10, 7);
        assert_eq!(metrics.cols, 7);
        assert_eq!(metrics.card_w, 120);
        // A cap above the natural column count changes nothing.
        let uncapped = metrics_for_capped(749, 118, 10, 7);
        assert_eq!(uncapped.cols, metrics_for(749, 118, 10).cols);
    }

    #[test]
    fn every_width_from_400_to_3840_keeps_the_gap_and_fills_the_row() {
        for width in 400..=3840 {
            let metrics = metrics_for(width, MIN, GAP);
            assert!(metrics.cols >= 1, "width={width}");
            let mut total = 0;
            for index in 0..metrics.cols {
                let (x, card_w) = column_bounds(metrics.width, metrics.cols, GAP, index);
                // Cards never shrink below the minimum.
                assert!(card_w >= MIN, "width={width} col={index} w={card_w}");
                if index + 1 < metrics.cols {
                    let (next_x, _) = column_bounds(metrics.width, metrics.cols, GAP, index + 1);
                    // Gap is exactly GAP, not GAP +/- 1.
                    assert_eq!(
                        next_x - (x + card_w),
                        GAP,
                        "width={width} between {index} and {}",
                        index + 1
                    );
                }
                total += card_w;
            }
            total += (metrics.cols - 1) * GAP;
            // The row ends flush on the right edge, at the pixel.
            assert_eq!(total, width, "width={width} cols={}", metrics.cols);
            assert_eq!(sum_row(width, metrics.cols), width);
        }
    }

    #[test]
    fn a_new_column_resets_the_cards_to_the_minimum() {
        let mut previous = metrics_for(400, MIN, GAP);
        let mut resets = 0;
        for width in 401..=3840 {
            let metrics = metrics_for(width, MIN, GAP);
            if metrics.cols == previous.cols + 1 {
                resets += 1;
                assert!(
                    (MIN..=MIN + 2).contains(&metrics.card_w),
                    "width={width} card_w={}",
                    metrics.card_w
                );
            }
            // Continuous growth: never a jump before the column changes.
            if metrics.cols == previous.cols {
                assert!(metrics.card_w >= previous.card_w);
            }
            previous = metrics;
        }
        assert!(resets >= 15, "resets={resets}");
    }

    #[test]
    fn narrowing_mirrors_widening_without_flicker() {
        for width in 401..=3840 {
            let wide = metrics_for(width, MIN, GAP);
            let narrow = metrics_for(width - 1, MIN, GAP);
            assert_eq!(wide, metrics_for(width, MIN, GAP));
            if wide.cols == narrow.cols {
                // One pixel narrower never makes the cards wider.
                assert!(wide.card_w >= narrow.card_w, "width={width}");
            } else {
                // Dropping a column makes the remaining cards wider again and
                // the new column starts at the minimum. On very narrow windows
                // two columns can be wide; that is the same rule, not a second
                // mode.
                assert_eq!(wide.cols, narrow.cols + 1);
                assert!(narrow.card_w >= MIN, "width={} {narrow:?}", width - 1);
                assert!(
                    (MIN..=MIN + 2).contains(&wide.card_w),
                    "width={width} {wide:?}"
                );
            }
        }
    }

    #[test]
    fn narrower_than_one_card_keeps_the_minimum_and_clips() {
        let metrics = metrics_for(120, MIN, GAP);
        assert_eq!(metrics.cols, 1);
        assert_eq!(metrics.width, MIN);
        let (x, card_w) = column_bounds(metrics.width, metrics.cols, GAP, 0);
        assert_eq!(x, 0);
        assert_eq!(card_w, MIN);
    }

    #[test]
    fn a_single_card_fills_the_row() {
        let metrics = metrics_for(500, MIN, GAP);
        // 500 fits two columns at the minimum? 2*180+14=374 yes, so check the
        // last row case: 500 with 3 columns is impossible, 2 columns fill it.
        assert_eq!(metrics.cols, 2);
        assert_eq!(sum_row(500, metrics.cols), 500);
        let one = metrics_for(MIN, MIN, GAP);
        assert_eq!(one.cols, 1);
        assert_eq!(column_bounds(one.width, one.cols, GAP, 0), (0, MIN));
    }
}
