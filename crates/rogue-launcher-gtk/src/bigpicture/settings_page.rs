// SPDX-License-Identifier: GPL-3.0-or-later

//! Big Picture preferences: a controller-first two-pane page. Categories sit
//! on the left, the active category's rows on the right, both on the shared
//! content axis. Every row owns the focus ring; switches and scales never take
//! focus themselves, so there is always exactly one indicator.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use adw::prelude::*;

use rogue_launcher_core::i18n::{self, Lang};

use crate::gamepad::Direction;

use super::{BigPicture, apply_focus_bleed};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Category {
    General,
    Appearance,
    Controller,
}

impl Category {
    const ALL: [Self; 3] = [Self::General, Self::Appearance, Self::Controller];

    fn index(self) -> usize {
        match self {
            Self::General => 0,
            Self::Appearance => 1,
            Self::Controller => 2,
        }
    }

    fn from_index(index: usize) -> Self {
        Self::ALL[index.min(2)]
    }

    fn icon(self) -> &'static str {
        match self {
            Self::General => "applications-system-symbolic",
            Self::Appearance => "applications-graphics-symbolic",
            Self::Controller => "game-controller-symbolic",
        }
    }

    fn title(self, lang: Lang) -> &'static str {
        match self {
            Self::General => i18n::tr(lang, "bp_settings_general"),
            Self::Appearance => i18n::tr(lang, "bp_settings_appearance"),
            Self::Controller => i18n::tr(lang, "bp_controller"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowKey {
    AutoStart,
    OpenPreferences,
    Dynamic,
    Dim,
    Reduce,
    ControllerStatus,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Area {
    Categories,
    Rows,
}

struct SettingRow {
    button: gtk::Button,
    key: RowKey,
    subtitle: gtk::Label,
    switch: Option<gtk::Switch>,
    scale: Option<gtk::Scale>,
    value: Option<gtk::Label>,
    enabled: Cell<bool>,
}

impl SettingRow {
    fn set_enabled(&self, enabled: bool) {
        self.enabled.set(enabled);
        self.button.set_opacity(if enabled { 1.0 } else { 0.4 });
        self.button.set_can_focus(enabled);
    }
}

pub(crate) struct SettingsPage {
    pub(crate) page: gtk::Box,
    right_box: gtk::Box,
    right_scroll: gtk::ScrolledWindow,
    right_area: gtk::Overlay,
    fade_top: gtk::Box,
    fade_bottom: gtk::Box,
    categories: Vec<gtk::Button>,
    rows: RefCell<HashMap<Category, Vec<SettingRow>>>,
    active_category: Cell<Category>,
    area: Cell<Area>,
    category_index: Cell<usize>,
    row_index: Cell<usize>,
    lang: Cell<Lang>,
    loading: Rc<Cell<bool>>,
    weak_bp: RefCell<Option<Weak<BigPicture>>>,
    /// Built once and re-appended on each Controller-category rebuild.
    controller_legend: gtk::Widget,
}

impl SettingsPage {
    pub(crate) fn new(lang: Lang) -> Self {
        let page = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .css_classes(["bp-settings"])
            .build();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(48)
            .halign(gtk::Align::Fill)
            .hexpand(true)
            .vexpand(true)
            .margin_top(36)
            .margin_bottom(48)
            .build();

        let categories_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .width_request(340)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .css_classes(["bp-settings-categories"])
            .build();
        let mut categories = Vec::new();
        for category in Category::ALL {
            let button = category_button(category, lang);
            categories_box.append(&button);
            categories.push(button);
        }
        content.append(&categories_box);

        let right_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .halign(gtk::Align::Fill)
            .hexpand(true)
            .css_classes(["bp-settings-rows"])
            .build();
        let right_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::External)
            .propagate_natural_width(false)
            .hexpand(true)
            .vexpand(true)
            .child(&right_box)
            .build();
        apply_focus_bleed(&right_scroll, right_box.upcast_ref::<gtk::Widget>());
        crate::smooth_scroll::install(&right_scroll);
        let right_area = gtk::Overlay::builder()
            .child(&right_scroll)
            .hexpand(true)
            .vexpand(true)
            .build();
        let fade_top = gtk::Box::builder()
            .height_request(24)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Start)
            .can_target(false)
            .css_classes(["bp-settings-fade-top"])
            .build();
        let fade_bottom = gtk::Box::builder()
            .height_request(24)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::End)
            .can_target(false)
            .css_classes(["bp-settings-fade-bottom"])
            .build();
        right_area.add_overlay(&fade_top);
        right_area.add_overlay(&fade_bottom);
        // `GtkOverlay` never grows its main child above its own top edge, so
        // the scroller's negative vertical margin is ignored and the child's
        // 16 px bleed pushed every row 16 px below the category column. Pull
        // the whole pane up instead: the first row lands on the category top
        // edge and the focus ring still has its room above it.
        right_area.set_margin_top(-super::FOCUS_BLEED);
        right_area.set_margin_bottom(-super::FOCUS_BLEED);
        content.append(&right_area);
        page.append(&content);
        // `hexpand(true)` alone is ignored unless `hexpand-set` is explicit:
        // without it the right pane keeps its natural 626 px width.
        for widget in [
            page.upcast_ref::<gtk::Widget>(),
            content.upcast_ref::<gtk::Widget>(),
            right_area.upcast_ref::<gtk::Widget>(),
            right_scroll.upcast_ref::<gtk::Widget>(),
            right_box.upcast_ref::<gtk::Widget>(),
        ] {
            widget.set_hexpand_set(true);
        }

        Self {
            page,
            right_box,
            right_scroll,
            right_area,
            fade_top,
            fade_bottom,
            categories,
            rows: RefCell::new(HashMap::new()),
            active_category: Cell::new(Category::General),
            area: Cell::new(Area::Categories),
            category_index: Cell::new(0),
            row_index: Cell::new(0),
            lang: Cell::new(lang),
            loading: Rc::new(Cell::new(false)),
            weak_bp: RefCell::new(None),
            controller_legend: controller_legend(lang),
        }
    }

    pub(crate) fn connect(self: &Rc<Self>, bp: &Rc<BigPicture>) {
        *self.weak_bp.borrow_mut() = Some(Rc::downgrade(bp));
        for (index, button) in self.categories.iter().enumerate() {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.select_category(index, true);
                }
            });
            let weak = Rc::downgrade(self);
            button.connect_notify_local(Some("has-focus"), move |button, _| {
                if button.has_focus()
                    && let Some(page) = weak.upgrade()
                {
                    page.area.set(Area::Categories);
                    page.category_index.set(index);
                }
            });
        }
        self.build_rows(bp);
        self.connect_row_signals(bp);
        // Populate every row, not just the initially visible category, so an
        // unseen scale never shows an empty value until it is moved.
        self.refresh(bp);
        let weak = Rc::downgrade(self);
        let adjustment = self.right_scroll.vadjustment();
        adjustment.connect_changed(move |_| {
            if let Some(page) = weak.upgrade() {
                page.update_fades();
            }
        });
        let weak = Rc::downgrade(self);
        self.right_scroll
            .vadjustment()
            .connect_value_changed(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.update_fades();
                }
            });
        self.update_fades();
    }

    /// Fades mark that more rows exist in that direction; they are invisible
    /// at the ends of the scroller and use the page background colour.
    fn update_fades(&self) {
        let adjustment = self.right_scroll.vadjustment();
        let value = adjustment.value();
        let upper = adjustment.upper();
        let page = adjustment.page_size();
        self.fade_top
            .set_opacity(if value > 1.0 { 1.0 } else { 0.0 });
        self.fade_bottom
            .set_opacity(if value + page < upper - 1.0 { 1.0 } else { 0.0 });
    }

    fn connect_row_signals(self: &Rc<Self>, bp: &Rc<BigPicture>) {
        let rows = self.rows.borrow();
        for row in rows.values().flatten() {
            match row.key {
                RowKey::AutoStart | RowKey::Dynamic | RowKey::Reduce => {
                    let Some(switch) = row.switch.as_ref() else {
                        continue;
                    };
                    let key = row.key;
                    let weak_bp = Rc::downgrade(bp);
                    let weak_page = Rc::downgrade(self);
                    let loading = self.loading.clone();
                    switch.connect_active_notify(move |switch| {
                        if loading.get() {
                            return;
                        }
                        let (Some(bp), Some(page)) = (weak_bp.upgrade(), weak_page.upgrade())
                        else {
                            return;
                        };
                        let active = switch.is_active();
                        {
                            let mut state = bp.ui.state.borrow_mut();
                            match key {
                                RowKey::AutoStart => state.settings.big_picture_auto_start = active,
                                RowKey::Dynamic => {
                                    state.settings.big_picture_dynamic_background = active
                                }
                                RowKey::Reduce => state.settings.big_picture_reduce_motion = active,
                                _ => {}
                            }
                        }
                        bp.ui.schedule_save_settings();
                        if key == RowKey::Dynamic {
                            if active {
                                bp.refresh_background();
                                bp.refresh_hero_for_selection();
                            } else {
                                bp.clear_background();
                            }
                        }
                        bp.apply_visual_settings();
                        page.update_dependencies(&bp);
                    });
                }
                RowKey::Dim => {
                    let Some(scale) = row.scale.as_ref() else {
                        continue;
                    };
                    let key = row.key;
                    let value_label = row.value.clone();
                    let weak_bp = Rc::downgrade(bp);
                    let loading = self.loading.clone();
                    let lang = self.lang.get();
                    scale.connect_value_changed(move |scale| {
                        if loading.get() {
                            return;
                        }
                        let Some(bp) = weak_bp.upgrade() else { return };
                        bp.ui.state.borrow_mut().settings.big_picture_background_dim =
                            scale.value();
                        bp.ui.schedule_save_settings();
                        if let Some(label) = value_label.as_ref() {
                            label.set_label(&scale_label(key, scale.value(), lang));
                        }
                        bp.apply_visual_settings();
                    });
                }
                _ => {}
            }
        }
    }

    fn bp(&self) -> Option<Rc<BigPicture>> {
        self.weak_bp.borrow().as_ref().and_then(Weak::upgrade)
    }

    fn build_rows(self: &Rc<Self>, bp: &Rc<BigPicture>) {
        let lang = self.lang.get();
        let mut all = HashMap::new();
        for category in Category::ALL {
            let rows = match category {
                Category::General => vec![
                    switch_row(
                        RowKey::AutoStart,
                        i18n::tr(lang, "bp_auto_start"),
                        i18n::tr(lang, "bp_auto_start_sub"),
                    ),
                    action_row(
                        RowKey::OpenPreferences,
                        i18n::tr(lang, "bp_open_preferences"),
                        i18n::tr(lang, "bp_open_preferences_sub"),
                        // Adwaita (the theme on our CI/target systems) has no
                        // `external-link-symbolic`; it renders as a broken-icon
                        // placeholder. `document-open-symbolic` is in Adwaita.
                        "document-open-symbolic",
                    ),
                ],
                Category::Appearance => vec![
                    switch_row(
                        RowKey::Dynamic,
                        i18n::tr(lang, "bp_dynamic_background"),
                        i18n::tr(lang, "bp_dynamic_background_sub"),
                    ),
                    scale_row(
                        RowKey::Dim,
                        i18n::tr(lang, "bp_background_dim"),
                        i18n::tr(lang, "bp_background_dim_sub"),
                        0.2,
                        0.95,
                    ),
                    switch_row(
                        RowKey::Reduce,
                        i18n::tr(lang, "bp_reduce_motion"),
                        i18n::tr(lang, "bp_reduce_motion_sub"),
                    ),
                ],
                Category::Controller => vec![status_row(
                    RowKey::ControllerStatus,
                    i18n::tr(lang, "bp_controller"),
                    &bp.controller_status(),
                )],
            };
            for row in &rows {
                let weak = Rc::downgrade(self);
                let key = row.key;
                row.button
                    .connect_notify_local(Some("has-focus"), move |button, _| {
                        if button.has_focus()
                            && let Some(page) = weak.upgrade()
                        {
                            page.area.set(Area::Rows);
                            // Keep the index in the same filtered list that
                            // `navigate` walks. Using the unfiltered position
                            // made Up/Down jump or get stuck whenever a
                            // dependent row (Dim) was disabled.
                            let index = page
                                .active_rows()
                                .iter()
                                .position(|row| row.key == key)
                                .unwrap_or(0);
                            page.row_index.set(index);
                        }
                    });
                let weak = Rc::downgrade(self);
                row.button.connect_clicked(move |_| {
                    if let Some(page) = weak.upgrade() {
                        page.activate_key(key);
                    }
                });
            }
            all.insert(category, rows);
        }
        *self.rows.borrow_mut() = all;
        self.update_fades();
    }

    fn rebuild_right(&self) {
        while let Some(child) = self.right_box.first_child() {
            self.right_box.remove(&child);
        }
        let rows = self.rows.borrow();
        if let Some(rows) = rows.get(&self.active_category.get()) {
            for row in rows {
                self.right_box.append(&row.button);
            }
        }
        if self.active_category.get() == Category::Controller {
            self.right_box.append(&self.controller_legend);
        }
        self.update_fades();
        self.right_scroll.hadjustment().set_value(0.0);
        self.right_scroll.vadjustment().set_value(0.0);
    }

    fn select_category(&self, index: usize, focus: bool) {
        let category = Category::from_index(index);
        self.active_category.set(category);
        self.category_index.set(category.index());
        self.rebuild_right();
        // Reapply current values in case settings changed while this category
        // was hidden (for example from the full desktop preferences dialog).
        if let Some(bp) = self.bp() {
            self.refresh(&bp);
        }
        for (i, button) in self.categories.iter().enumerate() {
            if i == index {
                button.add_css_class("bp-settings-category-active");
            } else {
                button.remove_css_class("bp-settings-category-active");
            }
        }
        if focus {
            self.area.set(Area::Categories);
            self.categories[index].grab_focus();
        }
    }

    pub(crate) fn refresh(&self, bp: &Rc<BigPicture>) {
        let (auto_start, dynamic, reduce, dim) = {
            let state = bp.ui.state.borrow();
            let s = &state.settings;
            (
                s.big_picture_auto_start,
                s.big_picture_dynamic_background,
                s.big_picture_reduce_motion,
                s.big_picture_background_dim,
            )
        };
        self.loading.set(true);
        self.set_switch(RowKey::AutoStart, auto_start);
        self.set_switch(RowKey::Dynamic, dynamic);
        self.set_switch(RowKey::Reduce, reduce);
        self.set_scale(RowKey::Dim, dim);
        self.loading.set(false);
        self.set_controller_status(&bp.controller_status());
        self.update_dependencies(bp);
        self.layout_changed(bp);
    }

    /// Keeps the right pane on the shared content axis after a window resize.
    pub(crate) fn layout_changed(&self, bp: &Rc<BigPicture>) {
        // The left column and its gap are fixed; give the right pane the rest
        // of the shared content axis. Setting it explicitly avoids the Box
        // leaving the extra space as a gap between the two panes.
        let pad = super::home::content_padding(bp.ui.window.width()).round() as i32;
        let available = (bp.ui.window.width() - 2 * pad).max(640);
        self.right_area
            .set_width_request((available - 340 - 48).max(320));
    }

    /// Applies a value to every matching row, including categories that are
    /// currently hidden. `refresh()` must not leave an unseen row with its
    /// construction defaults (empty value label, scale at min): when the user
    /// opens that category the controls have to show the saved settings already.
    fn set_switch(&self, key: RowKey, active: bool) {
        let rows = self.rows.borrow();
        for group in rows.values() {
            if let Some(row) = group.iter().find(|row| row.key == key)
                && let Some(switch) = row.switch.as_ref()
            {
                switch.set_active(active);
            }
        }
    }

    fn set_scale(&self, key: RowKey, value: f64) {
        let rows = self.rows.borrow();
        for group in rows.values() {
            if let Some(row) = group.iter().find(|row| row.key == key)
                && let Some(scale) = row.scale.as_ref()
            {
                scale.set_value(value);
                if let Some(label) = row.value.as_ref() {
                    label.set_label(&scale_label(key, value, self.lang.get()));
                }
            }
        }
    }

    fn update_dependencies(&self, bp: &Rc<BigPicture>) {
        let lang = self.lang.get();
        let dynamic = bp.ui.state.borrow().settings.big_picture_dynamic_background;
        let rows = self.rows.borrow();
        if let Some(row) = rows
            .get(&self.active_category.get())
            .and_then(|rows| rows.iter().find(|row| row.key == RowKey::Dim))
        {
            row.set_enabled(dynamic);
            row.subtitle.set_label(&if dynamic {
                i18n::tr(lang, "bp_background_dim_sub").to_string()
            } else {
                format!(
                    "{} · {}",
                    i18n::tr(lang, "bp_background_dim_sub"),
                    i18n::tr(lang, "bp_background_dim_requires")
                )
            });
        }
        if let Some(row) = rows
            .get(&self.active_category.get())
            .and_then(|rows| rows.iter().find(|row| row.key == RowKey::Reduce))
        {
            let system = !gtk::Settings::default()
                .map(|settings| settings.is_gtk_enable_animations())
                .unwrap_or(true);
            row.subtitle.set_label(&if system {
                i18n::tr(lang, "bp_reduce_motion_system").to_string()
            } else {
                i18n::tr(lang, "bp_reduce_motion_sub").to_string()
            });
        }
    }

    pub(crate) fn set_controller_status(&self, text: &str) {
        let connected = text != i18n::tr(self.lang.get(), "bp_no_controller");
        let all = self.rows.borrow();
        for rows in all.values() {
            for row in rows {
                if row.key == RowKey::ControllerStatus {
                    // The row keeps its own subtitle label: reaching into the
                    // button's child returned the inner box, so the status text
                    // stayed frozen at construction ("no controller").
                    row.subtitle.set_label(text);
                    if let Some(label) = row.value.as_ref() {
                        label.set_label(if connected {
                            i18n::tr(self.lang.get(), "bp_controller_badge_connected")
                        } else {
                            i18n::tr(self.lang.get(), "bp_controller_badge_offline")
                        });
                    }
                }
            }
        }
    }

    pub(crate) fn focus_first(&self) {
        self.select_category(self.active_category.get().index(), true);
    }

    fn active_rows(&self) -> Vec<SettingRowRef> {
        self.rows
            .borrow()
            .get(&self.active_category.get())
            .map(|rows| {
                rows.iter()
                    .filter(|row| row.enabled.get())
                    .map(|row| SettingRowRef {
                        key: row.key,
                        button: row.button.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn focus_row(&self, index: usize) {
        let rows = self.active_rows();
        if rows.is_empty() {
            return;
        }
        let index = index.min(rows.len() - 1);
        self.area.set(Area::Rows);
        self.row_index.set(index);
        rows[index].button.grab_focus();
    }

    pub(crate) fn navigate(&self, bp: &Rc<BigPicture>, direction: Direction) {
        match self.area.get() {
            Area::Categories => match direction {
                // The category rail is vertical, like the rows it controls:
                // Up/Down walk it, Right enters the rows. Left does nothing,
                // and Up on the first category reaches the top bar.
                Direction::Up => {
                    let index = self.category_index.get();
                    if index == 0 {
                        bp.focus_topbar(3);
                    } else {
                        self.select_category(index - 1, true);
                    }
                }
                Direction::Down => {
                    let index = self.category_index.get();
                    if index + 1 < Category::ALL.len() {
                        self.select_category(index + 1, true);
                    }
                }
                Direction::Right => self.focus_row(self.row_index.get()),
                Direction::Left => {}
            },
            Area::Rows => {
                let rows = self.active_rows();
                if rows.is_empty() {
                    return;
                }
                let index = self.row_index.get().min(rows.len() - 1);
                match direction {
                    Direction::Up => self.focus_row(index.saturating_sub(1)),
                    Direction::Down => self.focus_row((index + 1).min(rows.len() - 1)),
                    Direction::Left => {
                        if matches!(rows[index].key, RowKey::Dim) {
                            self.adjust_scale(rows[index].key, -1);
                        } else {
                            self.focus_category();
                        }
                    }
                    Direction::Right => {
                        // Sliders use the horizontal axis for their value; the
                        // other rows have nothing to the right of them.
                        if matches!(rows[index].key, RowKey::Dim) {
                            self.adjust_scale(rows[index].key, 1);
                        }
                    }
                }
            }
        }
    }

    fn adjust_scale(&self, key: RowKey, direction: i32) {
        let rows = self.rows.borrow();
        if let Some(row) = rows
            .get(&self.active_category.get())
            .and_then(|rows| rows.iter().find(|row| row.key == key))
            && let Some(scale) = row.scale.as_ref()
        {
            let step = if key == RowKey::Dim { 0.01 } else { 0.1 };
            scale.set_value({
                let adjustment = scale.adjustment();
                (scale.value() + direction as f64 * step)
                    .clamp(adjustment.lower(), adjustment.upper())
            });
            if let Some(label) = row.value.as_ref() {
                label.set_label(&scale_label(key, scale.value(), self.lang.get()));
            }
        }
    }

    fn focus_category(&self) {
        self.area.set(Area::Categories);
        self.categories[self.category_index.get()].grab_focus();
    }

    pub(crate) fn cycle_category(&self, delta: i32) {
        let current = self.category_index.get() as i32;
        let next = (current + delta).rem_euclid(Category::ALL.len() as i32) as usize;
        self.select_category(next, true);
    }

    pub(crate) fn activate_focused(&self, bp: &Rc<BigPicture>) {
        match self.area.get() {
            Area::Categories => self.focus_row(self.row_index.get()),
            Area::Rows => {
                let rows = self.active_rows();
                if let Some(row) = rows.get(self.row_index.get()) {
                    self.activate_key(row.key);
                }
            }
        }
        let _ = bp;
    }

    fn activate_key(&self, key: RowKey) {
        match key {
            RowKey::AutoStart | RowKey::Dynamic | RowKey::Reduce => {
                let rows = self.rows.borrow();
                if let Some(row) = rows
                    .get(&self.active_category.get())
                    .and_then(|rows| rows.iter().find(|row| row.key == key))
                    && let Some(switch) = row.switch.as_ref()
                {
                    switch.set_active(!switch.is_active());
                }
            }
            RowKey::OpenPreferences => self.confirm_open_preferences(),
            _ => {}
        }
    }

    fn confirm_open_preferences(&self) {
        let Some(bp) = self.bp() else {
            return;
        };
        let lang = bp.lang();
        let dialog = adw::AlertDialog::builder()
            .heading(i18n::tr(lang, "bp_open_preferences"))
            .body(i18n::tr(lang, "bp_open_preferences_confirm_body"))
            .default_response("cancel")
            .close_response("cancel")
            .build();
        dialog.add_response("cancel", i18n::tr(lang, "cancel"));
        dialog.add_response("open", i18n::tr(lang, "bp_open_preferences"));
        dialog.set_response_appearance("cancel", adw::ResponseAppearance::Suggested);
        let weak = self.weak_bp.clone();
        dialog.connect_response(None, move |_, response| {
            if response == "open"
                && let Some(bp) = weak.borrow().as_ref().and_then(Weak::upgrade)
            {
                crate::dialogs::open_settings(bp.ui.clone());
            }
        });
        crate::cursors::apply_on_map(&dialog);
        dialog.present(Some(&bp.ui.window));
    }

    /// B from rows returns to categories; from categories the caller handles
    /// returning to the previous screen.
    pub(crate) fn back(&self) -> bool {
        if self.area.get() == Area::Rows {
            self.focus_category();
            return true;
        }
        false
    }
}

struct SettingRowRef {
    key: RowKey,
    button: gtk::Button,
}

fn category_button(category: Category, lang: Lang) -> gtk::Button {
    let button = gtk::Button::builder()
        .css_classes(["bp-settings-category"])
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(16)
        .margin_start(24)
        .margin_end(24)
        .valign(gtk::Align::Center)
        .build();
    let icon = gtk::Image::builder()
        .icon_name(category.icon())
        .pixel_size(24)
        .build();
    let label = gtk::Label::builder()
        .label(category.title(lang))
        .xalign(0.0)
        .halign(gtk::Align::Start)
        .hexpand(true)
        .css_classes(["bp-settings-category-title"])
        .build();
    content.append(&icon);
    content.append(&label);
    button.set_child(Some(&content));
    button.set_size_request(-1, 72);
    button
}

fn row_shell(
    title: &str,
    subtitle: &str,
    css: &str,
) -> (gtk::Button, gtk::Box, gtk::Box, gtk::Label) {
    let button = gtk::Button::builder()
        .css_classes(["bp-settings-row", css])
        .build();
    let inner = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(16)
        .margin_start(24)
        .margin_end(24)
        .margin_top(16)
        .margin_bottom(16)
        .hexpand(true)
        .build();
    inner.set_hexpand(true);
    let texts = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .hexpand(true)
        .halign(gtk::Align::Start)
        .build();
    let title_label = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .halign(gtk::Align::Start)
        .css_classes(["bp-settings-row-title"])
        .build();
    let subtitle_label = gtk::Label::builder()
        .label(subtitle)
        .xalign(0.0)
        .halign(gtk::Align::Start)
        .wrap(true)
        .lines(2)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["bp-settings-row-subtitle"])
        .build();
    texts.append(&title_label);
    texts.append(&subtitle_label);
    let control = gtk::Box::builder()
        .width_request(320)
        .halign(gtk::Align::End)
        .valign(gtk::Align::Center)
        .spacing(12)
        .build();
    inner.append(&texts);
    inner.append(&control);
    button.set_child(Some(&inner));
    button.set_hexpand(true);
    button.set_size_request(-1, 80);
    (button, inner, control, subtitle_label)
}

fn switch_row(key: RowKey, title: &str, subtitle: &str) -> SettingRow {
    let (button, _, control, subtitle_label) = row_shell(title, subtitle, "bp-settings-switch-row");
    let switch = gtk::Switch::builder()
        .halign(gtk::Align::End)
        .valign(gtk::Align::Center)
        // `halign` alone does not move a child in a GtkBox: the box still packs
        // it from the start. Expanding makes the 320 px control column absorb
        // the slack and End aligns the switch inside it (GTK's flex-end).
        .hexpand(true)
        .build();
    switch.set_can_focus(false);
    switch.set_size_request(56, 32);
    control.append(&switch);
    SettingRow {
        button,
        key,
        subtitle: subtitle_label,
        switch: Some(switch),
        scale: None,
        value: None,
        enabled: Cell::new(true),
    }
}

fn scale_row(key: RowKey, title: &str, subtitle: &str, min: f64, max: f64) -> SettingRow {
    let (button, _, control, subtitle_label) = row_shell(title, subtitle, "bp-settings-scale-row");
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, min, max, 0.01);
    scale.set_can_focus(false);
    scale.set_draw_value(false);
    scale.set_hexpand(true);
    scale.set_valign(gtk::Align::Center);
    let value = gtk::Label::builder()
        .label("")
        .width_request(52)
        .halign(gtk::Align::End)
        .css_classes(["bp-settings-row-value"])
        .build();
    // Match the switch rows: a compact group pushed to the end of the 320 px
    // control column instead of a slider stretching from its left edge. The
    // scale still fills the group, so it stays comfortably wide.
    let group = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .width_request(240)
        .hexpand(true)
        .halign(gtk::Align::End)
        .valign(gtk::Align::Center)
        .build();
    group.append(&scale);
    group.append(&value);
    control.append(&group);
    SettingRow {
        button,
        key,
        subtitle: subtitle_label,
        switch: None,
        scale: Some(scale),
        value: Some(value),
        enabled: Cell::new(true),
    }
}

fn action_row(key: RowKey, title: &str, subtitle: &str, icon: &str) -> SettingRow {
    let (button, _, control, subtitle_label) = row_shell(title, subtitle, "bp-settings-action-row");
    let image = gtk::Image::builder()
        .icon_name(icon)
        .pixel_size(24)
        .halign(gtk::Align::End)
        .hexpand(true)
        .build();
    control.append(&image);
    SettingRow {
        button,
        key,
        subtitle: subtitle_label,
        switch: None,
        scale: None,
        value: None,
        enabled: Cell::new(true),
    }
}

fn status_row(key: RowKey, title: &str, subtitle: &str) -> SettingRow {
    let (button, _, control, subtitle_label) = row_shell(title, subtitle, "bp-settings-status-row");
    let dot = gtk::Box::builder()
        .width_request(12)
        .height_request(12)
        .css_classes(["bp-settings-status-dot"])
        .build();
    let label = gtk::Label::builder()
        .label("")
        .css_classes(["bp-settings-row-value"])
        .build();
    // Keep the dot and its label together at the far right of the column.
    // Expanding the group makes it absorb the slack, End aligns the pair.
    let status = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .hexpand(true)
        .halign(gtk::Align::End)
        .valign(gtk::Align::Center)
        .build();
    status.append(&dot);
    status.append(&label);
    control.append(&status);
    SettingRow {
        button,
        key,
        subtitle: subtitle_label,
        switch: None,
        scale: None,
        value: Some(label),
        enabled: Cell::new(true),
    }
}

fn scale_label(_key: RowKey, value: f64, _lang: Lang) -> String {
    format!("{}%", (value * 100.0).round() as i32)
}

fn controller_legend(lang: Lang) -> gtk::Widget {
    let box_ = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_top(16)
        .css_classes(["bp-settings-legend"])
        .build();
    let grid = gtk::FlowBox::builder()
        .column_spacing(16)
        .row_spacing(12)
        .can_focus(false)
        .build();
    let entries = [
        ("dpad", i18n::tr(lang, "bp_legend_navigate")),
        ("A", i18n::tr(lang, "bp_legend_confirm")),
        ("B", i18n::tr(lang, "bp_legend_back")),
        ("Y", i18n::tr(lang, "bp_legend_search")),
        ("LB/RB", i18n::tr(lang, "bp_legend_section")),
        ("LT/RT", i18n::tr(lang, "bp_legend_filter")),
        ("Start", i18n::tr(lang, "bp_legend_settings")),
        ("Back", i18n::tr(lang, "bp_legend_exit")),
    ];
    for (glyph, text) in entries {
        let item = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(10)
            .width_request(220)
            .build();
        let key = gtk::Label::builder()
            .label(glyph)
            .css_classes(["bp-settings-legend-key"])
            .build();
        let label = gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .css_classes(["bp-settings-legend-label"])
            .build();
        item.append(&key);
        item.append(&label);
        grid.append(&item);
    }
    box_.append(&grid);
    box_.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_labels_are_localised_without_new_settings() {
        assert_eq!(scale_label(RowKey::Dim, 0.7, Lang::En), "70%");
        assert_eq!(scale_label(RowKey::Dim, 0.5, Lang::It), "50%");
    }
}
