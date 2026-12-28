// SPDX-License-Identifier: GPL-3.0-or-later

//! Focus ring for Big Picture cards.
//!
//! The ring is a CSS outline on the cover artwork: it is painted outside the
//! picture, follows its border radius and never participates in the layout.
//! Its colour is the dynamic `@dyn_outline` role, and it is only visible while
//! the card owns GTK focus (`:focus` in `bigpicture.css`). Selection and hover
//! never paint it, so exactly one indicator is on screen at a time.

use adw::prelude::*;

/// Marks a widget as the focus-ring target of its card.
pub(crate) struct RingStyle;

impl RingStyle {
    pub(crate) fn new(target: &impl IsA<gtk::Widget>) -> Self {
        target
            .clone()
            .upcast::<gtk::Widget>()
            .add_css_class("bp-focus");
        Self
    }
}
