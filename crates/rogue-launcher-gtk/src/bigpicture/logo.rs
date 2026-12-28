// SPDX-License-Identifier: GPL-3.0-or-later

//! Transparent title logo shared by Home and Detail.
//!
//! SteamGridDB logos arrive asynchronously, and navigating quickly replaces
//! them continuously. A plain `set_file` swap makes the title jump between two
//! unrelated shapes, so the incoming logo is dissolved over the current one and
//! only becomes the visible layer once its texture is decoded. A text label is
//! shown whenever the game has no logo.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;

use super::layers::stop_animation;

const LOGO_FADE_MS: u32 = 360;

pub(crate) struct LogoView {
    /// Laid out by the parent screen next to its own margins.
    pub(crate) clamp: adw::Clamp,
    back: gtk::Picture,
    front: gtk::Picture,
    fallback: gtk::Label,
    path: RefCell<Option<PathBuf>>,
    token: Cell<u64>,
    fade: RefCell<Option<adw::TimedAnimation>>,
    handler: RefCell<Option<glib::SignalHandlerId>>,
    max_w: Cell<i32>,
    max_h: Cell<i32>,
}

impl LogoView {
    pub(crate) fn new(fallback: &gtk::Label, css_class: &str) -> Rc<Self> {
        let back = logo_picture(css_class);
        let front = logo_picture(css_class);
        let lane = gtk::Overlay::builder()
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Center)
            .child(&back)
            .build();
        lane.add_overlay(&front);
        let clamp = adw::Clamp::builder()
            .child(&lane)
            .maximum_size(520)
            .halign(gtk::Align::Start)
            .visible(false)
            .build();
        clamp.set_unit(adw::LengthUnit::Px);
        Rc::new(Self {
            clamp,
            back,
            front,
            fallback: fallback.clone(),
            path: RefCell::new(None),
            token: Cell::new(0),
            fade: RefCell::new(None),
            handler: RefCell::new(None),
            max_w: Cell::new(520),
            max_h: Cell::new(168),
        })
    }

    /// Updates the fitting budget after a window resize. The currently shown
    /// logo is rescaled in place without reloading it.
    pub(crate) fn set_bounds(&self, max_w: i32, max_h: i32) {
        self.max_w.set(max_w.max(80));
        self.max_h.set(max_h.max(48));
        if let Some(paintable) = self.back.paintable().or_else(|| self.front.paintable()) {
            self.fit(&paintable);
        }
    }

    pub(crate) fn set_logo(self: &Rc<Self>, path: Option<&Path>, reduce_motion: bool) {
        match path {
            Some(path) if path.is_file() => self.show(path, reduce_motion),
            _ => self.clear(),
        }
    }

    fn show(self: &Rc<Self>, path: &Path, reduce_motion: bool) {
        if self.path.borrow().as_deref() == Some(path)
            && (self.back.paintable().is_some() || self.handler.borrow().is_some())
        {
            return;
        }
        *self.path.borrow_mut() = Some(path.to_path_buf());
        self.disconnect_loader();
        stop_animation(&self.fade);
        let token = self.token.get().wrapping_add(1);
        self.token.set(token);

        // Never crossfade two titles: with the panel fading in, the old and the
        // new logo would both show through and look like a glitch. The outgoing
        // logo is removed immediately; the Home/Detail transition hides it.
        self.back.set_opacity(0.0);
        self.back.set_file(None::<&gio::File>);
        self.back.set_paintable(None::<&gtk::gdk::Texture>);

        self.front.set_opacity(0.0);
        self.front.set_file(None::<&gio::File>);
        self.front.set_paintable(None::<&gtk::gdk::Texture>);
        self.front.set_file(Some(&gio::File::for_path(path)));
        if self.front.paintable().is_some() {
            self.reveal(token, reduce_motion);
            return;
        }
        let weak = Rc::downgrade(self);
        let id = self.front.connect_paintable_notify(move |picture| {
            if picture.paintable().is_none() {
                return;
            }
            let Some(logo) = weak.upgrade() else {
                return;
            };
            logo.reveal(token, reduce_motion);
        });
        *self.handler.borrow_mut() = Some(id);
    }

    fn reveal(self: &Rc<Self>, token: u64, reduce_motion: bool) {
        if token != self.token.get() {
            return;
        }
        let Some(paintable) = self.front.paintable() else {
            return;
        };
        self.disconnect_loader();
        self.fit(&paintable);
        self.clamp.set_visible(true);
        self.fallback.set_visible(false);
        stop_animation(&self.fade);
        if reduce_motion || !self.clamp.is_mapped() {
            self.front.set_opacity(1.0);
            self.settle();
            return;
        }
        let front = self.front.clone();
        let target = adw::CallbackAnimationTarget::new(move |value| front.set_opacity(value));
        let animation = adw::TimedAnimation::new(&self.front, 0.0, 1.0, LOGO_FADE_MS, target);
        let weak = Rc::downgrade(self);
        animation.connect_done(move |_| {
            if let Some(logo) = weak.upgrade()
                && logo.token.get() == token
            {
                logo.settle();
            }
        });
        animation.play();
        *self.fade.borrow_mut() = Some(animation);
    }

    fn settle(&self) {
        let Some(paintable) = self.front.paintable() else {
            return;
        };
        self.back.set_file(None::<&gio::File>);
        self.back.set_paintable(Some(&paintable));
        self.back.set_opacity(1.0);
        self.front.set_opacity(0.0);
        self.front.set_file(None::<&gio::File>);
        self.front.set_paintable(None::<&gtk::gdk::Texture>);
    }

    fn clear(&self) {
        self.token.set(self.token.get().wrapping_add(1));
        self.disconnect_loader();
        stop_animation(&self.fade);
        *self.path.borrow_mut() = None;
        self.back.set_opacity(0.0);
        self.back.set_file(None::<&gio::File>);
        self.back.set_paintable(None::<&gtk::gdk::Texture>);
        self.front.set_opacity(0.0);
        self.front.set_file(None::<&gio::File>);
        self.front.set_paintable(None::<&gtk::gdk::Texture>);
        self.clamp.set_visible(false);
        self.fallback.set_visible(true);
    }

    fn fit(&self, paintable: &gtk::gdk::Paintable) {
        let width = paintable.intrinsic_width() as f64;
        let height = paintable.intrinsic_height() as f64;
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let max_w = self.max_w.get() as f64;
        let max_h = self.max_h.get() as f64;
        let scale = (max_w / width).min(max_h / height).min(2.0);
        let fitted_w = (width * scale).round().max(1.0) as i32;
        let fitted_h = (height * scale).round().max(1.0) as i32;
        for picture in [&self.back, &self.front] {
            picture.set_size_request(fitted_w, fitted_h);
        }
        self.clamp.set_maximum_size(fitted_w);
    }

    fn disconnect_loader(&self) {
        if let Some(id) = self.handler.borrow_mut().take() {
            self.front.disconnect(id);
        }
    }
}

fn logo_picture(css_class: &str) -> gtk::Picture {
    gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Contain)
        .can_shrink(true)
        .halign(gtk::Align::Start)
        .opacity(0.0)
        .css_classes([css_class])
        .build()
}
