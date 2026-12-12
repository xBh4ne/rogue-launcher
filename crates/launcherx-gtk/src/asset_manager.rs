// SPDX-License-Identifier: GPL-3.0-or-later

//! Asset manager for one game: desktop cover, Big Picture logo/icon/hero.
//!
//! Everything is local-first: the current files are shown immediately, while
//! provider artwork is fetched and previewed in the background. A custom cover
//! is centre-cropped to 2:3, written atomically and registered in the same
//! caches the rest of the UI reads.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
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

/// One animation size for every cover preview in the manager. A single size
/// keeps the preview animation cache reusable and stops the per-size prune from
/// evicting the current preview when a carousel tile decodes.
const PREVIEW_ANIM_SIZE: (i32, i32) = (168, 252);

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
            Self::Hero => (400, 225),
        }
    }

    fn thumb_size(self) -> (i32, i32) {
        match self {
            Self::CoverStatic | Self::CoverAnimated => (112, 168),
            Self::Logo => (200, 75),
            Self::Icon => (96, 96),
            Self::Hero => (300, 169),
        }
    }
}

#[derive(Clone)]
struct Candidate {
    url: String,
    preview: String,
    provider: String,
    detail: String,
    key: String,
    local: Option<PathBuf>,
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
    },
}

enum Applied {
    Cover(PathBuf),
    Asset(ArtworkPaths),
}

struct CoverWidgets {
    root: gtk::Box,
    picture: gtk::Picture,
    placeholder: gtk::Image,
    label: gtk::Label,
    stack: gtk::Stack,
    static_box: gtk::Box,
    animated_box: gtk::Box,
    static_status: gtk::Label,
    animated_status: gtk::Label,
    toggle: adw::ToggleGroup,
    preference: adw::ComboRow,
    custom: gtk::Button,
    remove: gtk::Button,
}

struct AssetWidgets {
    root: gtk::Box,
    picture: gtk::Picture,
    placeholder: gtk::Image,
    label: gtk::Label,
    carousel: gtk::Box,
    status: gtk::Label,
    remove: gtk::Button,
}

struct CandidateWidgets {
    root: gtk::Box,
    picture: gtk::Picture,
    button: gtk::Button,
}

struct LocalTile {
    root: gtk::Box,
    picture: gtk::Picture,
    button: gtk::Button,
    key: String,
}

struct View {
    ui: Rc<Ui>,
    game_id: String,
    dirs: launcherx_core::paths::AppDirs,
    lang: Lang,
    tx: Sender<Message>,
    scroller: gtk::ScrolledWindow,
    cover: CoverWidgets,
    logo: AssetWidgets,
    icon: AssetWidgets,
    hero: AssetWidgets,
    previews: RefCell<HashMap<String, gtk::Picture>>,
    local_tiles: RefCell<HashMap<&'static str, LocalTile>>,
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
        .content_height(760)
        .build();
    let header = adw::HeaderBar::new();
    let header_title = adw::WindowTitle::new(i18n::tr(lang, "cover_manager"), &game.name);
    header.set_title_widget(Some(&header_title));
    let toolbar = adw::ToolbarView::builder().build();
    toolbar.add_top_bar(&header);

    let tabs = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(2)
        .build();
    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(180)
        .vexpand(true)
        .build();
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .child(&stack)
        .build();
    scrolled.set_has_frame(false);
    scrolled.add_css_class("asset-tab-scroll");
    let panel = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .vexpand(true)
        .css_classes(["asset-tab-panel"])
        .build();
    panel.append(&scrolled);
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(0)
        .margin_top(16)
        .margin_bottom(20)
        .margin_start(20)
        .margin_end(20)
        .build();
    content.append(&tabs);
    content.append(&panel);
    toolbar.set_content(Some(&content));
    dialog.set_child(Some(&toolbar));

    let (tx, rx) = channel::<Message>();
    let view = View::build(
        ui.clone(),
        game.clone(),
        dirs.clone(),
        lang,
        tx.clone(),
        scrolled.clone(),
    );
    stack.add_named(&view.cover_card(), Some("cover"));
    stack.add_named(&view.asset_card(Slot::Icon), Some("icon"));
    stack.add_named(&view.asset_card(Slot::Logo), Some("logo"));
    stack.add_named(&view.asset_card(Slot::Hero), Some("background"));
    let tab_specs = [
        ("cover", i18n::tr(lang, "desktop_cover").to_string()),
        ("icon", i18n::tr(lang, "square_icon").to_string()),
        ("logo", i18n::tr(lang, "title_logo").to_string()),
        ("background", i18n::tr(lang, "background_art").to_string()),
    ];
    let tab_buttons: Vec<gtk::ToggleButton> = tab_specs
        .iter()
        .map(|(_, label)| {
            gtk::ToggleButton::builder()
                .label(label.as_str())
                .css_classes(["asset-tab"])
                .build()
        })
        .collect();
    for button in &tab_buttons {
        tabs.append(button);
    }
    let tab_buttons = Rc::new(tab_buttons);
    for (index, (name, _)) in tab_specs.iter().enumerate() {
        let buttons = tab_buttons.clone();
        let stack = stack.clone();
        let scroller = scrolled.clone();
        let page = name.to_string();
        tab_buttons[index].connect_toggled(move |button| {
            if !button.is_active() {
                return;
            }
            for (other_index, other) in buttons.iter().enumerate() {
                if other_index != index {
                    other.set_active(false);
                }
            }
            stack.set_visible_child_name(&page);
            scroller.vadjustment().set_value(0.0);
        });
    }
    tab_buttons[0].set_active(true);
    view.connect_actions();
    view.refresh_all();
    view.fill_carousels(&Rc::new(ManagerData::default()));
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
    let adjustment = scrolled.vadjustment();
    adjustment.set_value(0.0);
    let first_tab = tab_buttons[0].clone();
    let scrolled_top = scrolled.clone();
    glib::timeout_add_local_once(Duration::from_millis(80), move || {
        scrolled_top.vadjustment().set_value(0.0);
        first_tab.grab_focus();
    });
}

impl View {
    fn build(
        ui: Rc<Ui>,
        game: Game,
        dirs: launcherx_core::paths::AppDirs,
        lang: Lang,
        tx: Sender<Message>,
        scroller: gtk::ScrolledWindow,
    ) -> Rc<Self> {
        let cover = build_cover_card(&game, lang);
        let logo = build_asset_card(lang, Slot::Logo);
        let icon = build_asset_card(lang, Slot::Icon);
        let hero = build_asset_card(lang, Slot::Hero);
        let initial_animated =
            game.desktop_cover_type(ui.state.borrow().settings.cover_type) == CoverType::Animated;
        let view = Rc::new(Self {
            ui,
            game_id: game.id,
            dirs,
            lang,
            tx,
            scroller,
            cover,
            logo,
            icon,
            hero,
            previews: RefCell::new(HashMap::new()),
            local_tiles: RefCell::new(HashMap::new()),
            data: RefCell::new(None),
        });
        if initial_animated {
            view.cover.toggle.set_active_name(Some("animated"));
        }
        view.cover
            .stack
            .set_visible_child_name(if initial_animated {
                "animated"
            } else {
                "static"
            });
        view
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
        // Static / animated cover switch.
        let this = self.clone();
        self.cover.toggle.connect_active_name_notify(move |toggle| {
            let animated = toggle.active_name().as_deref() == Some("animated");
            this.cover
                .stack
                .set_visible_child_name(if animated { "animated" } else { "static" });
            this.refresh_cover();
        });

        // Per-game desktop cover preference.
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
                        let _ = state.library.save();
                    }
                }
                let target = pref.unwrap_or(this.ui.state.borrow().settings.cover_type);
                let animated = target == CoverType::Animated;
                this.cover.toggle.set_active_name(Some(if animated {
                    "animated"
                } else {
                    "static"
                }));
                this.cover.stack.set_visible_child_name(if animated {
                    "animated"
                } else {
                    "static"
                });
                this.ui.reload_cover_tile(&this.game_id);
                this.refresh_cover();
            });

        // Cover actions.
        let this = self.clone();
        self.cover.remove.connect_clicked(move |_| {
            this.remove_slot(this.current_slot());
        });
        let this = self.clone();
        let ui = self.ui.clone();
        let lang = self.lang;
        self.cover.custom.connect_clicked(move |_| {
            let this = this.clone();
            dialogs::image_chooser(ui.clone(), i18n::tr(lang, "custom_image"), move |path| {
                this.cover.toggle.set_active_name(Some("static"));
                this.apply_custom(Slot::CoverStatic, path);
            });
        });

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

    fn current_slot(&self) -> Slot {
        if self.cover.toggle.active_name().as_deref() == Some("animated") {
            Slot::CoverAnimated
        } else {
            Slot::CoverStatic
        }
    }

    fn apply(self: &Rc<Self>, message: Message) {
        match message {
            Message::Data(data) => {
                let data = Rc::new(data);
                *self.data.borrow_mut() = Some(data.clone());
                self.rebuild_carousels(&data);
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
            Message::Applied { slot, result } => match result {
                Ok(Applied::Cover(path)) => {
                    self.register_cover(path, slot.grid_type());
                    self.update_local_cover(slot);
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

    fn rebuild_carousels(self: &Rc<Self>, data: &Rc<ManagerData>) {
        let adjustment = self.scroller.vadjustment();
        let value = adjustment.value();
        self.fill_carousels(data);
        glib::timeout_add_local_once(Duration::from_millis(50), move || {
            adjustment.set_value(value);
        });
    }

    fn fill_carousels(self: &Rc<Self>, data: &Rc<ManagerData>) {
        for slot in [
            Slot::CoverStatic,
            Slot::CoverAnimated,
            Slot::Logo,
            Slot::Icon,
            Slot::Hero,
        ] {
            self.fill_slot(slot, data);
        }
    }

    fn fill_slot(self: &Rc<Self>, slot: Slot, data: &Rc<ManagerData>) {
        let Some(widgets) = self.widgets(slot) else {
            return;
        };
        let scroller = carousel_scroller(&widgets.carousel);
        let offset = scroller
            .as_ref()
            .map(|scroller| scroller.hadjustment().value());
        self.ui
            .stop_preview_animations_with_prefix(&format!("asset-preview:{}:", slot.key()));
        self.local_tiles.borrow_mut().remove(slot.key());
        widgets.clear();
        let mut candidates = Vec::new();
        if slot.is_cover()
            && let Some(game) = self.game()
            && let Some(path) = current_cover(&self.dirs, &game, slot.grid_type())
        {
            candidates.push(Candidate {
                url: String::new(),
                preview: path.display().to_string(),
                provider: i18n::tr(self.lang, "local_file").to_string(),
                detail: path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("")
                    .to_string(),
                key: format!("{}:local", slot.key()),
                local: Some(path),
            });
        }
        candidates.extend(data.for_slot(slot).iter().cloned());
        widgets.status.set_label(if candidates.is_empty() {
            i18n::tr(self.lang, "asset_no_results")
        } else {
            ""
        });
        for candidate in &candidates {
            let built = self.build_candidate(slot, candidate, false);
            if candidate.local.is_some() {
                self.local_tiles.borrow_mut().insert(
                    slot.key(),
                    LocalTile {
                        root: built.root,
                        picture: built.picture,
                        button: built.button,
                        key: candidate.key.clone(),
                    },
                );
            }
        }
        let remote: Vec<_> = candidates
            .iter()
            .filter(|candidate| candidate.local.is_none())
            .map(|candidate| {
                (
                    candidate.key.clone(),
                    candidate.preview.clone(),
                    candidate.url.clone(),
                )
            })
            .collect();
        if !remote.is_empty() {
            let (width, height) = slot.thumb_size();
            spawn_previews(
                self.dirs.clone(),
                remote,
                width as u32,
                height as u32,
                slot == Slot::CoverAnimated,
                self.tx.clone(),
            );
        }
        if let (Some(scroller), Some(offset)) = (scroller, offset) {
            let adjustment = scroller.hadjustment();
            glib::timeout_add_local_once(Duration::from_millis(50), move || {
                adjustment.set_value(offset);
            });
        }
    }

    fn build_candidate(
        self: &Rc<Self>,
        slot: Slot,
        candidate: &Candidate,
        prepend: bool,
    ) -> CandidateWidgets {
        let carousel = self
            .carousel(slot)
            .expect("asset manager slot has a carousel");
        let (w, h) = slot.thumb_size();
        let overlay = gtk::Overlay::new();
        let placeholder = gtk::Image::from_icon_name("image-x-generic-symbolic");
        placeholder.set_pixel_size(28);
        placeholder.add_css_class("dim-label");
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .width_request(w)
            .height_request(h)
            .css_classes(["asset-thumb"])
            .build();
        overlay.set_child(Some(&placeholder));
        overlay.add_overlay(&picture);
        overlay.set_size_request(w, h);
        self.previews
            .borrow_mut()
            .insert(candidate.key.clone(), picture.clone());
        if let Some(path) = candidate.local.clone()
            && slot.is_cover()
        {
            if slot == Slot::CoverAnimated && animated::is_animated_path(&path) {
                self.ui.start_preview_animation(
                    preview_animation_key(&candidate.key),
                    picture.clone(),
                    path.clone(),
                    PREVIEW_ANIM_SIZE.0,
                    PREVIEW_ANIM_SIZE.1,
                );
            }
            // Decode a static first frame immediately; the animation replaces
            // it as soon as its own worker has a frame ready.
            let key = candidate.key.clone();
            let dirs = self.dirs.clone();
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                if let Some(path) =
                    thumbs::ensure_thumbnail(&dirs.cover_thumbs_dir(), &path, w as u32, h as u32)
                {
                    let _ = tx.send(Message::Preview { key, path });
                }
            });
        }
        let button = gtk::Button::builder()
            .child(&overlay)
            .css_classes(["flat", "asset-tile"])
            .can_focus(false)
            .tooltip_text(if candidate.detail.is_empty() {
                candidate.provider.clone()
            } else {
                format!("{} · {}", candidate.provider, candidate.detail)
            })
            .build();
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .build();
        card.append(&button);
        let label = gtk::Label::builder()
            .label(&candidate.provider)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build();
        card.append(&label);
        if prepend {
            carousel.prepend(&card);
        } else {
            carousel.append(&card);
        }
        let this = self.clone();
        let candidate = candidate.clone();
        button.connect_clicked(move |_| {
            if let Some(path) = candidate.local.clone() {
                this.register_cover(path, slot.grid_type());
            } else {
                this.apply_candidate(slot, candidate.clone());
            }
        });
        CandidateWidgets {
            root: card,
            picture,
            button,
        }
    }

    fn widgets(&self, slot: Slot) -> Option<CarouselWidgets> {
        let (carousel, status) = match slot {
            Slot::CoverStatic => (&self.cover.static_box, &self.cover.static_status),
            Slot::CoverAnimated => (&self.cover.animated_box, &self.cover.animated_status),
            Slot::Logo => (&self.logo.carousel, &self.logo.status),
            Slot::Icon => (&self.icon.carousel, &self.icon.status),
            Slot::Hero => (&self.hero.carousel, &self.hero.status),
        };
        Some(CarouselWidgets {
            carousel: carousel.clone(),
            status: status.clone(),
        })
    }

    fn carousel(&self, slot: Slot) -> Option<gtk::Box> {
        self.widgets(slot).map(|widgets| widgets.carousel)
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
            let _ = tx.send(Message::Applied { slot, result });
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
                        apply_cover_bytes(&dirs, &game, slot.grid_type(), "file", bytes)
                            .map(Applied::Cover)
                    } else {
                        apply_asset_bytes(&dirs, &game, slot, bytes).map(Applied::Asset)
                    }
                });
            let _ = tx.send(Message::Applied { slot, result });
        });
    }

    fn set_slot_status(&self, slot: Slot, text: &str) {
        if let Some(widgets) = self.widgets(slot) {
            widgets.status.set_label(text);
        }
    }

    fn remove_slot(self: &Rc<Self>, slot: Slot) {
        if slot.is_cover() {
            covers::remove_all(&self.dirs, &self.game_id);
            {
                let mut state = self.ui.state.borrow_mut();
                if let Some(game) = state.library.game_mut(&self.game_id) {
                    game.cover = None;
                }
            }
            self.ui.schedule_save_library();
            let sources_file = launcherx_core::cover_sources::sources_file(&self.dirs);
            let mut sources = launcherx_core::cover_sources::CoverSources::open(&sources_file);
            sources.remove(&self.game_id);
            let _ = sources.save();
            self.ui.forget_cover_paths(&self.game_id);
            self.ui.reload_cover_tile(&self.game_id);
            self.refresh_cover();
            self.refresh_editor_cover_row();
            self.update_local_cover(Slot::CoverStatic);
            self.update_local_cover(Slot::CoverAnimated);
        } else {
            let paths = clear_asset(&self.dirs, &self.game_id, slot);
            if let Some(paths) = paths {
                self.ui.apply_artwork_paths(&self.game_id, paths);
            }
            self.set_slot_status(slot, "");
            self.refresh_asset(slot);
        }
    }

    fn update_local_cover(self: &Rc<Self>, slot: Slot) {
        let Some(game) = self.game() else {
            return;
        };
        let path = current_cover(&self.dirs, &game, slot.grid_type());
        let existing = self.local_tiles.borrow_mut().remove(slot.key());
        match (path, existing) {
            (Some(path), Some(tile)) => {
                let key = tile.key.clone();
                self.previews
                    .borrow_mut()
                    .insert(key.clone(), tile.picture.clone());
                tile.picture.set_paintable(None::<&gtk::gdk::Texture>);
                let (width, height) = slot.thumb_size();
                if slot == Slot::CoverAnimated && animated::is_animated_path(&path) {
                    self.ui.start_preview_animation(
                        preview_animation_key(&key),
                        tile.picture.clone(),
                        path.clone(),
                        PREVIEW_ANIM_SIZE.0,
                        PREVIEW_ANIM_SIZE.1,
                    );
                } else {
                    self.ui.stop_preview_animation(&preview_animation_key(&key));
                }
                let dirs = self.dirs.clone();
                let tx = self.tx.clone();
                let thumb_key = key.clone();
                let thumb_path = path.clone();
                std::thread::spawn(move || {
                    if let Some(thumb) = thumbs::ensure_thumbnail(
                        &dirs.cover_thumbs_dir(),
                        &thumb_path,
                        width as u32,
                        height as u32,
                    ) {
                        let _ = tx.send(Message::Preview {
                            key: thumb_key,
                            path: thumb,
                        });
                    }
                });
                let detail = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("");
                tile.button.set_tooltip_text(Some(&format!(
                    "{} · {detail}",
                    i18n::tr(self.lang, "local_file")
                )));
                self.local_tiles.borrow_mut().insert(slot.key(), tile);
                self.set_slot_status(slot, "");
            }
            (Some(path), None) => {
                let detail = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("")
                    .to_string();
                let candidate = Candidate {
                    url: String::new(),
                    preview: path.display().to_string(),
                    provider: i18n::tr(self.lang, "local_file").to_string(),
                    detail,
                    key: format!("{}:local", slot.key()),
                    local: Some(path),
                };
                let built = self.build_candidate(slot, &candidate, true);
                self.local_tiles.borrow_mut().insert(
                    slot.key(),
                    LocalTile {
                        root: built.root,
                        picture: built.picture,
                        button: built.button,
                        key: candidate.key,
                    },
                );
                self.set_slot_status(slot, "");
            }
            (None, Some(tile)) => {
                self.ui
                    .stop_preview_animation(&preview_animation_key(&tile.key));
                self.previews.borrow_mut().remove(&tile.key);
                tile.root.unparent();
                let empty = self
                    .data
                    .borrow()
                    .as_ref()
                    .is_none_or(|data| data.for_slot(slot).is_empty());
                self.set_slot_status(
                    slot,
                    if empty {
                        i18n::tr(self.lang, "asset_no_results")
                    } else {
                        ""
                    },
                );
            }
            (None, None) => {}
        }
    }

    fn register_cover(&self, path: PathBuf, kind: GridType) {
        {
            let mut state = self.ui.state.borrow_mut();
            let Some(game) = state.library.game_mut(&self.game_id) else {
                return;
            };
            // Static and animated covers are independent. Choosing one never
            // changes the display preference; only the combo does.
            game.cover = Some(path.clone());
        }
        self.ui.schedule_save_library();
        self.cover
            .toggle
            .set_active_name(Some(if kind == GridType::Animated {
                "animated"
            } else {
                "static"
            }));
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
        self.refresh_cover();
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
        self.refresh_cover();
        self.refresh_logo();
        self.refresh_icon();
        self.refresh_hero();
    }

    fn refresh_cover(&self) {
        let slot = self.current_slot();
        let Some(game) = self.game() else {
            return;
        };
        let path = current_cover(&self.dirs, &game, slot.grid_type()).or_else(|| {
            current_cover(
                &self.dirs,
                &game,
                match slot {
                    Slot::CoverAnimated => GridType::Static,
                    _ => GridType::Animated,
                },
            )
        });
        self.cover.remove.set_visible(path.is_some());
        self.set_current_preview(
            "current-cover".to_string(),
            &self.cover.picture,
            &self.cover.placeholder,
            path.clone(),
            Slot::CoverStatic.preview_size(),
            true,
        );
        self.cover.label.set_label(
            &path
                .map(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("")
                        .to_string()
                })
                .unwrap_or_else(|| i18n::tr(self.lang, "no_asset").to_string()),
        );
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
        widgets.remove.set_visible(path.is_some());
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

struct CarouselWidgets {
    carousel: gtk::Box,
    status: gtk::Label,
}

impl CarouselWidgets {
    fn clear(&self) {
        while let Some(child) = self.carousel.first_child() {
            self.carousel.remove(&child);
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
    let toggle = adw::ToggleGroup::new();
    let static_toggle = adw::Toggle::builder()
        .label(i18n::tr(lang, "static"))
        .name("static")
        .build();
    let animated_toggle = adw::Toggle::builder()
        .label(i18n::tr(lang, "animated"))
        .name("animated")
        .build();
    toggle.add(static_toggle);
    toggle.add(animated_toggle);
    toggle.set_active_name(Some("static"));
    let head = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .halign(gtk::Align::End)
        .build();
    head.append(&toggle);
    card.append(&head);

    let (preview_box, picture, placeholder) = preview_box(Slot::CoverStatic.preview_size());
    let label = gtk::Label::builder()
        .label(i18n::tr(lang, "no_asset"))
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .xalign(0.0)
        .css_classes(["caption", "dim-label"])
        .build();
    let actions = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();
    let custom = gtk::Button::builder()
        .label(i18n::tr(lang, "custom_image"))
        .css_classes(["flat"])
        .build();
    let remove = gtk::Button::builder()
        .label(i18n::tr(lang, "remove"))
        .css_classes(["flat", "destructive-action"])
        .build();
    actions.append(&custom);
    actions.append(&remove);
    let info = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .hexpand(true)
        .build();
    info.append(&label);
    info.append(&actions);

    let static_box = carousel_box();
    let animated_box = carousel_box();
    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(160)
        .hexpand(true)
        .build();
    let static_status = carousel_status(lang);
    let animated_status = carousel_status(lang);
    let static_page = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .build();
    static_page.append(&carousel_scroll(&static_box));
    static_page.append(&static_status);
    let animated_page = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .build();
    animated_page.append(&carousel_scroll(&animated_box));
    animated_page.append(&animated_status);
    stack.add_named(&static_page, Some("static"));
    stack.add_named(&animated_page, Some("animated"));
    let right = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .hexpand(true)
        .build();
    right.append(&info);
    right.append(&available_heading(lang));
    right.append(&stack);
    let current = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(16)
        .build();
    current.append(&preview_box);
    current.append(&right);
    card.append(&current);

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
    card.append(&preference_group);

    CoverWidgets {
        root: card,
        picture,
        placeholder,
        label,
        stack,
        static_box,
        animated_box,
        static_status,
        animated_status,
        toggle,
        preference,
        custom,
        remove,
    }
}

fn build_asset_card(lang: Lang, slot: Slot) -> AssetWidgets {
    let card = card_base();
    let (preview_box, picture, placeholder) = preview_box(slot.preview_size());
    let label = gtk::Label::builder()
        .label(i18n::tr(lang, "no_asset"))
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .xalign(0.0)
        .css_classes(["caption", "dim-label"])
        .build();
    let actions = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();
    let remove = gtk::Button::builder()
        .label(i18n::tr(lang, "remove"))
        .css_classes(["flat", "destructive-action"])
        .build();
    actions.append(&remove);
    let info = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .hexpand(true)
        .build();
    info.append(&label);
    info.append(&actions);
    let carousel = carousel_box();
    let status = carousel_status(lang);
    let right = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .hexpand(true)
        .build();
    right.append(&info);
    right.append(&available_heading(lang));
    right.append(&carousel_scroll(&carousel));
    right.append(&status);
    let current = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(16)
        .build();
    current.append(&preview_box);
    current.append(&right);
    card.append(&current);
    AssetWidgets {
        root: card,
        picture,
        placeholder,
        label,
        carousel,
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

fn preview_box(size: (i32, i32)) -> (gtk::Box, gtk::Picture, gtk::Image) {
    let placeholder = gtk::Image::from_icon_name("image-x-generic-symbolic");
    placeholder.set_pixel_size(36);
    placeholder.add_css_class("dim-label");
    let picture = gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Contain)
        .width_request(size.0)
        .height_request(size.1)
        .css_classes(["asset-preview"])
        .build();
    let overlay = gtk::Overlay::builder()
        .width_request(size.0)
        .height_request(size.1)
        .build();
    overlay.set_child(Some(&placeholder));
    overlay.add_overlay(&picture);
    let picture_clone = picture.clone();
    let placeholder_clone = placeholder.clone();
    picture.connect_paintable_notify(move |picture| {
        placeholder_clone.set_visible(picture.paintable().is_none());
    });
    let _ = picture_clone;
    (overlay_into_box(overlay), picture, placeholder)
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

fn carousel_box() -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .margin_top(2)
        .margin_bottom(2)
        .build()
}

fn carousel_status(lang: Lang) -> gtk::Label {
    gtk::Label::builder()
        .label(i18n::tr(lang, "asset_loading"))
        .xalign(0.0)
        .css_classes(["caption", "dim-label"])
        .build()
}

fn carousel_scroll(carousel: &gtk::Box) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(carousel)
        .build()
}

fn carousel_scroller(carousel: &gtk::Box) -> Option<gtk::ScrolledWindow> {
    let mut parent = carousel.parent();
    while let Some(widget) = parent {
        if let Ok(scroller) = widget.clone().downcast::<gtk::ScrolledWindow>() {
            return Some(scroller);
        }
        parent = widget.parent();
    }
    None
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
                            local: None,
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
                                local: None,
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
                                local: None,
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
                    local: None,
                    provider: "Steam".to_string(),
                    detail: String::new(),
                    url,
                });
            }
            if let Some(url) = assets.logo {
                data.logos.push(Candidate {
                    preview: url.clone(),
                    key: format!("logos:{url}"),
                    local: None,
                    provider: "Steam".to_string(),
                    detail: String::new(),
                    url,
                });
            }
            if let Some(url) = assets.icon {
                data.icons.push(Candidate {
                    preview: url.clone(),
                    key: format!("icons:{url}"),
                    local: None,
                    provider: "Steam".to_string(),
                    detail: String::new(),
                    url,
                });
            }
            if let Some(url) = assets.hero {
                data.heroes.push(Candidate {
                    preview: url.clone(),
                    key: format!("heroes:{url}"),
                    local: None,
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
