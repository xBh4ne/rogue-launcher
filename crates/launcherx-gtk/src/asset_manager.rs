// SPDX-License-Identifier: GPL-3.0-or-later

//! Asset manager for one game: desktop cover, Big Picture logo/icon/hero.
//!
//! Everything is local-first: the current files are shown immediately, while
//! provider artwork is fetched and previewed in the background. A custom cover
//! is centre-cropped to 2:3, written atomically and registered in the same
//! caches the rest of the UI reads.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use adw::prelude::*;

use launcherx_core::artwork::{ArtworkCache, ArtworkEntry, ArtworkPaths};
use launcherx_core::cover_search::{MATCH_THRESHOLD, match_score, search_variants};
use launcherx_core::covers;
use launcherx_core::fsutil::write_atomic;
use launcherx_core::i18n::{self, Lang};
use launcherx_core::model::Game;
use launcherx_core::providers::{self, ProviderKind};
use launcherx_core::settings::CoverType;
use launcherx_core::sgdb::{AssetKind, AssetSource, GridType, SgdbClient};
use launcherx_core::util::slugify;

use crate::animated;
use crate::app::Ui;
use crate::cursors;
use crate::dialogs;
use crate::thumbs;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    CoverStatic,
    CoverAnimated,
    Logo,
    Icon,
    Hero,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoverSource {
    Online,
    Local,
}

/// One animation size for every cover preview in the manager. A single size
/// keeps the preview animation cache reusable and stops the per-size prune from
/// evicting the current preview when a grid tile decodes.
const PREVIEW_ANIM_SIZE: (i32, i32) = (168, 252);

/// Tallest the manager's scrolling page may become before it scrolls.
const MANAGER_MAX_CONTENT_HEIGHT: i32 = 760;

impl Slot {
    fn is_cover(self) -> bool {
        matches!(self, Self::CoverStatic | Self::CoverAnimated)
    }

    fn grid_type(self) -> GridType {
        match self {
            Self::CoverAnimated => GridType::Animated,
            _ => GridType::Static,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::CoverStatic => "cover-static",
            Self::CoverAnimated => "cover-animated",
            Self::Logo => "logo",
            Self::Icon => "icon",
            Self::Hero => "hero",
        }
    }

    fn preview_size(self) -> (i32, i32) {
        match self {
            Self::CoverStatic | Self::CoverAnimated => (168, 252),
            Self::Logo => (280, 105),
            Self::Icon => (140, 140),
            Self::Hero => (430, 242),
        }
    }

    fn thumb_size(self) -> (i32, i32) {
        match self {
            Self::CoverStatic | Self::CoverAnimated => (112, 168),
            Self::Logo => (200, 75),
            Self::Icon => (96, 96),
            Self::Hero => (430, 242),
        }
    }
}

fn cover_slot(kind: GridType) -> Slot {
    match kind {
        GridType::Static => Slot::CoverStatic,
        GridType::Animated => Slot::CoverAnimated,
    }
}

#[derive(Clone)]
struct Candidate {
    url: String,
    preview: String,
    provider: String,
    detail: String,
    key: String,
}

#[derive(Default)]
struct ManagerData {
    covers_static: Vec<Candidate>,
    covers_animated: Vec<Candidate>,
    logos: Vec<Candidate>,
    icons: Vec<Candidate>,
    heroes: Vec<Candidate>,
}

impl ManagerData {
    fn for_slot(&self, slot: Slot) -> &[Candidate] {
        match slot {
            Slot::CoverStatic => &self.covers_static,
            Slot::CoverAnimated => &self.covers_animated,
            Slot::Logo => &self.logos,
            Slot::Icon => &self.icons,
            Slot::Hero => &self.heroes,
        }
    }
}

enum Message {
    Data(ManagerData),
    Preview {
        key: String,
        path: PathBuf,
    },
    Animated {
        key: String,
        source: PathBuf,
        width: i32,
        height: i32,
    },
    Applied {
        slot: Slot,
        result: Result<Applied, String>,
        local: bool,
    },
}

enum Applied {
    Cover(PathBuf),
    Asset(ArtworkPaths),
}

struct CoverWidgets {
    root: gtk::Box,
    static_button: gtk::Button,
    animated_button: gtk::Button,
    static_picture: gtk::Picture,
    static_placeholder: gtk::Image,
    animated_picture: gtk::Picture,
    animated_placeholder: gtk::Image,
    settings_title: gtk::Label,
    selected_label: gtk::Label,
    grid: gtk::FlowBox,
    status: gtk::Label,
    preference: adw::ComboRow,
    custom: gtk::Button,
    remove: gtk::Button,
    source_switch: adw::ToggleGroup,
    cache_clear: gtk::Button,
    selected: Cell<GridType>,
    source: Cell<CoverSource>,
}

struct AssetWidgets {
    root: gtk::Box,
    picture: gtk::Picture,
    placeholder: gtk::Image,
    label: gtk::Label,
    grid: gtk::FlowBox,
    status: gtk::Label,
    remove: gtk::Button,
}

struct ManagerShell {
    scroller: gtk::ScrolledWindow,
    toolbar: adw::ToolbarView,
    stack: gtk::Stack,
    dialog: glib::WeakRef<adw::Dialog>,
}

struct View {
    ui: Rc<Ui>,
    game_id: String,
    dirs: launcherx_core::paths::AppDirs,
    lang: Lang,
    tx: Sender<Message>,
    scroller: gtk::ScrolledWindow,
    toolbar: adw::ToolbarView,
    stack: gtk::Stack,
    dialog: glib::WeakRef<adw::Dialog>,
    fit_pending: Cell<bool>,
    cover: CoverWidgets,
    logo: AssetWidgets,
    icon: AssetWidgets,
    hero: AssetWidgets,
    previews: RefCell<HashMap<String, gtk::Picture>>,
    data: RefCell<Option<Rc<ManagerData>>>,
}

pub fn open(ui: Rc<Ui>, game_id: &str, parent: &impl IsA<gtk::Widget>) {
    let (game, dirs, lang) = {
        let state = ui.state.borrow();
        let Some(game) = state.library.game(game_id).cloned() else {
            return;
        };
        (
            game,
            state.dirs.clone(),
            i18n::resolve(state.settings.language.as_deref()),
        )
    };
    ui.pause_animations();

    let dialog = adw::Dialog::builder()
        .title(i18n::tr(lang, "cover_manager"))
        .content_width(980)
        .build();
    let header = adw::HeaderBar::new();
    let header_title = adw::WindowTitle::new(i18n::tr(lang, "cover_manager"), &game.name);
    header.set_title_widget(Some(&header_title));
    let toolbar = adw::ToolbarView::builder().build();
    toolbar.add_top_bar(&header);

    let section_switch = adw::ToggleGroup::new();
    let cover_toggle = adw::Toggle::builder()
        .label(i18n::tr(lang, "desktop_cover"))
        .name("cover")
        .build();
    let icon_toggle = adw::Toggle::builder()
        .label(i18n::tr(lang, "square_icon"))
        .name("icon")
        .build();
    let title_toggle = adw::Toggle::builder()
        .label(i18n::tr(lang, "title_logo"))
        .name("logo")
        .build();
    let background_toggle = adw::Toggle::builder()
        .label(i18n::tr(lang, "background_art"))
        .name("background")
        .build();
    section_switch.add(cover_toggle);
    section_switch.add(icon_toggle);
    section_switch.add(title_toggle);
    section_switch.add(background_toggle);
    section_switch.set_active_name(Some("cover"));

    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(180)
        .vhomogeneous(false)
        .vexpand(true)
        .build();
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .propagate_natural_height(false)
        .vexpand(false)
        .child(&stack)
        .build();
    scrolled.set_has_frame(false);
    let switch_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .halign(gtk::Align::Center)
        .build();
    switch_row.append(&section_switch);
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(16)
        .margin_bottom(20)
        .margin_start(20)
        .margin_end(20)
        .build();
    content.append(&switch_row);
    content.append(&scrolled);
    toolbar.set_content(Some(&content));
    dialog.set_child(Some(&toolbar));

    let (tx, rx) = channel::<Message>();
    let view = View::build(
        ui.clone(),
        game.clone(),
        dirs.clone(),
        lang,
        tx.clone(),
        ManagerShell {
            scroller: scrolled.clone(),
            toolbar: toolbar.clone(),
            stack: stack.clone(),
            dialog: dialog.downgrade(),
        },
    );
    stack.add_named(&view.cover_card(), Some("cover"));
    stack.add_named(&view.asset_card(Slot::Icon), Some("icon"));
    stack.add_named(&view.asset_card(Slot::Logo), Some("logo"));
    stack.add_named(&view.asset_card(Slot::Hero), Some("background"));
    {
        let stack = stack.clone();
        let scroller = scrolled.clone();
        section_switch.connect_active_name_notify(move |group| {
            let Some(name) = group.active_name() else {
                return;
            };
            stack.set_visible_child_name(&name);
            scroller.vadjustment().set_value(0.0);
        });
    }
    view.connect_actions();
    {
        let this = Rc::downgrade(&view);
        stack.connect_visible_child_name_notify(move |_| {
            if let Some(view) = this.upgrade() {
                view.request_fit();
            }
        });
    }
    view.refresh_all();
    view.fill_grids(None);
    let configs = ui.state.borrow().settings.providers.clone();
    spawn_load(game, configs, tx);

    let dialog_weak = dialog.downgrade();
    let view_poll = view.clone();
    let rx = Rc::new(RefCell::new(rx));
    glib::timeout_add_local(Duration::from_millis(50), move || {
        if dialog_weak.upgrade().is_none() {
            return glib::ControlFlow::Break;
        }
        let messages: Vec<Message> = {
            let rx = rx.borrow();
            let mut messages = Vec::new();
            while let Ok(message) = rx.try_recv() {
                messages.push(message);
            }
            messages
        };
        for message in messages {
            view_poll.apply(message);
        }
        glib::ControlFlow::Continue
    });

    let ui_closed = ui.clone();
    dialog.connect_closed(move |_| {
        ui_closed.stop_preview_animations_with_prefix("asset-preview:");
        ui_closed.resume_animations();
    });
    cursors::apply_on_map(&dialog);
    dialog.present(Some(parent));
    view.request_fit();
    // The sheet may open before the main window has its final size (the
    // startup picker opens almost immediately). Re-fit while the window and
    // dialog animations settle, then stop.
    {
        let this = view.clone();
        let live = dialog.downgrade();
        let mut remaining = 20;
        glib::timeout_add_local(Duration::from_millis(100), move || {
            if live.upgrade().is_none() {
                return glib::ControlFlow::Break;
            }
            this.request_fit();
            remaining -= 1;
            if remaining == 0 {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }
    let adjustment = scrolled.vadjustment();
    adjustment.set_value(0.0);
    let scrolled_top = scrolled.clone();
    glib::timeout_add_local_once(Duration::from_millis(80), move || {
        scrolled_top.vadjustment().set_value(0.0);
    });
}

impl View {
    fn build(
        ui: Rc<Ui>,
        game: Game,
        dirs: launcherx_core::paths::AppDirs,
        lang: Lang,
        tx: Sender<Message>,
        shell: ManagerShell,
    ) -> Rc<Self> {
        let ManagerShell {
            scroller,
            toolbar,
            stack,
            dialog,
        } = shell;
        let cover = build_cover_card(&game, lang);
        let logo = build_asset_card(lang, Slot::Logo);
        let icon = build_asset_card(lang, Slot::Icon);
        let hero = build_asset_card(lang, Slot::Hero);
        let initial_kind = game
            .desktop_cover_type(ui.state.borrow().settings.cover_type)
            .grid_type();
        let view = Rc::new(Self {
            ui,
            game_id: game.id,
            dirs,
            lang,
            tx,
            scroller,
            toolbar,
            stack,
            dialog,
            fit_pending: Cell::new(false),
            cover,
            logo,
            icon,
            hero,
            previews: RefCell::new(HashMap::new()),
            data: RefCell::new(None),
        });
        view.cover.selected.set(initial_kind);
        view.update_cover_selection();
        view
    }

    /// Sizes the dialog sheet to the active page. The manager used to have a
    /// fixed height, so pages with a short grid left a tall empty scroller.
    fn request_fit(self: &Rc<Self>) {
        if self.fit_pending.replace(true) {
            return;
        }
        let this = self.clone();
        glib::timeout_add_local_once(Duration::from_millis(16), move || {
            this.fit_pending.set(false);
            this.fit_height();
        });
    }

    fn fit_height(self: &Rc<Self>) {
        let Some(dialog) = self.dialog.upgrade() else {
            return;
        };
        let width = self.stack.width();
        if width <= 0 {
            return;
        }
        let (_, natural, _, _) = self.stack.measure(gtk::Orientation::Vertical, width);
        let available = if dialog.height() > 0 {
            (dialog.height() - 150).clamp(240, MANAGER_MAX_CONTENT_HEIGHT)
        } else {
            MANAGER_MAX_CONTENT_HEIGHT
        };
        let target = natural.clamp(0, available);
        if self.scroller.min_content_height() != target {
            self.scroller.set_min_content_height(target);
        }
        let toolbar_width = self.toolbar.width().max(width);
        let (_, sheet, _, _) = self
            .toolbar
            .measure(gtk::Orientation::Vertical, toolbar_width);
        if sheet > 0 && dialog.content_height() != sheet {
            dialog.set_content_height(sheet);
        }
    }

    fn cover_card(&self) -> gtk::Widget {
        self.cover.root.clone().upcast()
    }

    fn asset_card(&self, slot: Slot) -> gtk::Widget {
        match slot {
            Slot::Logo => self.logo.root.clone().upcast(),
            Slot::Icon => self.icon.root.clone().upcast(),
            Slot::Hero => self.hero.root.clone().upcast(),
            _ => unreachable!(),
        }
    }

    fn connect_actions(self: &Rc<Self>) {
        // The two current cover cards select which kind the grid below edits.
        let this = self.clone();
        self.cover.static_button.connect_clicked(move |_| {
            this.select_cover_kind(GridType::Static);
        });
        let this = self.clone();
        self.cover.animated_button.connect_clicked(move |_| {
            this.select_cover_kind(GridType::Animated);
        });

        // Per-game desktop cover preference. This never changes which current
        // cover is selected for editing; it only controls the desktop grid.
        let this = self.clone();
        self.cover
            .preference
            .connect_notify_local(Some("selected"), move |row, _| {
                let pref = match row.selected() {
                    1 => Some(CoverType::Static),
                    2 => Some(CoverType::Animated),
                    _ => None,
                };
                {
                    let mut state = this.ui.state.borrow_mut();
                    if let Some(game) = state.library.game_mut(&this.game_id) {
                        game.cover_type = pref;
                    } else {
                        return;
                    }
                }
                this.ui.schedule_save_library();
                this.ui.reload_cover_tile(&this.game_id);
            });

        // Cover actions.
        let this = self.clone();
        self.cover.remove.connect_clicked(move |_| {
            this.remove_cover_kind(this.cover.selected.get());
        });
        let this = self.clone();
        let ui = self.ui.clone();
        let lang = self.lang;
        self.cover.custom.connect_clicked(move |_| {
            let this = this.clone();
            dialogs::image_chooser(ui.clone(), i18n::tr(lang, "custom_image"), move |path| {
                this.apply_custom(Slot::CoverStatic, path);
            });
        });
        let this = self.clone();
        self.cover
            .source_switch
            .connect_active_name_notify(move |group| {
                let Some(name) = group.active_name() else {
                    return;
                };
                let source = if name.as_str() == "local" {
                    CoverSource::Local
                } else {
                    CoverSource::Online
                };
                if this.cover.source.get() == source {
                    return;
                }
                this.cover.source.set(source);
                this.update_cover_source_ui();
                this.refresh_cover_grid();
                this.scroller.vadjustment().set_value(0.0);
            });
        let this = self.clone();
        self.cover
            .cache_clear
            .connect_clicked(move |_| this.confirm_clear_local_covers());

        // Asset actions.
        for (slot, widgets) in [
            (Slot::Logo, &self.logo),
            (Slot::Icon, &self.icon),
            (Slot::Hero, &self.hero),
        ] {
            let this = self.clone();
            widgets.remove.connect_clicked(move |_| {
                this.remove_slot(slot);
            });
        }
    }

    fn apply(self: &Rc<Self>, message: Message) {
        match message {
            Message::Data(data) => {
                let data = Rc::new(data);
                *self.data.borrow_mut() = Some(data.clone());
                self.rebuild_grids(&data);
            }
            Message::Preview { key, path } => {
                if let Some(picture) = self.previews.borrow().get(&key) {
                    picture.set_file(Some(&gio::File::for_path(path)));
                }
            }
            Message::Animated {
                key,
                source,
                width,
                height,
            } => {
                if key.starts_with("cover-animated:")
                    && self.cover.selected.get() != GridType::Animated
                {
                    return;
                }
                if let Some(picture) = self.previews.borrow().get(&key).cloned() {
                    self.ui.start_preview_animation(
                        preview_animation_key(&key),
                        picture,
                        source,
                        width,
                        height,
                    );
                }
            }
            Message::Applied {
                slot,
                result,
                local,
            } => match result {
                Ok(Applied::Cover(path)) => {
                    if local {
                        self.cover.source.set(CoverSource::Local);
                        self.cover.source_switch.set_active_name(Some("local"));
                    }
                    self.register_cover(path);
                    self.set_slot_status(slot, "");
                    self.refresh_cover_cards();
                    if local && self.cover.selected.get() == GridType::Static {
                        self.fill_local_covers();
                    }
                }
                Ok(Applied::Asset(paths)) => {
                    self.ui.apply_artwork_paths(&self.game_id, paths);
                    self.set_slot_status(slot, "");
                    self.refresh_asset(slot);
                }
                Err(error) => {
                    tracing::warn!("asset manager: {error}");
                    self.set_slot_status(slot, i18n::tr(self.lang, "apply_asset_failed"));
                    self.ui.status_service.notify(
                        crate::status::StatusLevel::Error,
                        i18n::tr(self.lang, "apply_asset_failed"),
                    );
                }
            },
        }
    }

    fn rebuild_grids(self: &Rc<Self>, data: &Rc<ManagerData>) {
        let adjustment = self.scroller.vadjustment();
        let value = adjustment.value();
        self.fill_grids(Some(data));
        glib::timeout_add_local_once(Duration::from_millis(50), move || {
            adjustment.set_value(value);
        });
    }

    fn fill_grids(self: &Rc<Self>, data: Option<&ManagerData>) {
        for slot in [Slot::Logo, Slot::Icon, Slot::Hero] {
            self.fill_slot(slot, data);
        }
        self.fill_slot(cover_slot(self.cover.selected.get()), data);
    }

    fn fill_slot(self: &Rc<Self>, slot: Slot, data: Option<&ManagerData>) {
        if slot == Slot::CoverStatic && self.cover.source.get() == CoverSource::Local {
            self.fill_local_covers();
            return;
        }
        let Some(widgets) = self.widgets(slot) else {
            return;
        };
        self.ui
            .stop_preview_animations_with_prefix(&format!("asset-preview:{}:", slot.key()));
        self.previews
            .borrow_mut()
            .retain(|key, _| !key.starts_with("cover-local:"));
        widgets.clear();
        let Some(data) = data else {
            widgets
                .status
                .set_label(i18n::tr(self.lang, "asset_loading"));
            self.request_fit();
            return;
        };
        let candidates = data.for_slot(slot);
        widgets.status.set_label(if candidates.is_empty() {
            i18n::tr(self.lang, "asset_no_results")
        } else {
            ""
        });
        for candidate in candidates {
            self.build_candidate(slot, candidate);
        }
        if !candidates.is_empty() {
            let (width, height) = slot.thumb_size();
            let remote = candidates
                .iter()
                .map(|candidate| {
                    (
                        candidate.key.clone(),
                        candidate.preview.clone(),
                        candidate.url.clone(),
                    )
                })
                .collect();
            spawn_previews(
                self.dirs.clone(),
                remote,
                width as u32,
                height as u32,
                slot == Slot::CoverAnimated,
                self.tx.clone(),
            );
        }
        self.request_fit();
    }

    fn build_candidate(self: &Rc<Self>, slot: Slot, candidate: &Candidate) {
        let tooltip = if candidate.detail.is_empty() {
            candidate.provider.clone()
        } else {
            format!("{} · {}", candidate.provider, candidate.detail)
        };
        let button = self.build_tile(slot, candidate.key.clone(), &candidate.provider, tooltip);
        let this = self.clone();
        let candidate = candidate.clone();
        button.connect_clicked(move |_| {
            this.apply_candidate(slot, candidate.clone());
        });
    }

    fn build_tile(
        self: &Rc<Self>,
        slot: Slot,
        key: String,
        label: &str,
        tooltip: String,
    ) -> gtk::Button {
        let grid = self.grid(slot).expect("asset manager slot has a grid");
        let wide = slot == Slot::Hero;
        let (w, h) = slot.thumb_size();
        let placeholder = gtk::Image::from_icon_name("image-x-generic-symbolic");
        placeholder.set_pixel_size(28);
        placeholder.add_css_class("dim-label");
        let picture = gtk::Picture::builder()
            .content_fit(if slot == Slot::Logo {
                gtk::ContentFit::Contain
            } else {
                gtk::ContentFit::Cover
            })
            .css_classes(["asset-thumb"])
            .build();
        let overlay = picture_overlay(&picture, &placeholder, (!wide).then_some(w), h);
        let media: gtk::Widget = if wide {
            // Heroes are the only candidates kept on two full-width columns:
            // the picture fills the card width so there is no dead space.
            overlay.set_hexpand(true);
            overlay.upcast()
        } else {
            overlay.upcast()
        };
        self.previews.borrow_mut().insert(key, picture);
        let button = gtk::Button::builder()
            .child(&media)
            .hexpand(wide)
            .halign(if wide {
                gtk::Align::Fill
            } else {
                gtk::Align::Start
            })
            .css_classes(["flat", "asset-tile"])
            .can_focus(false)
            .tooltip_text(tooltip)
            .build();
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .halign(if wide {
                gtk::Align::Fill
            } else {
                gtk::Align::Start
            })
            .build();
        card.append(&button);
        let label = gtk::Label::builder()
            .label(label)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build();
        card.append(&label);
        grid.insert(&card, -1);
        button
    }

    fn widgets(&self, slot: Slot) -> Option<GridWidgets> {
        let (grid, status) = match slot {
            Slot::CoverStatic | Slot::CoverAnimated => (&self.cover.grid, &self.cover.status),
            Slot::Logo => (&self.logo.grid, &self.logo.status),
            Slot::Icon => (&self.icon.grid, &self.icon.status),
            Slot::Hero => (&self.hero.grid, &self.hero.status),
        };
        Some(GridWidgets {
            grid: grid.clone(),
            status: status.clone(),
        })
    }

    fn grid(&self, slot: Slot) -> Option<gtk::FlowBox> {
        self.widgets(slot).map(|widgets| widgets.grid)
    }

    fn apply_candidate(self: &Rc<Self>, slot: Slot, candidate: Candidate) {
        let Some(game) = self.game() else {
            return;
        };
        self.set_slot_status(slot, i18n::tr(self.lang, "asset_applying"));
        let tx = self.tx.clone();
        let dirs = self.dirs.clone();
        std::thread::spawn(move || {
            let bytes = match covers::cached_thumbnail(&dirs, &candidate.url) {
                Some(path) => std::fs::read(&path).map_err(|error| error.to_string()),
                None => fetch_image(&candidate.url),
            };
            let result = bytes.and_then(|bytes| {
                if slot.is_cover() {
                    apply_cover_bytes(&dirs, &game, slot.grid_type(), &candidate.url, bytes)
                        .map(Applied::Cover)
                } else {
                    apply_asset_bytes(&dirs, &game, slot, bytes).map(Applied::Asset)
                }
            });
            let _ = tx.send(Message::Applied {
                slot,
                result,
                local: false,
            });
        });
    }

    fn apply_custom(self: &Rc<Self>, slot: Slot, path: PathBuf) {
        let Some(game) = self.game() else {
            return;
        };
        self.set_slot_status(slot, i18n::tr(self.lang, "asset_applying"));
        let tx = self.tx.clone();
        let dirs = self.dirs.clone();
        std::thread::spawn(move || {
            let result = std::fs::read(&path)
                .map_err(|error| error.to_string())
                .and_then(|bytes| {
                    if slot.is_cover() {
                        let cropped = crop_bytes(&bytes, 2.0 / 3.0)?;
                        if let Err(error) = covers::store_custom_cover(&dirs, &game.id, &cropped) {
                            tracing::warn!("custom cover cache: {error}");
                        }
                        covers::save_cover(
                            &dirs.covers_dir(),
                            &game.id,
                            GridType::Static,
                            "local-cache",
                            "image/png",
                            &cropped,
                        )
                        .map_err(|error| error.to_string())
                        .map(Applied::Cover)
                    } else {
                        apply_asset_bytes(&dirs, &game, slot, bytes).map(Applied::Asset)
                    }
                });
            let _ = tx.send(Message::Applied {
                slot,
                result,
                local: true,
            });
        });
    }

    fn set_slot_status(&self, slot: Slot, text: &str) {
        if let Some(widgets) = self.widgets(slot) {
            widgets.status.set_label(text);
        }
    }

    fn remove_slot(self: &Rc<Self>, slot: Slot) {
        if slot.is_cover() {
            self.remove_cover_kind(slot.grid_type());
        } else {
            let paths = clear_asset(&self.dirs, &self.game_id, slot);
            if let Some(paths) = paths {
                self.ui.apply_artwork_paths(&self.game_id, paths);
            }
            self.set_slot_status(slot, "");
            self.refresh_asset(slot);
        }
    }

    fn remove_cover_kind(self: &Rc<Self>, kind: GridType) {
        let Some(game) = self.game() else {
            return;
        };
        let other = match kind {
            GridType::Static => GridType::Animated,
            GridType::Animated => GridType::Static,
        };
        covers::remove_kind(&self.dirs, &self.game_id, kind);
        let other_path = current_cover(&self.dirs, &game, other);
        {
            let mut state = self.ui.state.borrow_mut();
            if let Some(game) = state.library.game_mut(&self.game_id)
                && game.cover.as_ref().is_some_and(|path| !path.is_file())
            {
                game.cover = None;
            }
        }
        self.ui.schedule_save_library();
        if other_path.is_none() {
            let sources_file = launcherx_core::cover_sources::sources_file(&self.dirs);
            let mut sources = launcherx_core::cover_sources::CoverSources::open(&sources_file);
            sources.remove(&self.game_id);
            let _ = sources.save();
        }
        self.ui.forget_cover_paths(&self.game_id);
        if let Some(path) = other_path {
            self.ui.register_cover_path(&path);
        }
        self.ui.reload_cover_tile(&self.game_id);
        self.refresh_editor_cover_row();
        self.refresh_cover_cards();
    }

    fn register_cover(&self, path: PathBuf) {
        {
            let mut state = self.ui.state.borrow_mut();
            let Some(game) = state.library.game_mut(&self.game_id) else {
                return;
            };
            game.cover = Some(path.clone());
        }
        self.ui.schedule_save_library();
        self.ui.register_cover_path(&path);
        {
            let dirs = self.dirs.clone();
            let game_id = self.game_id.clone();
            let cover = path.clone();
            std::thread::spawn(move || {
                launcherx_core::cover_sources::record_manual(&dirs, &game_id, &cover);
            });
        }
        self.ui.reload_cover_tile(&self.game_id);
        self.refresh_editor_cover_row();
        self.refresh_cover_cards();
    }

    fn select_cover_kind(self: &Rc<Self>, kind: GridType) {
        if self.cover.selected.get() == kind {
            return;
        }
        let previous = cover_slot(self.cover.selected.get());
        self.cover.selected.set(kind);
        self.ui
            .stop_preview_animations_with_prefix(&format!("asset-preview:{}:", previous.key()));
        self.update_cover_selection();
        self.refresh_cover_grid();
        self.scroller.vadjustment().set_value(0.0);
    }

    fn refresh_cover_grid(self: &Rc<Self>) {
        let data = self.data.borrow().clone();
        self.fill_slot(cover_slot(self.cover.selected.get()), data.as_deref());
    }

    fn update_cover_source_ui(&self) {
        let static_selected = self.cover.selected.get() == GridType::Static;
        let local = static_selected && self.cover.source.get() == CoverSource::Local;
        let wanted = match self.cover.source.get() {
            CoverSource::Online => "online",
            CoverSource::Local => "local",
        };
        if self.cover.source_switch.active_name().as_deref() != Some(wanted) {
            self.cover.source_switch.set_active_name(Some(wanted));
        }
        self.cover.source_switch.set_visible(static_selected);
        self.cover.cache_clear.set_visible(local);
        self.cover
            .cache_clear
            .set_sensitive(local && !covers::custom_covers(&self.dirs, &self.game_id).is_empty());
    }

    fn fill_local_covers(self: &Rc<Self>) {
        let Some(widgets) = self.widgets(Slot::CoverStatic) else {
            return;
        };
        self.ui
            .stop_preview_animations_with_prefix("asset-preview:cover-local:");
        self.previews
            .borrow_mut()
            .retain(|key, _| !key.starts_with("cover-local:"));
        widgets.clear();
        let paths = covers::custom_covers(&self.dirs, &self.game_id);
        widgets.status.set_label(if paths.is_empty() {
            i18n::tr(self.lang, "no_local_covers")
        } else {
            ""
        });
        self.cover.cache_clear.set_sensitive(!paths.is_empty());
        if !paths.is_empty() {
            let (width, height) = Slot::CoverStatic.thumb_size();
            let mut previews = Vec::new();
            for path in paths {
                let key = local_cover_key(&path);
                let label = i18n::tr(self.lang, "local_single");
                let button = self.build_tile(Slot::CoverStatic, key.clone(), label, label.into());
                let this = self.clone();
                let click_path = path.clone();
                button.connect_clicked(move |_| this.apply_local_cover(click_path.clone()));
                previews.push((key, path));
            }
            spawn_local_previews(
                self.dirs.clone(),
                previews,
                width as u32,
                height as u32,
                self.tx.clone(),
            );
        }
        self.request_fit();
    }

    fn confirm_clear_local_covers(self: &Rc<Self>) {
        if covers::custom_covers(&self.dirs, &self.game_id).is_empty() {
            return;
        }
        let Some(parent) = self.dialog.upgrade() else {
            return;
        };
        let alert = adw::AlertDialog::builder()
            .heading(i18n::tr(self.lang, "clear_local_cache_title"))
            .body(i18n::tr(self.lang, "clear_local_cache_body"))
            .default_response("cancel")
            .close_response("cancel")
            .build();
        alert.add_responses(&[
            ("cancel", i18n::tr(self.lang, "cancel")),
            ("clear", i18n::tr(self.lang, "clear_local_cache_action")),
        ]);
        alert.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
        let this = self.clone();
        alert.connect_response(None, move |_, response| {
            if response != "clear" {
                return;
            }
            covers::clear_custom_covers(&this.dirs, &this.game_id);
            this.fill_local_covers();
        });
        alert.present(Some(&parent));
    }

    fn apply_local_cover(self: &Rc<Self>, path: PathBuf) {
        let Some(game) = self.game() else {
            return;
        };
        self.set_slot_status(Slot::CoverStatic, i18n::tr(self.lang, "asset_applying"));
        let tx = self.tx.clone();
        let dirs = self.dirs.clone();
        std::thread::spawn(move || {
            let result = std::fs::read(&path)
                .map_err(|error| error.to_string())
                .and_then(|bytes| {
                    covers::save_cover(
                        &dirs.covers_dir(),
                        &game.id,
                        GridType::Static,
                        "local-cache",
                        "image/png",
                        &bytes,
                    )
                    .map_err(|error| error.to_string())
                    .map(Applied::Cover)
                });
            let _ = tx.send(Message::Applied {
                slot: Slot::CoverStatic,
                result,
                local: false,
            });
        });
    }

    fn update_cover_selection(&self) {
        let kind = self.cover.selected.get();
        for (button, selected) in [
            (&self.cover.static_button, kind == GridType::Static),
            (&self.cover.animated_button, kind == GridType::Animated),
        ] {
            if selected {
                button.add_css_class("asset-current-selected");
            } else {
                button.remove_css_class("asset-current-selected");
            }
        }
        let path = self
            .game()
            .and_then(|game| current_cover(&self.dirs, &game, kind));
        self.cover.settings_title.set_label(i18n::tr(
            self.lang,
            match kind {
                GridType::Static => "static_cover",
                GridType::Animated => "animated_cover",
            },
        ));
        self.cover.selected_label.set_label(
            &path
                .as_ref()
                .map(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("")
                        .to_string()
                })
                .unwrap_or_else(|| i18n::tr(self.lang, "no_asset").to_string()),
        );
        match &path {
            Some(path) => {
                self.cover.selected_label.remove_css_class("dim-label");
                self.cover
                    .selected_label
                    .set_tooltip_text(Some(&path.display().to_string()));
            }
            None => {
                self.cover.selected_label.add_css_class("dim-label");
                self.cover.selected_label.set_tooltip_text(None);
            }
        }
        self.cover.remove.set_sensitive(path.is_some());
        self.cover.custom.set_visible(kind == GridType::Static);
        self.update_cover_source_ui();
    }

    fn refresh_editor_cover_row(&self) {
        let Some(row) = self
            .ui
            .editor_cover_rows
            .borrow()
            .get(&self.game_id)
            .and_then(glib::WeakRef::upgrade)
        else {
            return;
        };
        let Some(game) = self.game() else {
            return;
        };
        let path = current_cover(&self.dirs, &game, GridType::Static)
            .or_else(|| current_cover(&self.dirs, &game, GridType::Animated));
        row.set_subtitle(
            &path
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| i18n::tr(self.lang, "none").to_string()),
        );
    }

    fn refresh_all(&self) {
        self.refresh_cover_cards();
        self.refresh_logo();
        self.refresh_icon();
        self.refresh_hero();
    }

    fn refresh_cover_cards(&self) {
        let Some(game) = self.game() else {
            return;
        };
        for (kind, picture, placeholder, key) in [
            (
                GridType::Static,
                &self.cover.static_picture,
                &self.cover.static_placeholder,
                "cover-static:current",
            ),
            (
                GridType::Animated,
                &self.cover.animated_picture,
                &self.cover.animated_placeholder,
                "cover-animated:current",
            ),
        ] {
            let path = current_cover(&self.dirs, &game, kind);
            self.set_current_preview(
                key.to_string(),
                picture,
                placeholder,
                path,
                PREVIEW_ANIM_SIZE,
                true,
            );
        }
        self.update_cover_selection();
    }

    fn refresh_logo(&self) {
        self.refresh_asset(Slot::Logo);
    }

    fn refresh_icon(&self) {
        self.refresh_asset(Slot::Icon);
    }

    fn refresh_hero(&self) {
        self.refresh_asset(Slot::Hero);
    }

    fn refresh_asset(&self, slot: Slot) {
        let Some(widgets) = self.asset_widgets(slot) else {
            return;
        };
        let paths = current_artwork(&self.dirs, &self.game_id);
        let path = match slot {
            Slot::Logo => paths.logo,
            Slot::Icon => paths.icon,
            Slot::Hero => paths.hero,
            _ => None,
        };
        widgets.remove.set_sensitive(path.is_some());
        self.set_current_preview(
            format!("{}:current", slot.key()),
            widgets.picture,
            widgets.placeholder,
            path.clone(),
            slot.preview_size(),
            false,
        );
        widgets.label.set_label(
            &path
                .as_ref()
                .map(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("")
                        .to_string()
                })
                .unwrap_or_else(|| i18n::tr(self.lang, "no_asset").to_string()),
        );
        match &path {
            Some(path) => {
                widgets.label.remove_css_class("dim-label");
                widgets
                    .label
                    .set_tooltip_text(Some(&path.display().to_string()));
            }
            None => {
                widgets.label.add_css_class("dim-label");
                widgets.label.set_tooltip_text(None);
            }
        }
    }

    /// Shows the current file through the static thumbnail cache. The original
    /// is only a fallback for static formats: animated WebP/GIF/APNG files are
    /// animated through the shared frame worker instead.
    fn set_current_preview(
        &self,
        key: String,
        picture: &gtk::Picture,
        placeholder: &gtk::Image,
        path: Option<PathBuf>,
        (width, height): (i32, i32),
        animate: bool,
    ) {
        let animation_key = preview_animation_key(&key);
        let Some(path) = path else {
            self.ui.stop_preview_animation(&animation_key);
            self.previews.borrow_mut().remove(&key);
            picture.set_file(None::<&gio::File>);
            placeholder.set_visible(true);
            return;
        };
        self.previews
            .borrow_mut()
            .insert(key.clone(), picture.clone());
        if animate && animated::is_animated_path(&path) {
            self.ui.start_preview_animation(
                animation_key,
                picture.clone(),
                path.clone(),
                width,
                height,
            );
        } else {
            self.ui.stop_preview_animation(&animation_key);
        }
        // A static first frame always covers the decode delay before the
        // animation starts and the case where the decoder rejects the file.
        let fallback = (!animated::is_animated_path(&path)).then(|| path.clone());
        let dirs = self.dirs.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let thumb = thumbs::ensure_thumbnail(
                &dirs.cover_thumbs_dir(),
                &path,
                width as u32,
                height as u32,
            );
            if let Some(path) = thumb.or(fallback) {
                let _ = tx.send(Message::Preview { key, path });
            }
        });
    }

    fn asset_widgets(&self, slot: Slot) -> Option<AssetWidgetsRef<'_>> {
        match slot {
            Slot::Logo => Some(AssetWidgetsRef {
                picture: &self.logo.picture,
                placeholder: &self.logo.placeholder,
                label: &self.logo.label,
                remove: &self.logo.remove,
            }),
            Slot::Icon => Some(AssetWidgetsRef {
                picture: &self.icon.picture,
                placeholder: &self.icon.placeholder,
                label: &self.icon.label,
                remove: &self.icon.remove,
            }),
            Slot::Hero => Some(AssetWidgetsRef {
                picture: &self.hero.picture,
                placeholder: &self.hero.placeholder,
                label: &self.hero.label,
                remove: &self.hero.remove,
            }),
            _ => None,
        }
    }

    fn game(&self) -> Option<Game> {
        self.ui.state.borrow().library.game(&self.game_id).cloned()
    }
}

struct GridWidgets {
    grid: gtk::FlowBox,
    status: gtk::Label,
}

impl GridWidgets {
    fn clear(&self) {
        while let Some(child) = self.grid.first_child() {
            self.grid.remove(&child);
        }
    }
}

struct AssetWidgetsRef<'a> {
    picture: &'a gtk::Picture,
    placeholder: &'a gtk::Image,
    label: &'a gtk::Label,
    remove: &'a gtk::Button,
}

fn build_cover_card(game: &Game, lang: Lang) -> CoverWidgets {
    let card = card_base();
    let (static_button, static_picture, static_placeholder) = current_cover_card(lang, "static");
    let (animated_button, animated_picture, animated_placeholder) =
        current_cover_card(lang, "animated");
    let settings_title = gtk::Label::builder()
        .label(i18n::tr(lang, "static_cover"))
        .xalign(0.0)
        .css_classes(["asset-settings-title"])
        .build();
    let (file_row, selected_label) = settings_file(lang);
    let actions = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();
    let custom = action_button(
        "document-open-symbolic",
        i18n::tr(lang, "custom_image"),
        "asset-action-secondary",
    );
    let remove = action_button(
        "user-trash-symbolic",
        i18n::tr(lang, "remove"),
        "asset-remove",
    );
    actions.append(&custom);
    actions.append(&remove);
    let preference_model = gtk::StringList::new(&[
        i18n::tr(lang, "use_global_setting"),
        i18n::tr(lang, "static"),
        i18n::tr(lang, "animated"),
    ]);
    let preference = adw::ComboRow::builder()
        .title(i18n::tr(lang, "cover_display"))
        .subtitle(i18n::tr(lang, "cover_display_sub"))
        .model(&preference_model)
        .selected(match game.cover_type {
            Some(CoverType::Static) => 1,
            Some(CoverType::Animated) => 2,
            None => 0,
        })
        .build();
    let preference_group = adw::PreferencesGroup::new();
    preference_group.add(&preference);
    let settings = settings_panel();
    settings.append(&settings_title);
    settings.append(&settings_caption(lang));
    settings.append(&file_row);
    settings.append(&actions);
    settings.append(&preference_group);
    let top = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(14)
        .build();
    top.append(&static_button);
    top.append(&animated_button);
    top.append(&settings);
    card.append(&top);

    let source_switch = adw::ToggleGroup::new();
    let online = adw::Toggle::builder()
        .label(i18n::tr(lang, "online"))
        .name("online")
        .build();
    let local = adw::Toggle::builder()
        .label(i18n::tr(lang, "local_covers"))
        .name("local")
        .build();
    source_switch.add(online);
    source_switch.add(local);
    source_switch.set_active_name(Some("online"));
    let cache_clear = gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text(i18n::tr(lang, "clear_local_cache"))
        .valign(gtk::Align::Center)
        .css_classes(["flat", "asset-cache-clear"])
        .sensitive(false)
        .build();
    let heading = available_heading(lang);
    heading.set_hexpand(true);
    heading.set_valign(gtk::Align::Center);
    let source_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();
    source_row.append(&heading);
    source_row.append(&source_switch);
    source_row.append(&cache_clear);
    let grid = grid_box(7);
    let status = grid_status(lang);
    card.append(&source_row);
    card.append(&grid);
    card.append(&status);
    CoverWidgets {
        root: card,
        static_button,
        animated_button,
        static_picture,
        static_placeholder,
        animated_picture,
        animated_placeholder,
        settings_title,
        selected_label,
        grid,
        status,
        preference,
        custom,
        remove,
        source_switch,
        cache_clear,
        selected: Cell::new(GridType::Static),
        source: Cell::new(CoverSource::Online),
    }
}

fn current_cover_card(lang: Lang, title_key: &str) -> (gtk::Button, gtk::Picture, gtk::Image) {
    let (preview_box, picture, placeholder) =
        preview_box(Slot::CoverStatic.preview_size(), gtk::ContentFit::Cover);
    let label = gtk::Label::builder()
        .label(i18n::tr(lang, title_key))
        .halign(gtk::Align::Center)
        .css_classes(["caption"])
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .build();
    content.append(&preview_box);
    content.append(&label);
    let button = gtk::Button::builder()
        .css_classes(["flat", "asset-current", "asset-current-button"])
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .child(&content)
        .build();
    (button, picture, placeholder)
}

fn build_asset_card(lang: Lang, slot: Slot) -> AssetWidgets {
    let card = card_base();
    let (preview_box, picture, placeholder) = preview_box(
        slot.preview_size(),
        if slot == Slot::Logo {
            gtk::ContentFit::Contain
        } else {
            gtk::ContentFit::Cover
        },
    );
    let current = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .css_classes(["asset-current"])
        .build();
    current.append(&preview_box);
    let (file_row, label) = settings_file(lang);
    let actions = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();
    let remove = action_button(
        "user-trash-symbolic",
        i18n::tr(lang, "remove"),
        "asset-remove",
    );
    actions.append(&remove);
    let title = gtk::Label::builder()
        .label(i18n::tr(
            lang,
            match slot {
                Slot::Logo => "title_logo",
                Slot::Icon => "square_icon",
                Slot::Hero => "background_art",
                _ => "current_file",
            },
        ))
        .xalign(0.0)
        .css_classes(["asset-settings-title"])
        .build();
    let settings = settings_panel();
    settings.append(&title);
    settings.append(&settings_caption(lang));
    settings.append(&file_row);
    settings.append(&actions);
    let top = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(14)
        .build();
    top.append(&current);
    top.append(&settings);
    card.append(&top);
    card.append(&available_heading(lang));
    let grid = grid_box(if slot == Slot::Hero { 2 } else { 7 });
    card.append(&grid);
    let status = grid_status(lang);
    card.append(&status);
    AssetWidgets {
        root: card,
        picture,
        placeholder,
        label,
        grid,
        status,
        remove,
    }
}

fn card_base() -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .css_classes(["asset-card"])
        .build()
}

fn available_heading(lang: Lang) -> gtk::Label {
    gtk::Label::builder()
        .label(i18n::tr(lang, "available_artwork"))
        .xalign(0.0)
        .css_classes(["caption", "dim-label"])
        .build()
}

fn settings_panel() -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .hexpand(true)
        .valign(gtk::Align::Start)
        .css_classes(["asset-settings"])
        .build()
}

fn settings_caption(lang: Lang) -> gtk::Label {
    gtk::Label::builder()
        .label(i18n::tr(lang, "current_file"))
        .xalign(0.0)
        .css_classes(["asset-settings-caption"])
        .build()
}

fn settings_file(lang: Lang) -> (gtk::Box, gtk::Label) {
    let icon = gtk::Image::from_icon_name("image-x-generic-symbolic");
    icon.set_pixel_size(16);
    icon.add_css_class("dim-label");
    let label = gtk::Label::builder()
        .label(i18n::tr(lang, "no_asset"))
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .xalign(0.0)
        .hexpand(true)
        .css_classes(["caption", "dim-label"])
        .build();
    let row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .css_classes(["asset-file"])
        .build();
    row.append(&icon);
    row.append(&label);
    (row, label)
}

fn action_button(icon: &str, text: &str, class: &str) -> gtk::Button {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .build();
    let image = gtk::Image::from_icon_name(icon);
    image.set_pixel_size(16);
    content.append(&image);
    let label = gtk::Label::new(Some(text));
    content.append(&label);
    gtk::Button::builder()
        .child(&content)
        .css_classes(["asset-action", class])
        .build()
}

fn preview_box(size: (i32, i32), fit: gtk::ContentFit) -> (gtk::Box, gtk::Picture, gtk::Image) {
    let placeholder = gtk::Image::from_icon_name("image-x-generic-symbolic");
    placeholder.set_pixel_size(36);
    placeholder.add_css_class("dim-label");
    let picture = gtk::Picture::builder()
        .content_fit(fit)
        .css_classes(["asset-preview"])
        .build();
    let overlay = picture_overlay(&picture, &placeholder, Some(size.0), size.1);
    (overlay_into_box(overlay), picture, placeholder)
}

/// Builds a fixed-viewport picture. The empty frame is the overlay's measured
/// child, so the picture's natural aspect ratio can never resize the card: a
/// wide hero would otherwise ask for a far wider container than its slot.
/// The empty-state icon sits on top and disappears once the picture has a
/// paintable, so it cannot show through transparent logos or icons.
fn picture_overlay(
    picture: &gtk::Picture,
    placeholder: &gtk::Image,
    width: Option<i32>,
    height: i32,
) -> gtk::Overlay {
    let overlay = gtk::Overlay::new();
    let frame = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    match width {
        Some(width) => frame.set_size_request(width, height),
        None => {
            frame.set_height_request(height);
            frame.set_hexpand(true);
        }
    }
    overlay.set_child(Some(&frame));
    picture.set_halign(gtk::Align::Fill);
    picture.set_valign(gtk::Align::Fill);
    picture.set_hexpand(true);
    picture.set_vexpand(true);
    overlay.add_overlay(picture);
    placeholder.set_halign(gtk::Align::Center);
    placeholder.set_valign(gtk::Align::Center);
    overlay.add_overlay(placeholder);
    placeholder.set_visible(picture.paintable().is_none());
    let placeholder = placeholder.clone();
    picture.connect_paintable_notify(move |picture| {
        let visible = picture.paintable().is_none();
        if placeholder.is_visible() != visible {
            placeholder.set_visible(visible);
        }
    });
    overlay
}

fn overlay_into_box(overlay: gtk::Overlay) -> gtk::Box {
    let box_ = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .build();
    box_.append(&overlay);
    box_
}

fn grid_box(max_children: u32) -> gtk::FlowBox {
    gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .max_children_per_line(max_children)
        .column_spacing(10)
        .row_spacing(10)
        .margin_top(2)
        .margin_bottom(2)
        .halign(gtk::Align::Fill)
        .valign(gtk::Align::Start)
        .css_classes(["asset-grid"])
        .build()
}

fn grid_status(lang: Lang) -> gtk::Label {
    gtk::Label::builder()
        .label(i18n::tr(lang, "asset_loading"))
        .xalign(0.0)
        .css_classes(["caption", "dim-label"])
        .build()
}

fn current_cover(
    dirs: &launcherx_core::paths::AppDirs,
    game: &Game,
    kind: GridType,
) -> Option<PathBuf> {
    for extension in ["webp", "gif", "png", "jpg", "jpeg", "avif"] {
        let path = dirs
            .covers_dir()
            .join(covers::cover_file(&game.id, kind, extension));
        if path.is_file() {
            return Some(path);
        }
    }
    game.cover
        .clone()
        .filter(|path| path.is_file())
        .filter(|path| {
            path.to_string_lossy()
                .contains(if kind == GridType::Animated {
                    "-animated."
                } else {
                    "-static."
                })
        })
}

fn current_artwork(dirs: &launcherx_core::paths::AppDirs, game_id: &str) -> ArtworkPaths {
    ArtworkCache::open(dirs.artwork_index_file())
        .get(game_id)
        .map(|entry| entry.paths.existing())
        .unwrap_or_default()
}

fn fetch_image(url: &str) -> Result<Vec<u8>, String> {
    providers::fetch_image(url).map_err(|error| error.to_string())
}

fn apply_cover_bytes(
    dirs: &launcherx_core::paths::AppDirs,
    game: &Game,
    kind: GridType,
    url: &str,
    bytes: Vec<u8>,
) -> Result<PathBuf, String> {
    let bytes = if kind == GridType::Static {
        crop_bytes(&bytes, 2.0 / 3.0)?
    } else {
        bytes
    };
    covers::save_cover(&dirs.covers_dir(), &game.id, kind, url, "image/png", &bytes)
        .map_err(|error| error.to_string())
}

fn apply_asset_bytes(
    dirs: &launcherx_core::paths::AppDirs,
    game: &Game,
    slot: Slot,
    bytes: Vec<u8>,
) -> Result<ArtworkPaths, String> {
    let extension = covers::sniff_image_extension(&bytes).unwrap_or("png");
    let dir = dirs.artwork_dir().join(slugify(&game.id));
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let stem = match slot {
        Slot::Logo => "logo",
        Slot::Icon => "icon",
        Slot::Hero => "hero",
        _ => return Err("not an asset".into()),
    };
    let path = dir.join(format!("{stem}.{extension}"));
    write_atomic(&path, &bytes, false).map_err(|error| error.to_string())?;
    for other in ["png", "jpg", "jpeg", "webp", "avif", "gif"] {
        let previous = dir.join(format!("{stem}.{other}"));
        if previous != path {
            let _ = std::fs::remove_file(previous);
        }
    }
    let now = launcherx_core::util::now_unix();
    let mut cache = ArtworkCache::open(dirs.artwork_index_file());
    let mut entry = cache.get(&game.id).cloned().unwrap_or(ArtworkEntry {
        sgdb_id: None,
        checked_at: now,
        paths: ArtworkPaths::default(),
        failed: false,
    });
    match slot {
        Slot::Logo => entry.paths.logo = Some(path),
        Slot::Icon => entry.paths.icon = Some(path),
        Slot::Hero => entry.paths.hero = Some(path),
        _ => {}
    }
    entry.checked_at = now;
    entry.failed = false;
    cache.set(&game.id, entry);
    cache.save().map_err(|error| error.to_string())?;
    Ok(current_artwork(dirs, &game.id))
}

fn clear_asset(
    dirs: &launcherx_core::paths::AppDirs,
    game_id: &str,
    slot: Slot,
) -> Option<ArtworkPaths> {
    let now = launcherx_core::util::now_unix();
    let mut cache = ArtworkCache::open(dirs.artwork_index_file());
    let mut entry = cache.get(game_id).cloned()?;
    let removed = match slot {
        Slot::Logo => entry.paths.logo.take(),
        Slot::Icon => entry.paths.icon.take(),
        Slot::Hero => entry.paths.hero.take(),
        _ => return None,
    };
    if let Some(path) = removed {
        let _ = std::fs::remove_file(path);
    }
    entry.checked_at = now;
    entry.failed = false;
    cache.set(game_id, entry);
    if cache.save().is_err() {
        return None;
    }
    Some(current_artwork(dirs, game_id))
}

fn crop_bytes(bytes: &[u8], aspect: f32) -> Result<Vec<u8>, String> {
    let image = image::load_from_memory(bytes).map_err(|error| error.to_string())?;
    let (width, height) = (image.width(), image.height());
    if width == 0 || height == 0 {
        return Err("empty image".into());
    }
    let (crop_w, crop_h) = if width as f32 / height as f32 > aspect {
        (((height as f32 * aspect).round() as u32).min(width), height)
    } else {
        (width, ((width as f32 / aspect).round() as u32).min(height))
    };
    let x = (width - crop_w) / 2;
    let y = (height - crop_h) / 2;
    let cropped = image::imageops::crop_imm(&image, x, y, crop_w, crop_h).to_image();
    let mut output = std::io::Cursor::new(Vec::new());
    cropped
        .write_to(&mut output, image::ImageFormat::Png)
        .map_err(|error| error.to_string())?;
    Ok(output.into_inner())
}

fn spawn_load(
    game: Game,
    configs: Vec<launcherx_core::providers::ProviderConfig>,
    tx: Sender<Message>,
) {
    std::thread::spawn(move || {
        let mut data = ManagerData::default();
        let sgdb_config = configs
            .iter()
            .find(|config| {
                config.kind == ProviderKind::SteamGridDb
                    && config.enabled
                    && config.has_credentials()
            })
            .cloned();
        let steam_enabled = configs
            .iter()
            .any(|config| config.kind == ProviderKind::Steam && config.enabled);
        if let Some(config) = sgdb_config {
            let client = SgdbClient::new(config.api_key.trim());
            if let Some(id) = best_sgdb_id(&client, &game) {
                if let Ok(grids) = client.grids(id, GridType::Static) {
                    data.covers_static
                        .extend(grids.into_iter().take(14).map(|grid| Candidate {
                            preview: grid_thumb(&grid),
                            key: format!("cover-static:{}", grid.url),
                            provider: "SteamGridDB".to_string(),
                            detail: format!("{}×{}", grid.width, grid.height),
                            url: grid.url,
                        }));
                }
                if let Ok(grids) = client.grids(id, GridType::Animated) {
                    data.covers_animated.extend(
                        grids
                            .into_iter()
                            .filter(|grid| animation_url(&grid.url))
                            .take(14)
                            .map(|grid| Candidate {
                                // The full file is required to animate the
                                // preview; SGDB's `thumb` is usually a WebM
                                // video that GtkPicture cannot render.
                                preview: grid.url.clone(),
                                key: format!("cover-animated:{}", grid.url),
                                provider: "SteamGridDB".to_string(),
                                detail: format!("{}×{}", grid.width, grid.height),
                                url: grid.url,
                            }),
                    );
                }
                for kind in [AssetKind::Logo, AssetKind::Icon, AssetKind::Hero] {
                    if let Ok(assets) = client.assets(kind, &AssetSource::Game(id)) {
                        let candidates: Vec<Candidate> = assets
                            .into_iter()
                            .take(14)
                            .map(|asset| Candidate {
                                preview: if asset.thumb.is_empty() {
                                    asset.url.clone()
                                } else {
                                    asset.thumb.clone()
                                },
                                key: format!("{}:{}", asset_key(kind), asset.url),
                                provider: "SteamGridDB".to_string(),
                                detail: format!("{}×{}", asset.width, asset.height),
                                url: asset.url,
                            })
                            .collect();
                        match kind {
                            AssetKind::Logo => data.logos.extend(candidates),
                            AssetKind::Icon => data.icons.extend(candidates),
                            AssetKind::Hero => data.heroes.extend(candidates),
                        }
                    }
                }
            }
        }
        if steam_enabled && let Ok(assets) = providers::steam_assets(&game) {
            if let Some(url) = assets.cover {
                data.covers_static.push(Candidate {
                    preview: url.clone(),
                    key: format!("cover-static:{url}"),
                    provider: "Steam".to_string(),
                    detail: String::new(),
                    url,
                });
            }
            if let Some(url) = assets.logo {
                data.logos.push(Candidate {
                    preview: url.clone(),
                    key: format!("logos:{url}"),
                    provider: "Steam".to_string(),
                    detail: String::new(),
                    url,
                });
            }
            if let Some(url) = assets.icon {
                data.icons.push(Candidate {
                    preview: url.clone(),
                    key: format!("icons:{url}"),
                    provider: "Steam".to_string(),
                    detail: String::new(),
                    url,
                });
            }
            if let Some(url) = assets.hero {
                data.heroes.push(Candidate {
                    preview: url.clone(),
                    key: format!("heroes:{url}"),
                    provider: "Steam".to_string(),
                    detail: String::new(),
                    url,
                });
            }
        }
        dedupe(&mut data.covers_static);
        dedupe(&mut data.covers_animated);
        dedupe(&mut data.logos);
        dedupe(&mut data.icons);
        dedupe(&mut data.heroes);
        let _ = tx.send(Message::Data(data));
    });
}

fn best_sgdb_id(client: &SgdbClient, game: &Game) -> Option<u64> {
    let query = game.search_title();
    for variant in search_variants(query).into_iter().take(5) {
        let Ok(matches) = client.search(&variant) else {
            continue;
        };
        if let Some((score, id)) = matches
            .iter()
            .map(|item| (match_score(query, &item.name), item.id))
            .max_by(|left, right| left.0.total_cmp(&right.0))
            && score >= MATCH_THRESHOLD
        {
            return Some(id);
        }
    }
    None
}

fn asset_key(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Hero => "heroes",
        AssetKind::Logo => "logos",
        AssetKind::Icon => "icons",
    }
}

fn animation_url(url: &str) -> bool {
    let url = url.to_ascii_lowercase();
    url.ends_with(".webp") || url.ends_with(".gif") || url.ends_with(".png")
}

fn preview_animation_key(candidate_key: &str) -> String {
    format!("asset-preview:{candidate_key}")
}

fn grid_thumb(grid: &launcherx_core::sgdb::Grid) -> String {
    if !grid.thumb.is_empty() && !grid.thumb.to_ascii_lowercase().ends_with(".webm") {
        grid.thumb.clone()
    } else {
        grid.url.clone()
    }
}

fn dedupe(candidates: &mut Vec<Candidate>) {
    let mut seen = std::collections::HashSet::new();
    candidates.retain(|candidate| seen.insert(candidate.url.clone()));
}

fn local_cover_key(path: &Path) -> String {
    format!("cover-local:{}", path.display())
}

fn spawn_local_previews(
    dirs: launcherx_core::paths::AppDirs,
    previews: Vec<(String, PathBuf)>,
    width: u32,
    height: u32,
    tx: Sender<Message>,
) {
    std::thread::spawn(move || {
        for (key, path) in previews {
            if let Some(thumb) =
                thumbs::ensure_thumbnail(&dirs.cover_thumbs_dir(), &path, width, height)
            {
                let _ = tx.send(Message::Preview { key, path: thumb });
            }
        }
    });
}

fn spawn_previews(
    dirs: launcherx_core::paths::AppDirs,
    candidates: Vec<(String, String, String)>,
    width: u32,
    height: u32,
    animate: bool,
    tx: Sender<Message>,
) {
    std::thread::spawn(move || {
        let workers = candidates.len().clamp(1, 3);
        let chunk_size = candidates.len().div_ceil(workers).max(1);
        std::thread::scope(|scope| {
            for chunk in candidates.chunks(chunk_size) {
                let dirs = &dirs;
                let tx = tx.clone();
                scope.spawn(move || {
                    for (key, preview, url) in chunk {
                        let source = covers::cache_thumbnail(dirs, preview)
                            .or_else(|_| covers::cache_thumbnail(dirs, url));
                        let Ok(source) = source else {
                            continue;
                        };
                        // GtkPicture cannot render animated WebP/GIF/APNG. Every
                        // preview goes through the thumbnail cache, which writes
                        // a decoded static frame at the tile size.
                        if let Some(path) = thumbs::ensure_thumbnail(
                            &dirs.cover_thumbs_dir(),
                            &source,
                            width,
                            height,
                        ) {
                            let _ = tx.send(Message::Preview {
                                key: key.clone(),
                                path,
                            });
                        } else if !animated::is_animated_path(&source) {
                            let _ = tx.send(Message::Preview {
                                key: key.clone(),
                                path: source.clone(),
                            });
                        }
                        if animate && animated::is_animated_path(&source) {
                            let _ = tx.send(Message::Animated {
                                key: key.clone(),
                                source,
                                width: PREVIEW_ANIM_SIZE.0,
                                height: PREVIEW_ANIM_SIZE.1,
                            });
                        }
                    }
                });
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcherx_core::model::{LaunchMode, Source};

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba([220, 80, 40, 255]));
        let mut output = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut output, image::ImageFormat::Png)
            .unwrap();
        output.into_inner()
    }

    fn game() -> Game {
        Game::new("local:test", "Test", Source::Local, LaunchMode::Native)
    }

    #[test]
    fn crop_to_cover_aspect_centres_the_image() {
        let cropped = crop_bytes(&png(400, 200), 2.0 / 3.0).unwrap();
        let image = image::load_from_memory(&cropped).unwrap();
        assert_eq!(image.width(), 133);
        assert_eq!(image.height(), 200);
    }

    #[test]
    fn static_cover_is_saved_and_found() {
        let root = tempfile::tempdir().unwrap();
        let dirs = launcherx_core::paths::AppDirs::from_root(root.path());
        let game = game();
        let path =
            apply_cover_bytes(&dirs, &game, GridType::Static, "file", png(300, 300)).unwrap();
        assert!(path.is_file());
        assert_eq!(current_cover(&dirs, &game, GridType::Static), Some(path));
    }

    #[test]
    fn custom_logo_updates_the_artwork_cache() {
        let root = tempfile::tempdir().unwrap();
        let dirs = launcherx_core::paths::AppDirs::from_root(root.path());
        let game = game();
        let paths = apply_asset_bytes(&dirs, &game, Slot::Logo, png(320, 120)).unwrap();
        let logo = paths.logo.clone();
        assert!(logo.as_ref().is_some_and(|path| path.is_file()));
        assert_eq!(current_artwork(&dirs, &game.id).logo, logo);
    }

    #[test]
    fn clearing_an_asset_removes_the_file_and_the_cache_path() {
        let root = tempfile::tempdir().unwrap();
        let dirs = launcherx_core::paths::AppDirs::from_root(root.path());
        let game = game();
        let paths = apply_asset_bytes(&dirs, &game, Slot::Icon, png(96, 96)).unwrap();
        let icon = paths.icon.clone().expect("icon path");
        assert!(icon.is_file());
        let cleared = clear_asset(&dirs, &game.id, Slot::Icon).expect("cleared paths");
        assert!(cleared.icon.is_none());
        assert!(!icon.is_file());
        assert_eq!(current_artwork(&dirs, &game.id).icon, None);
    }

    #[test]
    fn only_decodable_animation_urls_are_offered() {
        assert!(animation_url("https://example.com/a.webp"));
        assert!(animation_url("https://example.com/a.GIF"));
        assert!(animation_url("https://example.com/a.png"));
        assert!(!animation_url("https://example.com/a.webm"));
        assert!(!animation_url("https://example.com/a.mp4"));
        assert!(!animation_url("https://example.com/a.jpg"));
    }
}
