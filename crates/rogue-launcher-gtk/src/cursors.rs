// SPDX-License-Identifier: GPL-3.0-or-later

//! Pointer cursor on every actionable control.
//!
//! GTK does not expose the cursor through CSS, and not every interactive widget
//! is a `GtkButton` (menu buttons, switches, drop-downs, action rows, toggles,
//! drag handles...). This helper walks a widget tree and gives every widget
//! that performs an action the "pointer" cursor. Text fields keep their I-beam
//! cursor on purpose.

use gtk::prelude::*;

/// Applies the pointer cursor to `root` and all its descendants. Call it for
/// dialogs too, and use [`apply_on_map`] when the dialog builds its content
/// only when it is shown.
pub fn apply_tree(root: &impl IsA<gtk::Widget>) {
    walk(root.upcast_ref());
}

/// Applies the cursors now and again every time the widget is mapped, which
/// covers dialogs whose internal rows are built lazily by GTK/Libadwaita.
pub fn apply_on_map(root: &impl IsA<gtk::Widget>) {
    let widget = root.clone().upcast::<gtk::Widget>();
    walk(&widget);
    widget.connect_map(walk);
}

fn walk(widget: &gtk::Widget) {
    if actionable(widget) {
        widget.set_cursor_from_name(Some("pointer"));
    }
    let mut child = widget.first_child();
    while let Some(current) = child {
        walk(&current);
        child = current.next_sibling();
    }
}

fn actionable(widget: &gtk::Widget) -> bool {
    // Text input must keep its I-beam cursor, even though it is interactive.
    if widget.is::<gtk::Entry>()
        || widget.is::<gtk::TextView>()
        || widget.is::<adw::EntryRow>()
        || widget.is::<adw::PasswordEntryRow>()
    {
        return false;
    }
    if widget.is::<gtk::Button>()
        || widget.is::<gtk::MenuButton>()
        || widget.is::<gtk::WindowControls>()
        || widget.is::<gtk::CheckButton>()
        || widget.is::<gtk::Switch>()
        || widget.is::<gtk::Scale>()
        || widget.is::<gtk::SpinButton>()
        || widget.is::<gtk::DropDown>()
        || widget.is::<adw::Toggle>()
    {
        return true;
    }
    // Libadwaita preference rows that open a popover, expand, toggle or act.
    if widget.is::<adw::ComboRow>()
        || widget.is::<adw::SwitchRow>()
        || widget.is::<adw::SpinRow>()
        || widget.is::<adw::ExpanderRow>()
        || widget.is::<adw::ButtonRow>()
    {
        return true;
    }
    // Selectable navigation rows (sidebar) and any activatable list row.
    widget
        .downcast_ref::<gtk::ListBoxRow>()
        .is_some_and(|row| row.is_activatable() || row.is_selectable())
}
