// SPDX-License-Identifier: GPL-3.0-or-later

//! Cinematic game detail screen with a single dominant action.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use adw::prelude::AnimationExt;
use gtk::prelude::*;

use rogue_launcher_core::artwork::ArtworkPaths;
use rogue_launcher_core::i18n::{self, Lang};
use rogue_launcher_core::model::Game;

use crate::app::GameStatus;
use crate::gamepad::Direction;
use crate::jobs::CoverTarget;

use super::layers::stop_animation;
use super::logo::LogoView;
use super::status;
use super::{
    BigPicture, BpSize, HERO_CHIP_GAP, HERO_CHIP_HEIGHT, HERO_PLAY_HEIGHT, HERO_SECONDARY_HEIGHT,
    format_timestamp,
};

/// Vertical rhythm of the hero panel. Every gap between blocks is named here
/// instead of being scattered as margins over individual widgets.
const HERO_GAP_BADGES_LOGO: i32 = 16;
const HERO_GAP_LOGO_PLAY: i32 = 48;
const HERO_GAP_DESCRIPTION_PLAY: i32 = 24;
const HERO_GAP_PLAY_SECONDARY: i32 = 22;
const HERO_GAP_SECONDARY_INFO: i32 = 48;
const HERO_GAP_INFO_ITEM: i32 = 28;

pub(crate) struct Detail {
    pub(crate) page: gtk::Box,
    title: gtk::Label,
    description: gtk::Label,
    launch_info: gtk::Label,
    last_info: gtk::Label,
    added_info: gtk::Label,
    status: gtk::Label,
    status_visible: Cell<bool>,
    /// Last GameStatus applied by update_status; the 60 s guard tick (and
    /// repeated slow ticks) skip all label/CSS churn while it is unchanged.
    /// This also preserves a custom launch label (e.g. winetricks progress)
    /// written by set_play_status between ticks.
    last_status: Cell<Option<GameStatus>>,
    status_fade: RefCell<Option<adw::TimedAnimation>>,
    source_badge: gtk::Label,
    platform_badge: gtk::Label,
    fix_badge: gtk::Label,
    logo: Rc<LogoView>,
    cover_view: gtk::Overlay,
    /// A 1x1 box: the halo is a CSS box-shadow, which paints outside the box
    /// without ever entering size negotiation. An oversized gradient widget
    /// would enlarge the Detail page and, through the stack, every screen.
    spotlight: gtk::Box,
    cover_slot: gtk::Fixed,
    cover: gtk::Picture,
    cover_placeholder: gtk::Box,
    play: gtk::Button,
    folder: gtk::Button,
    actions: Vec<gtk::Button>,
    action_index: Rc<Cell<usize>>,
    game_id: RefCell<Option<String>>,
    cover_generation: Cell<u64>,
    cover_w: Cell<i32>,
    cover_h: Cell<i32>,
}

impl Detail {
    pub(crate) fn new(lang: Lang) -> Self {
        let page = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(48)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .vexpand(true)
            // The focus outline and the pill shadow must be allowed to paint
            // into the page margin instead of being clipped at the content edge.
            .overflow(gtk::Overflow::Visible)
            .css_classes(["bp-detail"])
            .build();

        // The text column and the cover are siblings centred on the same
        // vertical axis: their centres coincide by construction, whatever the
        // logo height, with no bottom margin or spacer to approximate it.
        let left = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(0)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .overflow(gtk::Overflow::Visible)
            .build();
        let status = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .halign(gtk::Align::Start)
            .visible(false)
            .margin_bottom(12)
            .css_classes(["bp-detail-status"])
            .build();
        // Informational only: a FlowBox wraps long sets of tags instead of
        // clipping them, and none of these labels is focusable.
        let badges = gtk::FlowBox::builder()
            .orientation(gtk::Orientation::Horizontal)
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(HERO_CHIP_GAP as u32)
            .row_spacing(HERO_CHIP_GAP as u32)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .can_focus(false)
            .margin_bottom(HERO_GAP_BADGES_LOGO)
            .css_classes(["bp-detail-badges"])
            .build();
        let source_badge = badge();
        let platform_badge = badge();
        let fix_badge = badge();
        fix_badge.add_css_class("bp-badge-fixed");
        badges.append(&source_badge);
        badges.append(&platform_badge);
        badges.append(&fix_badge);

        let title = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .lines(2)
            .css_classes(["bp-detail-title"])
            .build();
        let logo = LogoView::new(&title, "bp-detail-logo");
        let logo_clamp = logo.clamp.clone();
        let logo_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(0)
            .halign(gtk::Align::Start)
            .margin_bottom(HERO_GAP_LOGO_PLAY)
            .build();
        logo_box.append(&logo_clamp);
        logo_box.append(&title);
        let description = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .visible(false)
            .halign(gtk::Align::Start)
            .margin_bottom(HERO_GAP_DESCRIPTION_PLAY)
            .css_classes(["bp-detail-description"])
            .build();

        let play = gtk::Button::builder()
            .label(i18n::tr(lang, "bp_play"))
            .halign(gtk::Align::Start)
            .margin_bottom(HERO_GAP_PLAY_SECONDARY)
            .css_classes(["bp-play-pill"])
            .build();
        play.set_size_request(-1, HERO_PLAY_HEIGHT);
        let secondary = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Center)
            .margin_bottom(HERO_GAP_SECONDARY_INFO)
            .build();
        let folder = secondary_button(i18n::tr(lang, "open_game_folder"), "folder-open-symbolic");
        secondary.append(&folder);

        // The info row is a FlowBox: long titles or small windows wrap whole
        // label/value pairs instead of truncating one in the middle.
        let info = gtk::FlowBox::builder()
            .orientation(gtk::Orientation::Horizontal)
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(HERO_GAP_INFO_ITEM as u32)
            .row_spacing(12)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .can_focus(false)
            .build();
        let launch_info = info_value();
        let last_info = info_value();
        let added_info = info_value();
        info.append(&info_item(None, &launch_info));
        info.append(&info_item(
            Some(&format!("{}:", i18n::tr(lang, "bp_last_played"))),
            &last_info,
        ));
        info.append(&info_item(
            Some(&format!("{}:", i18n::tr(lang, "bp_added"))),
            &added_info,
        ));

        left.append(&status);
        left.append(&badges);
        left.append(&logo_box);
        left.append(&description);
        left.append(&play);
        left.append(&secondary);
        left.append(&info);

        let cover = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .can_shrink(true)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Fill)
            .css_classes(["bp-detail-cover"])
            .build();
        let cover_placeholder = gtk::Box::builder()
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Fill)
            .css_classes(["bp-cover-placeholder"])
            .build();
        let placeholder_icon = gtk::Image::builder()
            .icon_name("game-controller-symbolic")
            .pixel_size(64)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .vexpand(true)
            .build();
        cover_placeholder.append(&placeholder_icon);
        // Fixed gives the cover an exact cinematic size; GtkPicture alone
        // would grow to the full resolution of the source artwork.
        let cover_slot = gtk::Fixed::builder()
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .overflow(gtk::Overflow::Hidden)
            .css_classes(["bp-detail-cover-slot"])
            .build();
        cover_slot.put(&cover, 0.0, 0.0);
        cover_slot.put(&cover_placeholder, 0.0, 0.0);
        let placeholder_ref = cover_placeholder.clone();
        cover.connect_paintable_notify(move |picture| {
            placeholder_ref.set_visible(picture.paintable().is_none());
        });
        // A plain Fixed measures its children's natural size: a 600x900 cover
        // would enlarge the slot and leave a dark strip below the artwork.
        // The scroller reports only the requested viewport and clips the rest.
        let cover_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(false)
            .propagate_natural_height(false)
            .child(&cover_slot)
            .css_classes(["bp-detail-cover-view"])
            .build();
        // A soft dark halo behind the artwork. It is behind the cover, so the
        // cover itself keeps its corners, border and shadow unclipped.
        let spotlight = gtk::Box::builder()
            .width_request(1)
            .height_request(1)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .can_target(false)
            .css_classes(["bp-detail-spotlight"])
            .build();
        // The halo is a CSS shadow on a 1x1 box, so it never contributes to
        // layout: only the cover viewport sizes the Overlay and the page.
        let cover_view = gtk::Overlay::builder()
            .child(&spotlight)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .hexpand(false)
            .vexpand(false)
            .build();
        cover_view.add_overlay(&cover_scroll);

        page.append(&left);
        page.append(&cover_view);
        // Only the secondary row: GIOCA is the vertical anchor above it, so
        // Up always returns to the Play pill instead of walking the row.
        let actions = vec![folder.clone()];
        let action_index = Rc::new(Cell::new(0));
        for (index, button) in actions.iter().enumerate() {
            let action_index = action_index.clone();
            button.connect_notify_local(Some("has-focus"), move |button, _| {
                if button.has_focus() {
                    action_index.set(index);
                }
            });
        }

        Self {
            page,
            title,
            description,
            launch_info,
            last_info,
            added_info,
            status,
            status_visible: Cell::new(false),
            last_status: Cell::new(None),
            status_fade: RefCell::new(None),
            source_badge,
            platform_badge,
            fix_badge,
            logo,
            cover_view,
            spotlight,
            cover_slot,
            cover,
            cover_placeholder,
            play,
            folder,
            actions,
            action_index,
            game_id: RefCell::new(None),
            cover_generation: Cell::new(0),
            cover_w: Cell::new(340),
            cover_h: Cell::new(510),
        }
    }

    pub(crate) fn connect(&self, bp: &Rc<BigPicture>) {
        let weak = Rc::downgrade(bp);
        self.play.connect_clicked(move |_| {
            if let Some(bp) = weak.upgrade()
                && let Some(id) = bp.detail.current_id()
            {
                bp.launch_game(&id);
            }
        });
        let weak = Rc::downgrade(bp);
        self.folder.connect_clicked(move |_| {
            if let Some(bp) = weak.upgrade()
                && let Some(id) = bp.detail.current_id()
            {
                let location = bp
                    .ui
                    .state
                    .borrow()
                    .library
                    .game(&id)
                    .and_then(Game::location);
                if let Some(location) = location {
                    let _ = gio::AppInfo::launch_default_for_uri(
                        &gio::File::for_path(&location).uri(),
                        gio::AppLaunchContext::NONE,
                    );
                }
            }
        });
    }

    pub(crate) fn current_id(&self) -> Option<String> {
        self.game_id.borrow().clone()
    }

    pub(crate) fn show(&self, bp: &Rc<BigPicture>, game_id: &str) {
        let Some(game) = bp.ui.state.borrow().library.game(game_id).cloned() else {
            return;
        };
        self.update_layout(bp.size.get());
        *self.game_id.borrow_mut() = Some(game_id.to_string());
        self.populate(bp, &game);
        // Size the slot first: set_cover requests the thumbnail at the final
        // resolution instead of the previous one.
        self.update_cover_size(bp, bp.size.get());
        self.set_cover(bp, &game);
        self.update_status(bp);
        self.update_spotlight(bp);
        self.action_index.set(0);
        self.play.grab_focus();
        bp.preview_game(game_id);
    }

    fn populate(&self, bp: &Rc<BigPicture>, game: &Game) {
        let lang = bp.lang();
        self.title.set_label(&game.name);
        self.logo
            .set_logo(bp.asset_paths(&game.id).logo.as_deref(), bp.reduce_motion());
        let source = match game.source {
            rogue_launcher_core::model::Source::Steam => i18n::tr(lang, "steam"),
            rogue_launcher_core::model::Source::Epic => i18n::tr(lang, "epic"),
            rogue_launcher_core::model::Source::Local => i18n::tr(lang, "local_single"),
        };
        self.source_badge.set_label(source);
        self.platform_badge.set_label(i18n::tr(
            lang,
            if game.is_windows() {
                "windows"
            } else {
                "linux"
            },
        ));
        self.fix_badge.set_visible(game.online_fix);
        self.fix_badge.set_label(i18n::tr(lang, "online_fix"));
        let description = game.meta_str("description").unwrap_or_default();
        self.description.set_label(description);
        self.description.set_visible(!description.is_empty());
        let engine = match game.launch_mode {
            rogue_launcher_core::model::LaunchMode::Steam
            | rogue_launcher_core::model::LaunchMode::Umu => "engine_proton",
            rogue_launcher_core::model::LaunchMode::Epic => "engine_epic",
            rogue_launcher_core::model::LaunchMode::Native => "engine_native",
        };
        self.launch_info.set_label(i18n::tr(lang, engine));
        self.last_info
            .set_label(&match format_timestamp(game.last_played, lang) {
                Some(date) => date,
                None => i18n::tr(lang, "bp_never_played").to_string(),
            });
        self.added_info
            .set_label(&format_timestamp(game.added, lang).unwrap_or_default());
        self.folder.set_sensitive(game.location().is_some());
    }

    fn set_cover(&self, bp: &Rc<BigPicture>, game: &Game) {
        let generation = self.cover_generation.get() + 1;
        self.cover_generation.set(generation);
        self.cover.set_paintable(None::<&gtk::gdk::Texture>);
        self.cover.set_file(None::<&gio::File>);
        self.cover_placeholder.set_visible(true);
        let Some(path) = bp.ui.cover_path_for_game(game, false) else {
            // Without a portrait cover the large empty card is just noise; the
            // hero and logo already identify the game.
            self.cover_view.set_visible(false);
            return;
        };
        self.cover_view.set_visible(true);
        // Same decoding and cache service as the grid, the list, the rail and
        // the search results. GtkPicture cannot render animated WebP, so the
        // hero must never be handed the original file directly.
        let scale = bp.ui.thumb_scale();
        let width = (self.cover_w.get().max(1) * scale).max(1) as u32;
        let height = (self.cover_h.get().max(1) * scale).max(1) as u32;
        bp.ui.request_cover_thumb(
            CoverTarget::BigPicture(game.id.clone()),
            generation,
            &path,
            width,
            height,
        );
    }

    /// Applies a decoded cover from the shared thumbnail worker only to the
    /// still-current game. A decoding failure keeps the designed placeholder
    /// visible instead of leaving an empty or broken picture behind.
    pub(crate) fn apply_thumbnail(&self, game_id: &str, generation: u64, path: Option<&Path>) {
        if self.current_id().as_deref() != Some(game_id)
            || generation != self.cover_generation.get()
        {
            return;
        }
        let Some(path) = path else {
            self.cover.set_paintable(None::<&gtk::gdk::Texture>);
            self.cover.set_file(None::<&gio::File>);
            self.cover_placeholder.set_visible(true);
            return;
        };
        self.cover.set_file(Some(&gio::File::for_path(path)));
    }

    fn update_cover_size(&self, bp: &Rc<BigPicture>, size: BpSize) -> bool {
        // The cover must fit the viewport, not drive it: the stack allocates
        // its largest child to every page, so a cover taller than the screen
        // pushes the top bar and all other pages off the content axis.
        const TOP_AND_GUTTER: i32 = 190;
        let window_height = bp.ui.window.height();
        let viewport = if window_height > 0 {
            window_height
        } else {
            // The surface can report zero while it is being remapped after a
            // game session. Do not let that transient value shrink the cover.
            1080
        };
        let max_h = (viewport - TOP_AND_GUTTER).max(240);
        let width = ((size.home_w as f64 * 1.9).clamp(240.0, 760.0) as i32)
            .min((max_h as f64 * 2.0 / 3.0).round() as i32);
        let height = (width as f64 * 1.5).round() as i32;
        if width == self.cover_w.get() && height == self.cover_h.get() {
            return false;
        }
        self.cover_w.set(width);
        self.cover_h.set(height);
        self.cover_view.set_size_request(width, height);
        self.cover_slot.set_size_request(width, height);
        self.cover.set_size_request(width, height);
        self.cover_placeholder.set_size_request(width, height);
        // The halo is a CSS box-shadow on the 1x1 box; it follows the cover
        // centre automatically and never contributes to the page size.
        true
    }

    /// Adapts the local scrim to the cached artwork luminance. No decoding here.
    pub(crate) fn update_spotlight(&self, bp: &Rc<BigPicture>) {
        let luma = bp.palette.get().artwork_luma;
        let boost = if luma > 0.55 || luma < 0.18 {
            0.08
        } else {
            0.0
        };
        // Combined with the page veil, total darkening stays <= ~0.65.
        let combined_max = (0.65 - super::DETAIL_SCRIM_ALPHA) / (1.0 - super::DETAIL_SCRIM_ALPHA);
        let alpha = (super::DETAIL_SPOTLIGHT_BASE + boost).clamp(
            super::DETAIL_SPOTLIGHT_MIN,
            super::DETAIL_SPOTLIGHT_MAX.min(combined_max),
        );
        self.spotlight.set_opacity(alpha);
    }

    pub(crate) fn apply_artwork(&self, bp: &Rc<BigPicture>, game_id: &str, paths: &ArtworkPaths) {
        if self.current_id().as_deref() == Some(game_id) {
            self.logo
                .set_logo(paths.logo.as_deref(), bp.reduce_motion());
        }
    }

    pub(crate) fn refresh(&self, bp: &Rc<BigPicture>) {
        let Some(id) = self.current_id() else {
            return;
        };
        let Some(game) = bp.ui.state.borrow().library.game(&id).cloned() else {
            self.clear();
            return;
        };
        self.populate(bp, &game);
        self.set_cover(bp, &game);
        self.update_status(bp);
        self.update_spotlight(bp);
    }

    pub(crate) fn layout_changed(&self, bp: &Rc<BigPicture>) {
        self.update_layout(bp.size.get());
        if self.update_cover_size(bp, bp.size.get()) {
            // The covered area changed: request a thumbnail at the new size
            // instead of upscaling the old one.
            let game = self
                .current_id()
                .and_then(|id| bp.ui.state.borrow().library.game(&id).cloned());
            if let Some(game) = game {
                self.set_cover(bp, &game);
            }
        }
    }

    fn update_layout(&self, size: BpSize) {
        self.update_logo_bounds(size);
        // The shared page inset already provides the content axis; keeping an
        // extra gutter here would push the column off it. Outlines and shadows
        // still paint into the page margin thanks to `overflow: visible`.
    }

    fn update_logo_bounds(&self, size: BpSize) {
        // ~8% larger than the previous detail budget; the home logo budget is
        // already proportional to the viewport, so the aspect ratio is kept.
        let max_w = (size.logo_max as f64 * 1.19).round() as i32;
        let max_h = (size.logo_height as f64 * 1.40).round() as i32;
        self.logo.set_bounds(max_w, max_h);
    }

    /// Returns `false` when the game disappeared from the library.
    pub(crate) fn update_status(&self, bp: &Rc<BigPicture>) -> bool {
        let Some(id) = self.current_id() else {
            return false;
        };
        let last_played = {
            let state = bp.ui.state.borrow();
            let Some(game) = state.library.game(&id) else {
                self.clear();
                return false;
            };
            game.last_played
        };
        let current = bp.ui.game_status(&id);
        if self.last_status.get() == Some(current) {
            return true;
        }
        self.last_status.set(Some(current));
        let lang = bp.lang();
        let visual = status::visual(lang, current);
        for class in status::CLASSES {
            self.status.remove_css_class(class);
        }
        self.status.add_css_class(visual.class);
        self.status.set_label(visual.text);
        let visible = !visual.idle;
        let was_visible = self.status_visible.replace(visible);
        self.status.set_visible(visible);
        if !visible {
            stop_animation(&self.status_fade);
            self.status.set_opacity(1.0);
        } else if !was_visible && !bp.reduce_motion() && self.status.is_mapped() {
            stop_animation(&self.status_fade);
            self.status.set_opacity(0.0);
            let status = self.status.clone();
            let target = adw::CallbackAnimationTarget::new(move |value| status.set_opacity(value));
            let animation = adw::TimedAnimation::new(&self.status, 0.0, 1.0, 280, target);
            animation.play();
            *self.status_fade.borrow_mut() = Some(animation);
        }
        self.play.set_label(visual.play_label);
        self.play.set_sensitive(visual.play_enabled);
        if visual.idle {
            self.last_info
                .set_label(&match format_timestamp(last_played, lang) {
                    Some(date) => date,
                    None => i18n::tr(lang, "bp_never_played").to_string(),
                });
        }
        true
    }

    /// Focus the first action when returning from the top bar.
    /// Writes a launch state on the Play pill without touching the page.
    pub(crate) fn set_play_status(&self, text: &str, sensitive: bool) {
        self.play.set_label(text);
        self.play.set_sensitive(sensitive);
    }

    pub(crate) fn focus_play(&self) {
        self.action_index.set(0);
        self.play.grab_focus();
    }

    pub(crate) fn navigate(&self, bp: &Rc<BigPicture>, direction: Direction) {
        if self.actions.is_empty() {
            return;
        }
        // GIOCA and the secondary row are two levels, not one long strip:
        // Down enters the row, Up comes back to the Play pill, and Left/Right
        // only move inside the row. Up from the Play pill reaches the top bar,
        // so Exit and Search stay reachable from Detail.
        if self.play.has_focus() {
            match direction {
                Direction::Up => bp.focus_topbar_from_content(),
                Direction::Down | Direction::Right => self.focus_secondary(0),
                Direction::Left => {}
            }
            return;
        }
        let current = self
            .action_index
            .get()
            .min(self.actions.len().saturating_sub(1));
        match direction {
            Direction::Up => self.focus_play(),
            Direction::Left => self.focus_secondary(current.saturating_sub(1)),
            Direction::Right => self.focus_secondary((current + 1).min(self.actions.len() - 1)),
            Direction::Down => {}
        }
    }

    fn focus_secondary(&self, index: usize) {
        if self.actions.is_empty() {
            return;
        }
        let index = index.min(self.actions.len() - 1);
        self.action_index.set(index);
        self.actions[index].grab_focus();
    }

    pub(crate) fn activate_focused(&self, bp: &Rc<BigPicture>) {
        if let Some(focus) = gtk::prelude::RootExt::focus(&bp.ui.window) {
            if focus.activate() {
                return;
            }
            // A disabled action must not fall back to the play button: that
            // would restart a running game from the detail screen.
            if focus.is::<gtk::Button>() {
                return;
            }
        }
        if self.play.is_sensitive() {
            self.play.emit_clicked();
        }
    }

    fn clear(&self) {
        self.cover_generation.set(self.cover_generation.get() + 1);
        self.game_id.borrow_mut().take();
        self.title.set_label("");
        self.description.set_label("");
        self.description.set_visible(false);
        self.launch_info.set_label("");
        self.last_info.set_label("");
        self.added_info.set_label("");
        self.status.set_visible(false);
        self.status_visible.set(false);
        self.last_status.set(None);
        stop_animation(&self.status_fade);
        self.status.set_opacity(1.0);
        self.cover.set_paintable(None::<&gtk::gdk::Texture>);
        self.cover.set_file(None::<&gio::File>);
        self.cover_placeholder.set_visible(true);
        self.cover_view.set_visible(false);
        self.logo.set_logo(None, true);
    }
}

/// Muted key plus readable value, wrapped as one FlowBox child.
fn info_item(key: Option<&str>, value: &gtk::Label) -> gtk::Box {
    let item = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .halign(gtk::Align::Start)
        .build();
    if let Some(key) = key {
        let label = gtk::Label::builder()
            .label(key)
            .css_classes(["bp-detail-info-key"])
            .build();
        item.append(&label);
    }
    value.add_css_class("bp-detail-info-value");
    item.append(value);
    item
}

fn info_value() -> gtk::Label {
    gtk::Label::builder()
        .label("")
        .xalign(0.0)
        .halign(gtk::Align::Start)
        .build()
}

fn secondary_button(label: &str, icon: &str) -> gtk::Button {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(7)
        .build();
    let image = gtk::Image::builder().icon_name(icon).pixel_size(18).build();
    let text = gtk::Label::builder().label(label).build();
    content.append(&image);
    content.append(&text);
    let button = gtk::Button::builder()
        .child(&content)
        .css_classes(["bp-secondary-button"])
        .build();
    button.set_size_request(-1, HERO_SECONDARY_HEIGHT);
    button
}

fn badge() -> gtk::Label {
    let label = gtk::Label::builder()
        .label("")
        .xalign(0.5)
        .css_classes(["bp-badge"])
        .build();
    label.set_size_request(-1, HERO_CHIP_HEIGHT);
    label
}
