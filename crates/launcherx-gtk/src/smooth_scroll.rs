// SPDX-License-Identifier: GPL-3.0-or-later

//! Fluid mouse-wheel scrolling for every list and grid.
//!
//! GTK scrolls a `ScrolledWindow` in discrete jumps for wheel events while
//! touchpad/surface events are already smooth. A capture-phase scroll
//! controller turns wheel notches into an eased adjustment animation; surface
//! (touchpad) events are left to GTK's native handling.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;

/// Fraction of the visible page moved by one wheel notch.
const WHEEL_PAGE_FRACTION: f64 = 0.12;
/// Clamp for the per-notch distance so tiny and huge viewports both feel right.
const MIN_WHEEL_STEP: f64 = 48.0;
const MAX_WHEEL_STEP: f64 = 128.0;
/// Exponential follow speed; larger values settle faster.
const FOLLOW_SPEED: f64 = 18.0;
/// Below this many pixels the animation snaps to the target.
const STOP_EPSILON: f64 = 0.25;

struct ScrollState {
    v: gtk::Adjustment,
    h: gtk::Adjustment,
    v_target: Cell<f64>,
    h_target: Cell<f64>,
    v_active: Cell<bool>,
    h_active: Cell<bool>,
    animating: Cell<bool>,
    last_frame: Cell<Option<i64>>,
    /// True while we write the adjustment ourselves, so the value-changed
    /// handler can tell external changes (scrollbar drag, app jump) apart.
    programmatic: Cell<bool>,
}

impl ScrollState {
    fn new(v: gtk::Adjustment, h: gtk::Adjustment) -> Self {
        Self {
            v,
            h,
            v_target: Cell::new(0.0),
            h_target: Cell::new(0.0),
            v_active: Cell::new(false),
            h_active: Cell::new(false),
            animating: Cell::new(false),
            last_frame: Cell::new(None),
            programmatic: Cell::new(false),
        }
    }
}

fn scrollable_range(adjustment: &gtk::Adjustment) -> f64 {
    (adjustment.upper() - adjustment.lower() - adjustment.page_size()).max(0.0)
}

fn clamp_target(adjustment: &gtk::Adjustment, value: f64) -> f64 {
    let lower = adjustment.lower();
    let upper = (adjustment.upper() - adjustment.page_size()).max(lower);
    value.clamp(lower, upper)
}

fn wheel_step(page_size: f64) -> f64 {
    (page_size * WHEEL_PAGE_FRACTION).clamp(MIN_WHEEL_STEP, MAX_WHEEL_STEP)
}

fn approach(current: f64, target: f64, dt: f64) -> f64 {
    let alpha = 1.0 - (-dt * FOLLOW_SPEED).exp();
    current + (target - current) * alpha
}

fn step_axis(
    adjustment: &gtk::Adjustment,
    target_cell: &Cell<f64>,
    active_cell: &Cell<bool>,
    programmatic: &Cell<bool>,
    dt: f64,
) -> bool {
    if !active_cell.get() {
        return false;
    }
    let target = clamp_target(adjustment, target_cell.get());
    target_cell.set(target);
    let current = adjustment.value();
    let distance = target - current;
    if distance.abs() <= STOP_EPSILON {
        if distance != 0.0 {
            programmatic.set(true);
            adjustment.set_value(target);
            programmatic.set(false);
        }
        active_cell.set(false);
        return false;
    }
    let next = approach(current, target, dt);
    let next = if distance > 0.0 {
        next.min(target)
    } else {
        next.max(target)
    };
    programmatic.set(true);
    adjustment.set_value(next);
    programmatic.set(false);
    true
}

/// Installs smooth mouse-wheel reading on one scrolled window. Idempotent.
pub(crate) fn install(scroller: &gtk::ScrolledWindow) {
    const MARKER: &str = "lx-smooth-scroll";
    // SAFETY: the marker is only set/read on the GTK main thread and stores a
    // plain bool owned by the widget; no pointer is ever dereferenced.
    unsafe {
        if scroller.data::<bool>(MARKER).is_some() {
            return;
        }
        scroller.set_data(MARKER, true);
    }
    let state = Rc::new(ScrollState::new(
        scroller.vadjustment(),
        scroller.hadjustment(),
    ));
    // Cancel the tween when something else moves the scroll position
    // (scrollbar drag, controller navigation, programmatic tab reset).
    for adjustment in [&state.v, &state.h] {
        let weak_state = Rc::downgrade(&state);
        adjustment.connect_value_changed(move |_| {
            if let Some(state) = weak_state.upgrade()
                && state.animating.get()
                && !state.programmatic.get()
            {
                state.v_active.set(false);
                state.h_active.set(false);
            }
        });
    }
    let controller = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    let scroll_state = state.clone();
    let weak_scroller = scroller.downgrade();
    controller.connect_scroll(move |controller, dx, dy| {
        if controller.unit() != gtk::gdk::ScrollUnit::Wheel {
            // Touchpad/surface scroll is already fluid; cancel any in-flight
            // wheel tween so the two never fight over the adjustment.
            scroll_state.v_active.set(false);
            scroll_state.h_active.set(false);
            return glib::Propagation::Proceed;
        }
        let horizontal = dx.abs() > dy.abs();
        let use_h = horizontal && scrollable_range(&scroll_state.h) > 0.5;
        let use_v = !horizontal && scrollable_range(&scroll_state.v) > 0.5;
        if !use_h && !use_v {
            // Let parent scrollers or custom handlers (e.g. the Big Picture
            // Home rail, which maps the wheel to selection changes) receive it.
            return glib::Propagation::Proceed;
        }
        let (adjustment, delta, target_cell, active_cell) = if use_h {
            (
                &scroll_state.h,
                dx,
                &scroll_state.h_target,
                &scroll_state.h_active,
            )
        } else {
            (
                &scroll_state.v,
                dy,
                &scroll_state.v_target,
                &scroll_state.v_active,
            )
        };
        if delta.abs() < 1e-6 {
            return glib::Propagation::Proceed;
        }
        let base = if scroll_state.animating.get() && active_cell.get() {
            target_cell.get()
        } else {
            adjustment.value()
        };
        let step = wheel_step(adjustment.page_size());
        let target = clamp_target(adjustment, base + delta * step);
        target_cell.set(target);
        active_cell.set(true);
        if !scroll_state.animating.get() {
            let Some(widget) = weak_scroller.upgrade() else {
                return glib::Propagation::Proceed;
            };
            scroll_state.animating.set(true);
            scroll_state.last_frame.set(None);
            start_tick(widget.upcast_ref::<gtk::Widget>(), scroll_state.clone());
        }
        glib::Propagation::Stop
    });
    scroller.add_controller(controller);
}

fn start_tick(widget: &gtk::Widget, state: Rc<ScrollState>) {
    widget.add_tick_callback(move |_, clock| {
        let now = clock.frame_time();
        let dt = match state.last_frame.replace(Some(now)) {
            Some(previous) => {
                (now.saturating_sub(previous) as f64 / 1_000_000.0).clamp(0.001, 0.05)
            }
            None => 1.0 / 60.0,
        };
        let vertical = step_axis(
            &state.v,
            &state.v_target,
            &state.v_active,
            &state.programmatic,
            dt,
        );
        let horizontal = step_axis(
            &state.h,
            &state.h_target,
            &state.h_active,
            &state.programmatic,
            dt,
        );
        if vertical || horizontal {
            glib::ControlFlow::Continue
        } else {
            state.animating.set(false);
            state.last_frame.set(None);
            glib::ControlFlow::Break
        }
    });
}

/// Installs smooth scrolling on every scroller in `root`. Used after an
/// `AdwDialog` is presented, because libadwaita creates the preferences page's
/// internal scroller lazily. Idempotent.
pub(crate) fn attach_tree(root: &impl IsA<gtk::Widget>) {
    walk(root.upcast_ref());
}

/// Attaches smooth scrolling to every scroller currently in `window` and again
/// shortly after an `AdwDialog` presentation, once libadwaita has built the
/// dialog page's internal scroller.
pub(crate) fn attach_window(window: &impl IsA<gtk::Window>) {
    let window = window.upcast_ref::<gtk::Window>();
    attach_tree(window);
    let immediate = window.downgrade();
    glib::timeout_add_local_once(Duration::from_millis(60), move || {
        if let Some(window) = immediate.upgrade() {
            attach_tree(&window);
        }
    });
    let later = window.downgrade();
    glib::timeout_add_local_once(Duration::from_millis(260), move || {
        if let Some(window) = later.upgrade() {
            attach_tree(&window);
        }
    });
}

fn walk(widget: &gtk::Widget) {
    if let Some(scroller) = widget.downcast_ref::<gtk::ScrolledWindow>() {
        install(scroller);
    }
    let mut child = widget.first_child();
    while let Some(current) = child {
        walk(&current);
        child = current.next_sibling();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_step_is_bounded_and_scales_with_the_viewport() {
        assert_eq!(wheel_step(100.0), MIN_WHEEL_STEP);
        assert_eq!(wheel_step(700.0), 84.0);
        assert_eq!(wheel_step(5000.0), MAX_WHEEL_STEP);
    }

    #[test]
    fn approach_moves_towards_the_target_without_overshooting() {
        let next = approach(0.0, 100.0, 1.0 / 60.0);
        assert!(next > 0.0 && next < 100.0);
        let almost = approach(99.0, 100.0, 1.0 / 60.0);
        assert!(almost > 99.0 && almost < 100.0);
    }
}
