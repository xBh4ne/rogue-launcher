// SPDX-License-Identifier: GPL-3.0-or-later

//! Crossfading artwork layers for Big Picture.
//!
//! Changing selection must never swap a full-screen artwork instantly, and it
//! must never reveal the previous game's texture while the next one is still
//! decoding: together those made the background look like an unrelated blend of
//! two covers. Each layer therefore keeps the current image on a back picture
//! and decodes the incoming one on a front picture. The dissolve starts only
//! once GTK owns the new texture, then the finished texture is moved to the back
//! layer (sharing it, no second decode) so the next change can dissolve again.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;

/// A pair of stacked pictures that dissolves between images.
pub(crate) struct Crossfade {
    pub(crate) area: gtk::Fixed,
    back: gtk::Picture,
    front: gtk::Picture,
    token: Cell<u64>,
    fade: RefCell<Option<adw::TimedAnimation>>,
    visibility: RefCell<Option<adw::TimedAnimation>>,
    handler: RefCell<Option<glib::SignalHandlerId>>,
    current: RefCell<Option<PathBuf>>,
    /// Fade the outgoing image out faster than the incoming one appears. Used
    /// for the sharp hero, whose artwork often has a readable title baked in:
    /// a symmetric crossfade would briefly show two titles at once.
    fast_out: bool,
}

impl Crossfade {
    pub(crate) fn new(css_class: &str) -> Rc<Self> {
        Self::with_mode(css_class, false)
    }

    pub(crate) fn new_fast_out(css_class: &str) -> Rc<Self> {
        Self::with_mode(css_class, true)
    }

    fn with_mode(css_class: &str, fast_out: bool) -> Rc<Self> {
        let back = picture(css_class);
        let front = picture(css_class);
        let area = gtk::Fixed::builder()
            .hexpand(true)
            .vexpand(true)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Fill)
            .build();
        area.put(&back, 0.0, 0.0);
        area.put(&front, 0.0, 0.0);
        Rc::new(Self {
            area,
            back,
            front,
            token: Cell::new(0),
            fade: RefCell::new(None),
            visibility: RefCell::new(None),
            handler: RefCell::new(None),
            current: RefCell::new(None),
            fast_out,
        })
    }

    pub(crate) fn set_size_request(&self, width: i32, height: i32) {
        let width = width.max(1);
        let height = height.max(1);
        self.area.set_size_request(width, height);
        self.back.set_size_request(width, height);
        self.front.set_size_request(width, height);
    }

    pub(crate) fn opacity(&self) -> f64 {
        self.area.opacity()
    }

    /// Dissolves to `path`. `duration_ms == 0` applies the image immediately
    /// (reduced motion). The fade never starts before the texture is decoded.
    pub(crate) fn show(self: &Rc<Self>, path: &Path, duration_ms: u32) {
        if self.current.borrow().as_deref() == Some(path) {
            self.cancel_visibility();
            if self.area.opacity() < 1.0 {
                self.area.set_opacity(1.0);
            }
            return;
        }
        *self.current.borrow_mut() = Some(path.to_path_buf());
        self.cancel_visibility();
        if self.area.opacity() < 1.0 {
            self.area.set_opacity(1.0);
        }
        self.disconnect_loader();
        stop_animation(&self.fade);
        let token = self.token.get().wrapping_add(1);
        self.token.set(token);

        self.front.set_opacity(0.0);
        self.front.set_file(None::<&gio::File>);
        self.front.set_paintable(None::<&gtk::gdk::Texture>);
        self.front.set_file(Some(&gio::File::for_path(path)));
        if self.front.paintable().is_some() {
            self.fade_in(token, duration_ms);
            return;
        }
        let weak = Rc::downgrade(self);
        let id = self.front.connect_paintable_notify(move |picture| {
            if picture.paintable().is_none() {
                return;
            }
            let Some(layer) = weak.upgrade() else {
                return;
            };
            layer.disconnect_loader();
            layer.fade_in(token, duration_ms);
        });
        *self.handler.borrow_mut() = Some(id);
    }

    /// Fades the whole layer out and drops its textures once it is invisible.
    pub(crate) fn hide(self: &Rc<Self>, duration_ms: u32) {
        *self.current.borrow_mut() = None;
        self.disconnect_loader();
        let token = self.token.get().wrapping_add(1);
        self.token.set(token);
        stop_animation(&self.fade);
        stop_animation(&self.visibility);

        if duration_ms == 0 || self.area.opacity() <= 0.0 {
            self.area.set_opacity(0.0);
            self.clear();
            return;
        }
        let area = self.area.clone();
        let from = area.opacity();
        let target = adw::CallbackAnimationTarget::new(move |value| area.set_opacity(value));
        let animation = adw::TimedAnimation::new(&self.area, from, 0.0, duration_ms, target);
        let weak = Rc::downgrade(self);
        animation.connect_done(move |_| {
            if let Some(layer) = weak.upgrade()
                && layer.token.get() == token
            {
                layer.clear();
            }
        });
        animation.play();
        *self.visibility.borrow_mut() = Some(animation);
    }

    /// Drops the current image immediately. Used when the game changes so the
    /// previous glass sheet can never overlap the next game's artwork.
    pub(crate) fn reset(&self) {
        *self.current.borrow_mut() = None;
        self.disconnect_loader();
        self.token.set(self.token.get().wrapping_add(1));
        stop_animation(&self.fade);
        stop_animation(&self.visibility);
        self.area.set_opacity(0.0);
        self.clear();
    }

    fn fade_in(self: &Rc<Self>, token: u64, duration_ms: u32) {
        if token != self.token.get() || self.front.paintable().is_none() {
            return;
        }
        stop_animation(&self.fade);
        if duration_ms == 0 {
            self.front.set_opacity(1.0);
            self.settle(token);
            return;
        }
        let front = self.front.clone();
        let target = if self.fast_out && self.back.paintable().is_some() {
            let back = self.back.clone();
            let back_from = self.back.opacity();
            adw::CallbackAnimationTarget::new(move |value| {
                front.set_opacity(value);
                // The outgoing artwork loses weight quickly, so a title baked
                // into it cannot sit under the new logo for long.
                back.set_opacity(back_from * (1.0 - value).powi(2));
            })
        } else {
            adw::CallbackAnimationTarget::new(move |value| front.set_opacity(value))
        };
        let animation = adw::TimedAnimation::new(&self.front, 0.0, 1.0, duration_ms, target);
        let weak = Rc::downgrade(self);
        animation.connect_done(move |_| {
            if let Some(layer) = weak.upgrade() {
                layer.settle(token);
            }
        });
        animation.play();
        *self.fade.borrow_mut() = Some(animation);
    }

    /// Promotes the finished texture to the back layer without decoding it
    /// again, then empties the front picture for the next change.
    fn settle(&self, token: u64) {
        if token != self.token.get() {
            return;
        }
        let Some(paintable) = self.front.paintable() else {
            return;
        };
        self.back.set_file(None::<&gio::File>);
        self.back.set_paintable(Some(&paintable));
        self.back.set_opacity(1.0);
        self.disconnect_loader();
        self.front.set_opacity(0.0);
        self.front.set_file(None::<&gio::File>);
        self.front.set_paintable(None::<&gtk::gdk::Texture>);
    }

    fn clear(&self) {
        self.disconnect_loader();
        self.back.set_opacity(0.0);
        self.back.set_file(None::<&gio::File>);
        self.back.set_paintable(None::<&gtk::gdk::Texture>);
        self.front.set_opacity(0.0);
        self.front.set_file(None::<&gio::File>);
        self.front.set_paintable(None::<&gtk::gdk::Texture>);
        *self.current.borrow_mut() = None;
    }

    fn disconnect_loader(&self) {
        if let Some(id) = self.handler.borrow_mut().take() {
            self.front.disconnect(id);
        }
    }

    fn cancel_visibility(&self) {
        stop_animation(&self.visibility);
    }
}

/// Small helper that animates a widget opacity while replacing any previous
/// animation on the same widget (scrims, glass panels).
pub(crate) struct OpacityFade {
    widget: gtk::Widget,
    animation: RefCell<Option<adw::TimedAnimation>>,
}

impl OpacityFade {
    pub(crate) fn new(widget: &impl IsA<gtk::Widget>) -> Self {
        Self {
            widget: widget.clone().upcast(),
            animation: RefCell::new(None),
        }
    }

    pub(crate) fn to(&self, target: f64, duration_ms: u32) {
        stop_animation(&self.animation);
        let target = target.clamp(0.0, 1.0);
        // Unmapped widgets do not receive frame ticks: apply the final value
        // now so a hidden page never keeps a half-faded overlay.
        if duration_ms == 0
            || !self.widget.is_mapped()
            || (self.widget.opacity() - target).abs() < 0.001
        {
            self.widget.set_opacity(target);
            return;
        }
        let widget = self.widget.clone();
        let from = widget.opacity();
        let callback = adw::CallbackAnimationTarget::new(move |value| widget.set_opacity(value));
        let animation = adw::TimedAnimation::new(&self.widget, from, target, duration_ms, callback);
        animation.play();
        *self.animation.borrow_mut() = Some(animation);
    }
}

/// Stops an animation before dropping it. Dropping an `AdwTimedAnimation` does
/// not stop it (the frame clock keeps it alive until completion), so a replaced
/// tween would keep writing its old target and fight the new one.
pub(crate) fn stop_animation(slot: &RefCell<Option<adw::TimedAnimation>>) {
    if let Some(animation) = slot.borrow_mut().take() {
        animation.pause();
    }
}

fn picture(css_class: &str) -> gtk::Picture {
    gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Cover)
        .can_shrink(true)
        .halign(gtk::Align::Fill)
        .valign(gtk::Align::Fill)
        .opacity(0.0)
        .css_classes([css_class])
        .build()
}
