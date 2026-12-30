// SPDX-License-Identifier: GPL-3.0-or-later

//! Grid tiles.
//!
//! Widget construction is kept out of the main window module: it only depends
//! on the game data, the shared `Ui` state and the existing handles, which also
//! makes the layout code easier to navigate.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use adw::prelude::*;

use rogue_launcher_core::i18n;
use rogue_launcher_core::model::Game;
use rogue_launcher_core::settings::CoverSize;

use crate::app::{TileHandle, Ui};
use crate::cursors;
use crate::dialogs;
use crate::jobs::CoverTarget;

/// Diagnostic env flags, evaluated once per process instead of per tile.
fn show_titles_diag() -> bool {
    static VALUE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *VALUE.get_or_init(|| std::env::var_os("LX_SHOW_TITLES").is_some())
}

fn title_diag() -> bool {
    static VALUE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *VALUE.get_or_init(|| std::env::var_os("LX_TITLE_DIAG").is_some())
}

/// A small hand-drawn spinner used by the status pill and the tile overlay.
///
/// A faint track and a rotating bright arc, driven by our own 40 ms timer so
/// it animates regardless of the theme's spinner style. The arc scales with
/// the requested size.
#[derive(Clone)]
pub(crate) struct SpinWheel {
    area: gtk::DrawingArea,
    phase: Rc<Cell<u32>>,
    tick: Rc<RefCell<Option<glib::SourceId>>>,
}

impl SpinWheel {
    pub(crate) fn new(size: i32) -> Self {
        let phase = Rc::new(Cell::new(0u32));
        let area = gtk::DrawingArea::builder()
            .width_request(size)
            .height_request(size)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .can_target(false)
            .visible(false)
            .build();
        let draw_phase = phase.clone();
        area.set_draw_func(move |area, cr, width, height| {
            let color = area.color();
            let extent = width.min(height) as f64;
            let cx = width as f64 / 2.0;
            let cy = height as f64 / 2.0;
            let radius = (extent * 0.32).max(3.0);
            let line = (extent * 0.13).max(1.6);
            let step = std::f64::consts::TAU / 24.0;
            let start = draw_phase.get() as f64 * step - std::f64::consts::FRAC_PI_2;
            let red = color.red() as f64;
            let green = color.green() as f64;
            let blue = color.blue() as f64;
            cr.set_line_width(line);
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            // Faint track and a rotating bright arc: smooth, unlike the
            // discrete dots, and driven by our own timer so it always moves.
            cr.set_source_rgba(red, green, blue, 0.18);
            cr.arc(cx, cy, radius, 0.0, std::f64::consts::TAU);
            let _ = cr.stroke();
            cr.set_source_rgba(red, green, blue, 0.95);
            cr.arc(cx, cy, radius, start, start + std::f64::consts::TAU * 0.72);
            let _ = cr.stroke();
        });
        let tick = Rc::new(RefCell::new(None::<glib::SourceId>));
        let tick_unrealize = tick.clone();
        area.connect_unrealize(move |_| {
            if let Some(id) = tick_unrealize.borrow_mut().take() {
                id.remove();
            }
        });
        Self { area, phase, tick }
    }

    pub(crate) fn widget(&self) -> &gtk::DrawingArea {
        &self.area
    }

    pub(crate) fn set_visible(&self, visible: bool) {
        self.area.set_visible(visible);
    }

    pub(crate) fn start(&self) {
        if self.tick.borrow().is_some() {
            return;
        }
        let area = self.area.clone();
        let phase = self.phase.clone();
        let tick = self.tick.clone();
        let id = glib::timeout_add_local(Duration::from_millis(40), move || {
            if !area.property::<bool>("visible") {
                *tick.borrow_mut() = None;
                return glib::ControlFlow::Break;
            }
            phase.set(phase.get().wrapping_add(1));
            area.queue_draw();
            glib::ControlFlow::Continue
        });
        *self.tick.borrow_mut() = Some(id);
    }

    pub(crate) fn stop(&self) {
        if let Some(id) = self.tick.borrow_mut().take() {
            id.remove();
        }
    }
}

/// Skeleton shimmer used by loading artwork previews.
///
/// One shared 30 fps timer advances the phase and repaints every visible
/// shimmer, so a grid full of loading tiles costs one timer instead of one per
/// tile. The timer only exists while at least one shimmer is mapped and
/// visible; idle pages keep no wakeup alive.
const SHIMMER_FRAME: Duration = Duration::from_millis(33);
const SHIMMER_PERIOD_SECS: f64 = 1.2;

thread_local! {
    static SHIMMER_PHASE: Cell<f64> = const { Cell::new(0.0) };
    static SHIMMER_STATE: RefCell<ShimmerState> = const {
        RefCell::new(ShimmerState {
            areas: Vec::new(),
            source: None,
        })
    };
}

struct ShimmerState {
    areas: Vec<glib::WeakRef<gtk::DrawingArea>>,
    source: Option<glib::SourceId>,
}

fn shimmer_tick() -> glib::ControlFlow {
    SHIMMER_PHASE.with(|phase| {
        let next = (phase.get() + SHIMMER_FRAME.as_secs_f64() / SHIMMER_PERIOD_SECS) % 1.0;
        phase.set(next);
    });
    let active = SHIMMER_STATE.with(|state| {
        let mut state = state.borrow_mut();
        let mut active = 0usize;
        state.areas.retain(|weak| {
            let Some(area) = weak.upgrade() else {
                return false;
            };
            if area.is_visible() && area.is_mapped() {
                area.queue_draw();
                active += 1;
                true
            } else {
                false
            }
        });
        if active == 0 {
            state.source = None;
        }
        active
    });
    if active == 0 {
        glib::ControlFlow::Break
    } else {
        glib::ControlFlow::Continue
    }
}

fn register_shimmer(area: &gtk::DrawingArea) {
    SHIMMER_STATE.with(|state| {
        let mut state = state.borrow_mut();
        let ptr = area.as_ptr();
        if !state.areas.iter().any(|weak| {
            weak.upgrade()
                .is_some_and(|existing| existing.as_ptr() == ptr)
        }) {
            state.areas.push(area.downgrade());
        }
        if state.source.is_none() {
            state.source = Some(glib::timeout_add_local(SHIMMER_FRAME, shimmer_tick));
        }
    });
}

/// A rounded, transparent overlay drawing a moving light band over the
/// underlying widget background (which keeps the theme colour underneath).
#[derive(Clone)]
pub(crate) struct Shimmer {
    area: gtk::DrawingArea,
}

impl Shimmer {
    pub(crate) fn new(radius: f64) -> Self {
        let area = gtk::DrawingArea::builder()
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Fill)
            .hexpand(true)
            .vexpand(true)
            .can_target(false)
            .visible(false)
            .build();
        area.set_draw_func(move |area, cr, width, height| {
            if width <= 0 || height <= 0 {
                return;
            }
            let w = width as f64;
            let h = height as f64;
            let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
            if r > 0.0 {
                cr.new_sub_path();
                cr.arc(w - r, r, r, -std::f64::consts::FRAC_PI_2, 0.0);
                cr.arc(w - r, h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
                cr.arc(
                    r,
                    h - r,
                    r,
                    std::f64::consts::FRAC_PI_2,
                    std::f64::consts::PI,
                );
                cr.arc(
                    r,
                    r,
                    r,
                    std::f64::consts::PI,
                    3.0 * std::f64::consts::FRAC_PI_2,
                );
                cr.close_path();
            } else {
                cr.rectangle(0.0, 0.0, w, h);
            }
            cr.clip();
            let color = area.color();
            let (red, green, blue) = (
                color.red() as f64,
                color.green() as f64,
                color.blue() as f64,
            );
            let phase = SHIMMER_PHASE.with(|phase| phase.get());
            // The whole tile breathes between a dim and a bright glow so a
            // loading placeholder is visible immediately, even when a cached
            // thumbnail only takes a frame or two to arrive.
            let pulse = 0.2 + 0.8 * (0.5 + 0.5 * (phase * std::f64::consts::TAU).sin());
            cr.set_source_rgba(red, green, blue, 0.03 + 0.075 * pulse);
            let _ = cr.paint();
            let band = (w * 0.45).max(72.0);
            let x = -band * 0.5 - h + phase * (w + band + 2.0 * h);
            let gradient = gtk::cairo::LinearGradient::new(x, 0.0, x + band, h);
            let sheen = 0.07 + 0.13 * pulse;
            gradient.add_color_stop_rgba(0.0, red, green, blue, 0.0);
            gradient.add_color_stop_rgba(0.5, red, green, blue, sheen);
            gradient.add_color_stop_rgba(1.0, red, green, blue, 0.0);
            let _ = cr.set_source(&gradient);
            let _ = cr.paint();
        });
        let map_area = area.downgrade();
        area.connect_map(move |_| {
            if let Some(area) = map_area.upgrade()
                && area.is_visible()
            {
                register_shimmer(&area);
            }
        });
        Self { area }
    }

    pub(crate) fn widget(&self) -> &gtk::DrawingArea {
        &self.area
    }

    pub(crate) fn set_visible(&self, visible: bool) {
        if self.area.is_visible() == visible {
            return;
        }
        self.area.set_visible(visible);
        if visible {
            register_shimmer(&self.area);
        }
    }
}

/// Starts the hover marquee when the title is wider than its viewport.
/// The range comes from the scroller adjustment, not the label's layout:
/// inside an overlay GTK can allocate the label at the viewport width even
/// when its text is longer, which previously made the range look like zero.
fn start_marquee(scroll: &gtk::ScrolledWindow, marquee: &Rc<RefCell<Option<glib::SourceId>>>) {
    if marquee.borrow().is_some() {
        return;
    }
    let adjustment = scroll.hadjustment();
    let range = (adjustment.upper() - adjustment.page_size()).max(0.0);
    if range <= 2.0 {
        return;
    }
    adjustment.set_value(0.0);

    #[derive(Clone, Copy)]
    enum Phase {
        StartPause,
        Scrolling,
        EndPause,
    }
    const FRAME_MS: u64 = 33;
    // One second at each end: first letters, then last letters.
    const EDGE_PAUSE_TICKS: u32 = 30;

    let phase = Rc::new(Cell::new(Phase::StartPause));
    let ticks = Rc::new(Cell::new(0u32));
    let scroll_weak = scroll.downgrade();
    let slot = marquee.clone();
    let id = glib::timeout_add_local(Duration::from_millis(FRAME_MS), move || {
        let Some(scroll) = scroll_weak.upgrade() else {
            *slot.borrow_mut() = None;
            return glib::ControlFlow::Break;
        };
        let hadj = scroll.hadjustment();
        let range = (hadj.upper() - hadj.page_size()).max(0.0);
        if range <= 2.0 {
            *slot.borrow_mut() = None;
            return glib::ControlFlow::Break;
        }
        let tick = ticks.get() + 1;
        ticks.set(tick);
        match phase.get() {
            Phase::StartPause => {
                if tick >= EDGE_PAUSE_TICKS {
                    phase.set(Phase::Scrolling);
                    ticks.set(0);
                }
            }
            Phase::Scrolling => {
                let next = hadj.value() + 1.0;
                if next >= range {
                    hadj.set_value(range);
                    phase.set(Phase::EndPause);
                    ticks.set(0);
                } else {
                    hadj.set_value(next);
                }
            }
            Phase::EndPause => {
                if tick >= EDGE_PAUSE_TICKS {
                    hadj.set_value(0.0);
                    phase.set(Phase::StartPause);
                    ticks.set(0);
                }
            }
        }
        glib::ControlFlow::Continue
    });
    *marquee.borrow_mut() = Some(id);
}

pub(crate) fn make_tile(ui: &Rc<Ui>, game: &Game) -> gtk::Overlay {
    let lang = ui.lang();
    let button = gtk::Button::builder()
        .css_classes(["card"])
        .halign(gtk::Align::Fill)
        .valign(gtk::Align::Start)
        .hexpand(true)
        .build();
    button.set_widget_name(&game.id);

    let box_ = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .halign(gtk::Align::Fill)
        .valign(gtk::Align::Start)
        .hexpand(true)
        .build();

    // The card is sized by the layout manager, so the cover must stretch with
    // it instead of carrying a fixed size. `AspectFrame` keeps the 2:3 ratio
    // and gives the card a height-for-width measurement.
    let picture = gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Cover)
        .hexpand(true)
        .vexpand(true)
        .css_classes(["grid-cover"])
        .build();
    // Loading placeholder: the shared spinner replaces the old controller
    // icon while no cover has been decoded for this tile.
    let placeholder = SpinWheel::new(48);
    placeholder.widget().add_css_class("placeholder-icon");
    placeholder.widget().add_css_class("placeholder-spinner");
    placeholder.set_visible(true);
    let placeholder_map = placeholder.clone();
    placeholder.widget().connect_map(move |_| {
        if placeholder_map.widget().is_visible() {
            placeholder_map.start();
        }
    });
    let placeholder_unmap = placeholder.clone();
    placeholder.widget().connect_unmap(move |_| {
        placeholder_unmap.stop();
    });
    let hover = gtk::Box::builder()
        .halign(gtk::Align::Fill)
        .valign(gtk::Align::Fill)
        .hexpand(true)
        .vexpand(true)
        .css_classes(["hover-overlay"])
        .build();

    // Full-cover state overlay: tinted background + centered label/spinner.
    let tint = gtk::Box::builder()
        .halign(gtk::Align::Fill)
        .valign(gtk::Align::Fill)
        .hexpand(true)
        .vexpand(true)
        .build();
    let status_label = gtk::Label::builder()
        .label("")
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .can_target(false)
        .css_classes(["status-label"])
        .build();
    let status_spinner = SpinWheel::new(20);
    status_spinner.widget().add_css_class("status-spinner");
    let status_overlay = gtk::Overlay::builder()
        .halign(gtk::Align::Fill)
        .valign(gtk::Align::Fill)
        .hexpand(true)
        .vexpand(true)
        .can_target(false)
        .css_classes(["status-overlay"])
        .child(&tint)
        .build();
    let status_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .can_target(false)
        .build();
    status_box.append(status_spinner.widget());
    status_box.append(&status_label);
    status_overlay.add_overlay(&status_box);
    // Start invisible with zero opacity so the first fade-in sees 0 -> 1.
    status_overlay.set_opacity(0.0);
    status_overlay.set_visible(false);

    // Title over the cover: hidden until hover, with a bottom shadow that
    // keeps long white names readable on any artwork.
    let name = gtk::Label::builder()
        .label(&game.name)
        .xalign(0.0)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Center)
        .css_classes(["grid-title-label"])
        .build();
    let name_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .hexpand(true)
        .propagate_natural_width(false)
        .halign(gtk::Align::Fill)
        .can_target(false)
        .child(&name)
        .build();
    let title = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .halign(gtk::Align::Fill)
        .valign(gtk::Align::End)
        .hexpand(true)
        .can_target(false)
        .css_classes(["grid-title"])
        .build();
    title.append(&name_scroll);
    if show_titles_diag() {
        title.add_css_class("force-visible");
    }
    if title_diag() {
        let name_probe = name.clone();
        let scroll_probe = name_scroll.clone();
        let title_probe = title.clone();
        let game_name = game.name.clone();
        glib::timeout_add_local_once(Duration::from_millis(1500), move || {
            let layout = name_probe.layout();
            let (logical, ink) = layout.pixel_extents();
            let measure = name_probe.measure(gtk::Orientation::Vertical, name_probe.width().max(1));
            let desc = layout
                .font_description()
                .or_else(|| name_probe.pango_context().font_description());
            let (font_desc, ascent, descent, font_height) = match desc {
                Some(desc) => match name_probe.pango_context().load_font(&desc) {
                    Some(font) => {
                        let metrics = font.metrics(None);
                        (
                            desc.to_string(),
                            metrics.ascent(),
                            metrics.descent(),
                            metrics.height(),
                        )
                    }
                    None => (desc.to_string(), 0, 0, 0),
                },
                None => ("<none>".to_string(), 0, 0, 0),
            };
            eprintln!(
                "TITLE_DIAG name={:?} label={}x{} scroll={} title={} measure={:?} logical={:?} ink={:?} font={:?} ascent={} descent={} height={} mapped={} realized={}",
                game_name,
                name_probe.width(),
                name_probe.height(),
                scroll_probe.height(),
                title_probe.height(),
                measure,
                logical,
                ink,
                font_desc,
                ascent,
                descent,
                font_height,
                name_probe.is_mapped(),
                name_probe.is_realized(),
            );
            let slack = scroll_probe.height() - ink.height();
            eprintln!(
                "TITLE_CLIP name={:?} viewport={} ink={} slack={} ok={}",
                game_name,
                scroll_probe.height(),
                ink.height(),
                slack,
                slack >= 2,
            );
        });
    }

    let cover_stack = gtk::Overlay::builder().child(&picture).build();
    cover_stack.add_overlay(placeholder.widget());
    cover_stack.add_overlay(&hover);
    cover_stack.add_overlay(&title);
    // The overlay must never widen the card: the scroller already caps the
    // label's natural width, but an unmeasured overlay guarantees it.
    cover_stack.set_measure_overlay(&title, false);
    cover_stack.add_overlay(&status_overlay);
    // Show the spinner only while no cover has been decoded; GtkPicture loads
    // static files asynchronously and reports the result via `paintable`.
    let placeholder_ref = placeholder.clone();
    picture.connect_paintable_notify(move |pic| {
        let loading = pic.paintable().is_none();
        placeholder_ref.set_visible(loading);
        if loading {
            if placeholder_ref.widget().is_mapped() {
                placeholder_ref.start();
            }
        } else {
            placeholder_ref.stop();
        }
    });
    let aspect = gtk::AspectFrame::builder()
        .ratio(2.0 / 3.0)
        .obey_child(false)
        .child(&cover_stack)
        .halign(gtk::Align::Fill)
        .hexpand(true)
        .build();
    box_.append(&aspect);

    button.set_child(Some(&box_));

    // Marquee: scroll the title when it does not fit the tile. The title is
    // only visible on hover, so the timer exists only while the pointer is
    // over the card.
    let marquee = Rc::new(RefCell::new(None::<glib::SourceId>));
    let scroll_weak = name_scroll.downgrade();
    let motion = gtk::EventControllerMotion::new();
    {
        let marquee = marquee.clone();
        let scroll_weak = scroll_weak.clone();
        motion.connect_enter(move |_, _, _| {
            if let Some(scroll) = scroll_weak.upgrade() {
                start_marquee(&scroll, &marquee);
            }
        });
    }
    {
        let marquee = marquee.clone();
        motion.connect_leave(move |_| {
            if let Some(id) = marquee.borrow_mut().take() {
                id.remove();
            }
            if let Some(scroll) = scroll_weak.upgrade() {
                scroll.hadjustment().set_value(0.0);
            }
        });
    }
    // Normal button activation (keyboard) launches the game. The pointer path
    // is captured before the button's own gesture so the whole card except the
    // pencil is always a launch target; the pencil is a sibling overlay and
    // never reaches this controller.
    let press_ui = ui.clone();
    let press_id = game.id.clone();
    button.connect_clicked(move |_| {
        tracing::info!("tile keyboard: launching {press_id}");
        press_ui.launch_game(&press_id);
    });
    let click_ui = ui.clone();
    let click_id = game.id.clone();
    let click = gtk::GestureClick::new();
    click.set_button(gtk::gdk::BUTTON_PRIMARY);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    click.connect_pressed(move |gesture, _, _, _| {
        gesture.set_state(gtk::EventSequenceState::Claimed);
        tracing::info!("tile left-click: launching {click_id}");
        click_ui.launch_game(&click_id);
    });
    button.add_controller(click);

    let edit = gtk::Button::builder()
        .icon_name("document-edit-symbolic")
        .tooltip_text(i18n::tr(lang, "edit_game"))
        .halign(gtk::Align::End)
        .valign(gtk::Align::Start)
        .margin_top(8)
        .margin_end(8)
        .css_classes(["flat", "tile-edit"])
        .build();
    // A click on the pencil opens the editor; it must not keep focus when the
    // dialog closes, or the CSS focus style would leave it visible on the card.
    edit.set_focus_on_click(false);
    let edit_ui = ui.clone();
    let edit_id = game.id.clone();
    let edit_card = button.clone();
    edit.connect_clicked(move |_| {
        tracing::info!("tile pencil: editing {edit_id}");
        // Keep focus on the card, never on the pencil: the editor restores the
        // focus it was opened from, and a focused pencil would stay visible.
        edit_card.grab_focus();
        dialogs::open_editor(edit_ui.clone(), &edit_id);
    });

    let tile = gtk::Overlay::builder()
        .hexpand(true)
        .vexpand(true)
        .halign(gtk::Align::Fill)
        .valign(gtk::Align::Fill)
        .css_classes(["tile"])
        .child(&button)
        .build();
    tile.add_overlay(&edit);
    tile.set_measure_overlay(&edit, false);
    tile.add_controller(motion);

    // Keep a handle so a single game can be refreshed without rebuilding the
    // whole grid (which would re-decode every cover).
    ui.tiles.borrow_mut().insert(
        game.id.clone(),
        TileHandle {
            child: tile.clone().upcast::<gtk::Widget>(),
            edit: edit.clone(),
            picture,
            name: name.clone(),
            status_overlay: status_overlay.clone(),
            status_label: status_label.clone(),
            status_spinner: status_spinner.clone(),
            status_fade: Rc::new(RefCell::new(None)),
            generation: Arc::new(AtomicU64::new(0)),
            cover_path: RefCell::new(None),
            animated: Cell::new(false),
            animating: Cell::new(false),
        },
    );
    ui.enqueue_cover(CoverTarget::Grid(game.id.clone()), game);
    cursors::apply_tree(&tile);
    tile
}

/// Thumbnail size requested for grid covers.
///
/// Canonical thumbnail size for a cover-size preset. Neighbouring presets share
/// a bucket, so changing between them never re-decodes a cover; switching to a
/// different bucket reloads the visible tiles once.
pub(crate) fn cover_dims(size: CoverSize) -> (i32, i32) {
    let width = match size {
        CoverSize::Tiny | CoverSize::Small => 240,
        CoverSize::Medium | CoverSize::Large => 300,
        CoverSize::Huge => 360,
        CoverSize::Colossal => 440,
    };
    (width, width * 3 / 2)
}

/// Picks an icon name, falling back when it is missing from the icon theme.
pub(crate) fn icon_name(preferred: &str, fallback: &str) -> String {
    // Must be the same instance that register_icon_paths() configured.
    let found = gtk::gdk::Display::default()
        .map(|display| gtk::IconTheme::for_display(&display).has_icon(preferred))
        .unwrap_or(false);
    if found {
        preferred.to_string()
    } else {
        if preferred.ends_with("-symbolic") {
            if fallback == preferred {
                tracing::warn!("icon '{preferred}' not found in the icon theme");
            } else {
                tracing::warn!("icon '{preferred}' not found, using '{fallback}' instead");
            }
        }
        fallback.to_string()
    }
}
