// SPDX-License-Identifier: GPL-3.0-or-later

//! Cover cards shared by the Big Picture home carousels and grid.
//!
//! Geometry and timings come from the vendored PS5ish theme:
//! `third_party/ps5ish/source/DerivedStyles/ListGameItemStyle.xaml`
//! (focus 1 -> 1.06 in 100 ms, out in 200 ms, press pulse 1 -> 1.5 -> 1 in
//! 75 ms per leg, title reveal 0 -> 120 px in 200 ms, origin 0.5 / 0.1) and
//! `third_party/ps5ish/ps5ish.css` (token names and curves).
//!
//! GTK has no CSS `transform`, so the scale is applied by resizing and moving
//! the artwork inside a fixed slot. The focus outline lives in `ring.rs` and
//! is painted by CSS on the artwork itself.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;

use rogue_launcher_core::i18n::Lang;
use rogue_launcher_core::model::Game;

use crate::app::GameStatus;
use crate::jobs::CoverTarget;

use super::BigPicture;
use super::layers::stop_animation;
use super::ring::RingStyle;

/// `--ps-dur-in` / `--ps-dur-out`.
const FOCUS_IN_MS: u64 = 180;
const FOCUS_OUT_MS: u64 = 320;
/// `ps5-press`: 1 -> 1.5 -> 1, 75 ms per leg.
const PRESS_MS: u64 = 75;
const PRESS_SCALE: f64 = 1.5;

/// Wraps a cover picture so its texture can never affect the card measure.
///
/// `GtkPicture` reports the paintable's natural size and the cards live in a
/// `GtkFixed`, which measures its children. The Detail asks for a larger
/// thumbnail of the same game and the shared worker hands that file to every
/// Big Picture card, so an unguarded picture grew the tile and reflowed the
/// whole grid. Overlay children can be excluded from the measure.
pub(crate) fn cover_frame(picture: &gtk::Picture) -> gtk::Overlay {
    let frame = gtk::Overlay::builder()
        .halign(gtk::Align::Fill)
        .valign(gtk::Align::Fill)
        .build();
    frame.set_child(Some(&gtk::Box::new(gtk::Orientation::Vertical, 0)));
    frame.add_overlay(picture);
    frame.set_measure_overlay(picture, false);
    frame
}
/// Focus scale from `FocusedOn` / `FocusedOff`.
/// The Home rail is modular: an unselected card takes exactly 1x, the selected
/// one grows to 2x and the row reflows around it. Vertical room is still
/// reserved for the focused height by the rail itself.
pub(crate) const ICON_FOCUS_SCALE: f64 = 2.0;
/// Headroom for the click pulse above the focused size.
const ICON_MAX_SCALE: f64 = 2.2;
/// Title reveal: height 0 -> 120 px in 200 ms on a 1920x1080 design.
const TITLE_HEIGHT: f64 = 120.0;
const TITLE_REFERENCE_WIDTH: f64 = 198.0;
/// `RenderTransformOrigin="0.5,0.1"`.
const SCALE_ORIGIN_Y: f64 = 0.1;
const FRAME: Duration = Duration::from_millis(16);

pub(crate) struct Card {
    pub(crate) button: gtk::Button,
    slot: gtk::Fixed,
    /// `GtkPicture` reports the paintable's natural size. The Detail requests a
    /// larger thumbnail for the same game, and the worker hands that file to
    /// every Big Picture card, so an unguarded picture widened the tile and
    /// reflowed the whole grid. The picture lives in a non-measured overlay
    /// child instead.
    picture_frame: gtk::Overlay,
    picture: gtk::Picture,
    placeholder: gtk::Box,
    status: gtk::Box,
    status_label: gtk::Label,
    title: gtk::Box,
    title_view: gtk::ScrolledWindow,
    title_label: gtk::Label,
    game_id: RefCell<Option<String>>,
    generation: Cell<u64>,
    base_w: Cell<i32>,
    base_h: Cell<i32>,
    slot_w: Cell<i32>,
    slot_h: Cell<i32>,
    scale: Cell<f64>,
    title_height: Cell<f64>,
    title_fade: RefCell<Option<adw::TimedAnimation>>,
    selected: Cell<bool>,
    hovered: Cell<bool>,
    motion_token: Cell<u64>,
    last_pulse: Cell<Option<Instant>>,
    last_status: Cell<GameStatus>,
    status_fade: RefCell<Option<adw::TimedAnimation>>,
    bound_key: RefCell<Option<(String, i32, i32)>>,
    placeholder_icon: gtk::Image,
}

impl Card {
    pub(crate) fn new(bp: &Rc<BigPicture>) -> Rc<Self> {
        let button = gtk::Button::builder()
            .css_classes(["bp-card"])
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .build();
        // The focus ring is painted 6 px outside the cover; let it spill into
        // the grid gap instead of padding every card and breaking the alignment.
        button.set_overflow(gtk::Overflow::Visible);
        let slot = gtk::Fixed::builder()
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .overflow(gtk::Overflow::Visible)
            .css_classes(["bp-cover-slot"])
            .build();

        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .can_shrink(true)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Fill)
            .css_classes(["bp-cover"])
            .build();
        let placeholder = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Fill)
            .css_classes(["bp-cover-placeholder"])
            .build();
        let placeholder_icon = gtk::Image::builder()
            .icon_name("game-controller-symbolic")
            .pixel_size(42)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .vexpand(true)
            .build();
        placeholder.append(&placeholder_icon);
        let placeholder_icon = placeholder_icon.clone();

        let status = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Fill)
            .visible(false)
            .css_classes(["bp-status", "bp-status-idle"])
            .build();
        let status_label = gtk::Label::builder()
            .label("")
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .vexpand(true)
            .css_classes(["bp-status-label"])
            .build();
        status.append(&status_label);

        // Title panel from the theme: a bottom gradient that grows from zero
        // height to 120 px while the tile is focused/hovered.
        let title_label = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::End)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .lines(1)
            .margin_start(20)
            .margin_end(10)
            .margin_bottom(20)
            .css_classes(["bp-card-title-label"])
            .build();
        let title = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Fill)
            .overflow(gtk::Overflow::Hidden)
            .opacity(0.0)
            .css_classes(["bp-card-title"])
            .build();
        let title_spacer = gtk::Box::builder().vexpand(true).build();
        title.append(&title_spacer);
        title.append(&title_label);
        // A scroller caps the title's natural width: a long game name must not
        // widen the card and reflow the whole grid. The label still ellipsizes
        // inside the card footprint.
        let title_view = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(false)
            .propagate_natural_height(false)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .overflow(gtk::Overflow::Hidden)
            .child(&title)
            .build();

        RingStyle::new(&slot);

        let picture_frame = cover_frame(&picture);
        slot.put(&picture_frame, 0.0, 0.0);
        slot.put(&placeholder, 0.0, 0.0);
        slot.put(&title_view, 0.0, 0.0);
        slot.put(&status, 0.0, 0.0);
        button.set_child(Some(&slot));
        button.set_focus_on_click(true);

        let card = Rc::new(Self {
            button,
            slot,
            picture_frame,
            picture,
            placeholder,
            status,
            status_label,
            title,
            title_view,
            title_label,
            game_id: RefCell::new(None),
            generation: Cell::new(0),
            base_w: Cell::new(180),
            base_h: Cell::new(270),
            slot_w: Cell::new(191),
            slot_h: Cell::new(286),
            scale: Cell::new(1.0),
            title_height: Cell::new(0.0),
            title_fade: RefCell::new(None),
            selected: Cell::new(false),
            hovered: Cell::new(false),
            motion_token: Cell::new(0),
            last_pulse: Cell::new(None),
            last_status: Cell::new(GameStatus::Idle),
            status_fade: RefCell::new(None),
            bound_key: RefCell::new(None),
            placeholder_icon,
        });
        card.button.add_css_class("bp-grid-card");
        card.connect(bp);
        card
    }

    fn connect(self: &Rc<Self>, bp: &Rc<BigPicture>) {
        let weak = Rc::downgrade(bp);
        let card = self.clone();
        self.button.connect_clicked(move |_| {
            let Some(bp) = weak.upgrade() else {
                return;
            };
            card.pulse_if_idle();
            if let Some(id) = card.game_id.borrow().clone() {
                bp.card_activated(&id);
            }
        });

        let weak = Rc::downgrade(bp);
        let card_for_focus = self.clone();
        self.button
            .connect_notify_local(Some("has-focus"), move |button, _| {
                if !button.has_focus() {
                    return;
                }
                let Some(bp) = weak.upgrade() else {
                    return;
                };
                if let Some(id) = card_for_focus.game_id.borrow().clone() {
                    bp.card_focused(&id);
                }
            });

        let weak = Rc::downgrade(bp);
        let card_for_hover = self.clone();
        let motion = gtk::EventControllerMotion::new();
        motion.connect_enter(move |_, _, _| {
            let Some(bp) = weak.upgrade() else {
                return;
            };
            card_for_hover.hovered.set(true);
            card_for_hover.refresh_visuals();
            if let Some(id) = card_for_hover.game_id.borrow().clone() {
                bp.card_hover(&id);
            }
        });
        let weak = Rc::downgrade(bp);
        let card_for_leave = self.clone();
        motion.connect_leave(move |_| {
            card_for_leave.hovered.set(false);
            card_for_leave.refresh_visuals();
            if let Some(bp) = weak.upgrade() {
                bp.card_hover_end();
            }
        });
        self.button.add_controller(motion);

        // `ps5-press`: click pulse 1 -> 1.5 -> 1 in 75 ms per leg.
        let card = self.clone();
        let press = gtk::GestureClick::new();
        press.connect_pressed(move |_, _, _, _| card.pulse());
        self.button.add_controller(press);

        let placeholder = self.placeholder.clone();
        self.picture.connect_paintable_notify(move |picture| {
            placeholder.set_visible(picture.paintable().is_none());
        });
    }

    pub(crate) fn game_id(&self) -> Option<String> {
        self.game_id.borrow().clone()
    }

    pub(crate) fn is_game(&self, game_id: &str) -> bool {
        self.game_id.borrow().as_deref() == Some(game_id)
    }

    pub(crate) fn bind(self: &Rc<Self>, bp: &Rc<BigPicture>, game: &Game, width: i32, height: i32) {
        self.set_geometry(width, height);
        let key = (game.id.clone(), width, height);
        let same = self
            .bound_key
            .borrow()
            .as_ref()
            .is_some_and(|current| current == &key)
            && self.picture.paintable().is_some();
        *self.game_id.borrow_mut() = Some(game.id.clone());
        self.title_label.set_label(&game.name);
        self.button.set_tooltip_text(Some(&game.name));
        self.set_status(bp.lang(), bp.ui.game_status(&game.id), bp.reduce_motion());
        if same {
            return;
        }
        *self.bound_key.borrow_mut() = Some(key);

        // A rebind must never show the previous game's cover while the new
        // thumbnail is being decoded.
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
            (self.slot_w.get() * scale).max(1) as u32,
            (self.slot_h.get() * scale).max(1) as u32,
        );
    }

    pub(crate) fn apply_thumbnail(&self, path: &Path) {
        self.picture.set_file(Some(&gio::File::for_path(path)));
    }

    /// Rebinds after the stored cover changed. A plain `bind` intentionally
    /// skips equal keys, which would keep the previous image on screen.
    pub(crate) fn reload(
        self: &Rc<Self>,
        bp: &Rc<BigPicture>,
        game: &Game,
        width: i32,
        height: i32,
    ) {
        self.bound_key.borrow_mut().take();
        self.picture.set_paintable(None::<&gtk::gdk::Texture>);
        self.picture.set_file(None::<&gio::File>);
        self.placeholder.set_visible(true);
        self.bind(bp, game, width, height);
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation.get()
    }

    pub(crate) fn unbind(&self) {
        self.generation.set(self.generation.get() + 1);
        self.game_id.borrow_mut().take();
        self.bound_key.borrow_mut().take();
        self.title_label.set_label("");
        self.picture.set_paintable(None::<&gtk::gdk::Texture>);
        self.picture.set_file(None::<&gio::File>);
        self.placeholder.set_visible(true);
        self.status.set_visible(false);
        self.status.set_opacity(1.0);
        stop_animation(&self.status_fade);
        self.status_label.set_label("");
        self.status.remove_css_class("bp-status-launching");
        self.status.remove_css_class("bp-status-running");
        self.status.remove_css_class("bp-status-stopping");
        self.status.remove_css_class("bp-status-error");
        self.status.add_css_class("bp-status-idle");
        self.last_status.set(GameStatus::Idle);
        self.button.remove_css_class("bp-card-selected");
        self.selected.set(false);
        self.hovered.set(false);
        self.motion_token.set(self.motion_token.get() + 1);
        stop_animation(&self.title_fade);
        self.title.set_opacity(0.0);
        self.set_scale(1.0);
    }

    pub(crate) fn set_selected(self: &Rc<Self>, selected: bool, _animate: bool) {
        let changed = self.selected.get() != selected;
        self.selected.set(selected);
        if changed {
            if selected {
                self.button.add_css_class("bp-card-selected");
            } else {
                self.button.remove_css_class("bp-card-selected");
            }
            // Hover changes call refresh_visuals themselves; re-running it
            // for an unchanged selection (per-card loops on every step)
            // only re-applied the same scale/title state.
            self.refresh_visuals();
        }
    }

    fn active(&self) -> bool {
        self.selected.get() || self.hovered.get()
    }

    fn refresh_visuals(self: &Rc<Self>) {
        // The library grid is a list: selecting a card must not resize it and
        // move the surrounding covers. The title panel previews selection and
        // hover; the focus ring is CSS-only and follows real GTK focus.
        let target = 1.0;
        let duration = if self.active() {
            FOCUS_IN_MS
        } else {
            FOCUS_OUT_MS
        };
        self.animate_scale(target, duration);
        self.reveal_title(self.active());
    }

    fn animate_scale(self: &Rc<Self>, target: f64, duration_ms: u64) {
        let token = self.motion_token.get() + 1;
        self.motion_token.set(token);
        let from = self.scale.get();
        if (from - target).abs() < 0.0005 {
            // Already at the target geometry (set_geometry re-applies the
            // scale itself when the size changes).
            return;
        }
        let card = self.clone();
        let start = Instant::now();
        glib::timeout_add_local(FRAME, move || {
            if card.motion_token.get() != token {
                return glib::ControlFlow::Break;
            }
            let progress = (start.elapsed().as_secs_f64() * 1000.0 / duration_ms as f64).min(1.0);
            card.set_scale(from + (target - from) * ease_ps(progress));
            if progress >= 1.0 {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    fn pulse_if_idle(self: &Rc<Self>) {
        if self
            .last_pulse
            .get()
            .is_some_and(|at| at.elapsed() < Duration::from_millis(300))
        {
            return;
        }
        self.pulse();
    }

    /// `ps5-press`: 1 -> 1.5 -> base in 75 ms per leg (linear, like the theme).
    fn pulse(self: &Rc<Self>) {
        self.last_pulse.set(Some(Instant::now()));
        let token = self.motion_token.get() + 1;
        self.motion_token.set(token);
        let from = self.scale.get();
        let base = 1.0;
        let card = self.clone();
        let start = Instant::now();
        glib::timeout_add_local(FRAME, move || {
            if card.motion_token.get() != token {
                return glib::ControlFlow::Break;
            }
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            if elapsed >= (PRESS_MS * 2) as f64 {
                card.set_scale(base);
                return glib::ControlFlow::Break;
            }
            let progress = (elapsed / PRESS_MS as f64).min(2.0);
            let scale = if progress <= 1.0 {
                from + (PRESS_SCALE - from) * progress
            } else {
                PRESS_SCALE + (base - PRESS_SCALE) * (progress - 1.0)
            };
            card.set_scale(scale);
            glib::ControlFlow::Continue
        });
    }

    fn reveal_title(self: &Rc<Self>, show: bool) {
        let target = if show { 1.0 } else { 0.0 };
        if (self.title.opacity() - target).abs() < 0.01 {
            return;
        }
        stop_animation(&self.title_fade);
        let title = self.title.clone();
        let target = adw::CallbackAnimationTarget::new(move |value| title.set_opacity(value));
        let duration = if show { 260 } else { 180 };
        let animation = adw::TimedAnimation::new(
            &self.title,
            self.title.opacity(),
            if show { 1.0 } else { 0.0 },
            duration,
            target,
        );
        animation.play();
        *self.title_fade.borrow_mut() = Some(animation);
    }

    pub(crate) fn set_status(&self, lang: Lang, status: GameStatus, reduce_motion: bool) {
        if self.last_status.get() == status {
            return;
        }
        self.last_status.set(status);
        self.set_status_visual(status, lang, reduce_motion);
    }

    fn set_status_visual(&self, status: GameStatus, lang: Lang, reduce_motion: bool) {
        stop_animation(&self.status_fade);
        for class in super::status::CLASSES {
            self.status.remove_css_class(class);
        }
        let visual = super::status::visual(lang, status);
        if visual.idle {
            self.status.set_visible(false);
            self.status.set_opacity(1.0);
            self.status.add_css_class(visual.class);
            return;
        }
        let was_visible = self.status.is_visible();
        self.status.add_css_class(visual.class);
        self.status_label.set_label(visual.text);
        self.status.set_visible(true);
        if was_visible || reduce_motion {
            self.status.set_opacity(1.0);
            return;
        }
        // A launch or an error appears softly instead of popping over the art.
        self.status.set_opacity(0.0);
        let status = self.status.clone();
        let target = adw::CallbackAnimationTarget::new(move |value| status.set_opacity(value));
        let animation = adw::TimedAnimation::new(&self.status, 0.0, 1.0, 180, target);
        animation.play();
        *self.status_fade.borrow_mut() = Some(animation);
    }

    fn set_geometry(&self, width: i32, height: i32) {
        let width = width.max(80);
        let height = height.max(120);
        if self.base_w.get() == width && self.base_h.get() == height {
            return;
        }
        self.base_w.set(width);
        self.base_h.set(height);
        // The slot is the scale-1.06 footprint: the largest a focused cover
        // occupies. Unfocused covers are inset inside it.
        let slot_w = width;
        let slot_h = height;
        self.slot_w.set(slot_w);
        self.slot_h.set(slot_h);
        self.slot.set_size_request(slot_w, slot_h);
        let full = (TITLE_HEIGHT * width as f64 / TITLE_REFERENCE_WIDTH)
            .round()
            .clamp(64.0, 320.0);
        self.placeholder_icon
            .set_pixel_size((width.min(height) / 4).clamp(24, 96));
        self.title_height.set(full);
        self.title_view.set_size_request(slot_w, full as i32);
        self.slot
            .move_(&self.title_view, 0.0, (slot_h as f64 - full).max(0.0));
        self.title
            .set_opacity(if self.active() { 1.0 } else { 0.0 });
        self.set_scale(self.scale.get());
    }

    fn set_scale(&self, scale: f64) {
        let scale = scale.clamp(1.0, PRESS_SCALE);
        self.scale.set(scale);
        let slot_w = self.slot_w.get() as f64;
        let slot_h = self.slot_h.get() as f64;
        let width = (self.base_w.get() as f64 * scale).max(1.0);
        let height = (self.base_h.get() as f64 * scale).max(1.0);
        let x = (slot_w - width) / 2.0;
        // RenderTransformOrigin 0.5,0.1: growth happens mostly downwards.
        let y = SCALE_ORIGIN_Y * (slot_h - height);
        for widget in [
            self.picture_frame.clone().upcast::<gtk::Widget>(),
            self.placeholder.clone().upcast::<gtk::Widget>(),
            self.status.clone().upcast::<gtk::Widget>(),
        ] {
            widget.set_size_request(width.round() as i32, height.round() as i32);
            self.slot.move_(&widget, x, y);
        }
        // The theme draws the border 6 px outside the artwork
        // (`Margin="-6"`); the stroke itself is thinner than the reference so
        // the selected card does not look heavy. The outline is inside the
        // artwork so it never contributes to the card's measure.
    }
}

/// Square icon shown in the PS5-style home strip.
///
/// A real SteamGridDB icon can replace the cover thumbnail without changing the
/// card geometry.
pub(crate) struct IconCard {
    pub(crate) button: gtk::Button,
    slot: gtk::Fixed,
    picture_frame: gtk::Overlay,
    picture: gtk::Picture,
    placeholder: gtk::Box,
    game_id: RefCell<Option<String>>,
    generation: Cell<u64>,
    slot_size: Cell<i32>,
    base_size: Cell<i32>,
    scale: Cell<f64>,
    selected: Cell<bool>,
    motion_token: Cell<u64>,
    last_pulse: Cell<Option<Instant>>,
    using_asset_icon: Cell<bool>,
    asset_icon: RefCell<Option<std::path::PathBuf>>,
    loaded: Cell<bool>,
    bound_key: RefCell<Option<(String, i32)>>,
    placeholder_icon: gtk::Image,
}

impl IconCard {
    pub(crate) fn new(bp: &Rc<BigPicture>) -> Rc<Self> {
        let button = gtk::Button::builder()
            .css_classes(["bp-icon-card"])
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .hexpand(false)
            .vexpand(false)
            .build();
        button.set_overflow(gtk::Overflow::Visible);
        let slot = gtk::Fixed::builder()
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Start)
            .overflow(gtk::Overflow::Visible)
            .css_classes(["bp-icon-slot"])
            .build();
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .can_shrink(true)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Fill)
            .css_classes(["bp-icon"])
            .build();
        let placeholder = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Fill)
            .css_classes(["bp-cover-placeholder"])
            .build();
        let placeholder_icon = gtk::Image::builder()
            .icon_name("game-controller-symbolic")
            .pixel_size(28)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .vexpand(true)
            .build();
        placeholder.append(&placeholder_icon);
        let placeholder_icon = placeholder_icon.clone();
        // The outline belongs to the cover itself, never to the slot/container:
        // any reserved title height or extra allocation must stay outside it.
        RingStyle::new(&picture);
        let picture_frame = cover_frame(&picture);
        slot.put(&picture_frame, 0.0, 0.0);
        slot.put(&placeholder, 0.0, 0.0);
        button.set_child(Some(&slot));

        let card = Rc::new(Self {
            button,
            slot,
            picture_frame,
            picture,
            placeholder,
            game_id: RefCell::new(None),
            generation: Cell::new(0),
            slot_size: Cell::new(0),
            base_size: Cell::new(0),
            scale: Cell::new(1.0),
            selected: Cell::new(false),
            motion_token: Cell::new(0),
            last_pulse: Cell::new(None),
            using_asset_icon: Cell::new(false),
            asset_icon: RefCell::new(None),
            loaded: Cell::new(false),
            bound_key: RefCell::new(None),
            placeholder_icon,
        });
        card.connect(bp);
        card
    }

    fn connect(self: &Rc<Self>, bp: &Rc<BigPicture>) {
        let weak = Rc::downgrade(bp);
        let card = Rc::downgrade(self);
        self.button.connect_clicked(move |_| {
            let (Some(bp), Some(card)) = (weak.upgrade(), card.upgrade()) else {
                return;
            };
            card.pulse_if_idle();
            if let Some(id) = card.game_id.borrow().clone() {
                bp.card_activated(&id);
            }
        });

        let weak = Rc::downgrade(bp);
        let card_for_focus = Rc::downgrade(self);
        self.button
            .connect_notify_local(Some("has-focus"), move |button, _| {
                if !button.has_focus() {
                    return;
                }
                let (Some(bp), Some(card)) = (weak.upgrade(), card_for_focus.upgrade()) else {
                    return;
                };
                if let Some(id) = card.game_id.borrow().clone() {
                    bp.card_focused(&id);
                }
            });

        let weak = Rc::downgrade(bp);
        let card_for_hover = Rc::downgrade(self);
        let motion = gtk::EventControllerMotion::new();
        motion.connect_enter(move |_, _, _| {
            let (Some(bp), Some(card)) = (weak.upgrade(), card_for_hover.upgrade()) else {
                return;
            };
            if let Some(id) = card.game_id.borrow().clone() {
                bp.card_hover(&id);
            }
        });
        let weak = Rc::downgrade(bp);
        motion.connect_leave(move |_| {
            if let Some(bp) = weak.upgrade() {
                bp.card_hover_end();
            }
        });
        self.button.add_controller(motion);

        let card = self.clone();
        let press = gtk::GestureClick::new();
        press.connect_pressed(move |_, _, _, _| card.pulse());
        self.button.add_controller(press);

        let placeholder = self.placeholder.clone();
        self.picture.connect_paintable_notify(move |picture| {
            placeholder.set_visible(picture.paintable().is_none());
        });
    }

    pub(crate) fn game_id(&self) -> Option<String> {
        self.game_id.borrow().clone()
    }

    pub(crate) fn needs_reset(&self) -> bool {
        self.selected.get() || self.scale.get() > 1.001
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation.get()
    }

    /// Sets geometry and labels without touching the thumbnail pool. The Home
    /// rail uses this for every game and only loads covers near the viewport.
    pub(crate) fn prepare(self: &Rc<Self>, _bp: &Rc<BigPicture>, id: &str, name: &str, size: i32) {
        self.set_geometry(size);
        let key = (id.to_string(), size);
        let same = self
            .bound_key
            .borrow()
            .as_ref()
            .is_some_and(|current| current == &key);
        *self.game_id.borrow_mut() = Some(id.to_string());
        self.button.set_tooltip_text(Some(name));
        if same {
            return;
        }
        *self.bound_key.borrow_mut() = Some(key);
        self.using_asset_icon.set(false);
        self.asset_icon.borrow_mut().take();
        self.loaded.set(false);
        self.picture.set_paintable(None::<&gtk::gdk::Texture>);
        self.picture.set_file(None::<&gio::File>);
        self.placeholder.set_visible(true);
        self.generation.set(self.generation.get() + 1);
    }

    /// Remembers a cached SteamGridDB icon without decoding it yet.
    pub(crate) fn set_asset_icon(&self, path: &Path) {
        *self.asset_icon.borrow_mut() = Some(path.to_path_buf());
        if self.loaded.get() {
            self.apply_icon(path);
        }
    }

    /// Requests the cropped cover only once the card is close to the viewport.
    pub(crate) fn load_cover(self: &Rc<Self>, bp: &Rc<BigPicture>) {
        if self.loaded.get() {
            return;
        }
        self.loaded.set(true);
        let Some(id) = self.game_id.borrow().clone() else {
            return;
        };
        let scale = bp.ui.thumb_scale();
        let size = (self.slot_size.get() * scale).max(1) as u32;
        if let Some(icon) = self.asset_icon.borrow().clone() {
            self.apply_icon(&icon);
            return;
        }
        let Some(game) = bp.ui.state.borrow().library.game(&id).cloned() else {
            return;
        };
        let Some(path) = bp.ui.cover_path_for_game(&game, false) else {
            return;
        };
        bp.ui.request_cover_thumb(
            CoverTarget::BigPicture(id),
            self.generation.get(),
            &path,
            size,
            size,
        );
    }

    pub(crate) fn bind(self: &Rc<Self>, bp: &Rc<BigPicture>, game: &Game, size: i32) {
        self.prepare(bp, &game.id, &game.name, size);
        self.load_cover(bp);
    }

    pub(crate) fn apply_thumbnail(&self, path: &Path) {
        if self.using_asset_icon.get() {
            return;
        }
        self.picture.set_file(Some(&gio::File::for_path(path)));
    }

    /// Releases the decoded texture while keeping the binding (game id,
    /// size key and asset-icon path), so scrolling back reloads from the
    /// thumbnail cache instead of accumulating one texture per visited card.
    pub(crate) fn unload(&self) {
        if !self.loaded.replace(false) {
            return;
        }
        self.using_asset_icon.set(false);
        self.generation.set(self.generation.get() + 1);
        self.picture.set_paintable(None::<&gtk::gdk::Texture>);
        self.picture.set_file(None::<&gio::File>);
        self.placeholder.set_visible(true);
    }

    /// Uses the real square SteamGridDB icon instead of the cropped cover.
    pub(crate) fn apply_icon(&self, path: &Path) {
        if !path.is_file() {
            return;
        }
        self.using_asset_icon.set(true);
        self.picture.set_paintable(None::<&gtk::gdk::Texture>);
        self.picture.set_file(Some(&gio::File::for_path(path)));
    }

    pub(crate) fn reload(self: &Rc<Self>, bp: &Rc<BigPicture>, game: &Game, size: i32) {
        self.bound_key.borrow_mut().take();
        self.using_asset_icon.set(false);
        self.picture.set_paintable(None::<&gtk::gdk::Texture>);
        self.picture.set_file(None::<&gio::File>);
        self.placeholder.set_visible(true);
        self.bind(bp, game, size);
    }

    /// Marks the selection while the rail is scrolling without growing the
    /// card. Reflowing a 2x icon on every key repeat was the main source of
    /// scroll jank; the selected card grows once the rail settles.
    pub(crate) fn set_selected_scrolling(self: &Rc<Self>, selected: bool) {
        let was = self.selected.replace(selected);
        if !selected {
            // Collapse the old 2x card before the tween starts: animating it
            // during the scroll reflowed every card after it and made the
            // fixed anchor drift under the adjustment. Cancel any in-flight
            // grow first, or its next frame would zoom the deselected card
            // again after this reset.
            self.settle_scale(1.0);
        } else if !was {
            self.settle_scale(1.0);
        }
    }

    pub(crate) fn grow_selected(self: &Rc<Self>) {
        if self.selected.get() {
            self.animate_scale(ICON_FOCUS_SCALE, FOCUS_IN_MS);
        }
    }

    /// Stops any scale animation and applies a fixed scale immediately.
    fn settle_scale(&self, scale: f64) {
        self.motion_token.set(self.motion_token.get() + 1);
        self.set_scale(scale);
    }

    fn animate_scale(self: &Rc<Self>, target: f64, duration_ms: u64) {
        let token = self.motion_token.get() + 1;
        self.motion_token.set(token);
        let from = self.scale.get();
        if (from - target).abs() < 0.0005 {
            self.set_scale(target);
            return;
        }
        let card = self.clone();
        let start = Instant::now();
        glib::timeout_add_local(FRAME, move || {
            if card.motion_token.get() != token {
                return glib::ControlFlow::Break;
            }
            let progress = (start.elapsed().as_secs_f64() * 1000.0 / duration_ms as f64).min(1.0);
            card.set_scale(from + (target - from) * ease_ps(progress));
            if progress >= 1.0 {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    fn pulse_if_idle(self: &Rc<Self>) {
        if self
            .last_pulse
            .get()
            .is_some_and(|at| at.elapsed() < Duration::from_millis(300))
        {
            return;
        }
        self.pulse();
    }

    fn pulse(self: &Rc<Self>) {
        self.last_pulse.set(Some(Instant::now()));
        let token = self.motion_token.get() + 1;
        self.motion_token.set(token);
        let from = self.scale.get();
        let base = if self.selected.get() {
            ICON_FOCUS_SCALE
        } else {
            1.0
        };
        let peak = (base + 0.12).clamp(PRESS_SCALE, ICON_MAX_SCALE);
        let card = self.clone();
        let start = Instant::now();
        glib::timeout_add_local(FRAME, move || {
            if card.motion_token.get() != token {
                return glib::ControlFlow::Break;
            }
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            if elapsed >= (PRESS_MS * 2) as f64 {
                card.set_scale(base);
                return glib::ControlFlow::Break;
            }
            let progress = (elapsed / PRESS_MS as f64).min(2.0);
            let scale = if progress <= 1.0 {
                from + (peak - from) * progress
            } else {
                peak + (base - peak) * (progress - 1.0)
            };
            card.set_scale(scale);
            glib::ControlFlow::Continue
        });
    }

    fn set_geometry(&self, size: i32) {
        let size = size.max(48);
        if self.base_size.get() == size {
            return;
        }
        self.base_size.set(size);
        self.set_scale(self.scale.get());
    }

    fn set_scale(&self, scale: f64) {
        let scale = scale.clamp(1.0, ICON_MAX_SCALE);
        self.scale.set(scale);
        let size = (self.base_size.get() as f64 * scale).round().max(1.0) as i32;
        self.slot_size.set(size);
        self.placeholder_icon
            .set_pixel_size((size / 4).clamp(24, 96));
        // The card footprint follows the artwork exactly: unselected cards are
        // 1x, the selected one is 2x, and the Box reflows the row on every
        // animation frame instead of reserving 2x gaps for everyone.
        self.slot.set_size_request(size, size);
        for widget in [
            self.picture_frame.clone().upcast::<gtk::Widget>(),
            self.placeholder.clone().upcast::<gtk::Widget>(),
        ] {
            widget.set_size_request(size, size);
            self.slot.move_(&widget, 0.0, 0.0);
        }
    }
}

/// `--ps-ease`: cubic-bezier(.22, .61, .36, 1).
fn ease_ps(t: f64) -> f64 {
    cubic_bezier(0.22, 0.61, 0.36, 1.0, t)
}

/// `--ps-ease-out`: cubic-bezier(.16, 1, .3, 1).
fn cubic_bezier(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    let mut low = 0.0;
    let mut high = 1.0;
    let mut u = x;
    for _ in 0..20 {
        let sample = bezier(x1, x2, u);
        if (sample - x).abs() < 1e-4 {
            break;
        }
        if sample < x {
            low = u;
        } else {
            high = u;
        }
        u = (low + high) / 2.0;
    }
    bezier(y1, y2, u)
}

fn bezier(p1: f64, p2: f64, t: f64) -> f64 {
    let one = 1.0 - t;
    3.0 * one * one * t * p1 + 3.0 * one * t * t * p2 + t * t * t
}
