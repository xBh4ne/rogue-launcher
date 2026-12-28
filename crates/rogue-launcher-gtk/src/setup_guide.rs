// SPDX-License-Identifier: GPL-3.0-or-later

//! Introduction guide, shown on first run and on demand from About.
//!
//! The first page keeps the original setup content (the AppImage cannot
//! install system packages, so a new user needs the exact command for their
//! distribution). The following pages explain the library, covers, launching
//! and Big Picture in a few short screens. Closing the guide in any way
//! (Skip, Start, window close) marks it as seen, so there is no separate
//! "do not show again" switch.

use std::cell::Cell;
use std::fs;
use std::rc::Rc;

use adw::prelude::*;

use rogue_launcher_core::i18n::{self, Lang};

use crate::app::Ui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Arch,
    Debian,
    Fedora,
    Unknown,
}

struct Distro {
    family: Family,
}

fn detect() -> Distro {
    let text = fs::read_to_string("/etc/os-release").unwrap_or_default();
    let mut id = String::new();
    let mut like = String::new();
    for line in text.lines() {
        let value = |prefix: &str| {
            line.strip_prefix(prefix)
                .map(|v| v.trim_matches('"').to_lowercase())
        };
        if let Some(value) = value("ID=") {
            id = value;
        } else if let Some(value) = value("ID_LIKE=") {
            like = value;
        }
    }
    let haystack = format!("{id} {like}");
    let family = if haystack.contains("arch") || haystack.contains("manjaro") {
        Family::Arch
    } else if haystack.contains("debian")
        || haystack.contains("ubuntu")
        || haystack.contains("mint")
    {
        Family::Debian
    } else if haystack.contains("fedora") || haystack.contains("rhel") {
        Family::Fedora
    } else {
        Family::Unknown
    };
    Distro { family }
}

fn command(family: Family) -> &'static str {
    match family {
        Family::Arch => {
            "sudo pacman -S --needed gtk4 libadwaita umu-launcher cabextract curl xdg-utils"
        }
        Family::Debian => {
            "sudo apt install libgtk-4-1 libadwaita-1-0 cabextract curl xdg-utils libfuse2"
        }
        Family::Fedora => {
            "sudo dnf install gtk4 libadwaita umu-launcher cabextract curl xdg-utils fuse"
        }
        Family::Unknown => "",
    }
}

fn family_label(family: Family) -> &'static str {
    match family {
        Family::Arch => "Arch / CachyOS",
        Family::Debian => "Debian / Ubuntu",
        Family::Fedora => "Fedora",
        Family::Unknown => "",
    }
}

const TOTAL_PAGES: usize = 6;

fn guide_go_to(
    index: usize,
    stack: &gtk::Stack,
    dots: &[gtk::Label],
    back: &gtk::Button,
    skip: &gtk::Button,
) {
    stack.set_visible_child_name(&format!("page{index}"));
    for (i, dot) in dots.iter().enumerate() {
        if i == index {
            dot.add_css_class("guide-dot-active");
        } else {
            dot.remove_css_class("guide-dot-active");
        }
    }
    back.set_sensitive(index > 0);
    skip.set_visible(index + 1 < TOTAL_PAGES);
}

fn hero_box(icon: &str, pixel_size: i32) -> gtk::Box {
    let image = gtk::Image::builder()
        .icon_name(icon)
        .pixel_size(pixel_size)
        .halign(gtk::Align::Center)
        .build();
    let hero = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .halign(gtk::Align::Center)
        .css_classes(["guide-hero"])
        .build();
    hero.append(&image);
    hero
}

fn bullet_row(text: &str) -> gtk::Box {
    let icon = gtk::Image::builder()
        .icon_name("object-select-symbolic")
        .pixel_size(16)
        .valign(gtk::Align::Start)
        .margin_top(3)
        .build();
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .hexpand(true)
        .build();
    let row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .build();
    row.append(&icon);
    row.append(&label);
    row
}

/// One explanatory page: light widget-drawn graphic, title, short body and a
/// few check-marked bullets.
fn text_page(
    lang: Lang,
    graphic: gtk::Box,
    title_key: &str,
    body_key: &str,
    bullets: &[&str],
) -> gtk::Box {
    let page = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .valign(gtk::Align::Center)
        .build();
    page.append(&graphic);
    let title = gtk::Label::builder()
        .label(i18n::tr(lang, title_key))
        .xalign(0.0)
        .wrap(true)
        .css_classes(["title-2"])
        .build();
    page.append(&title);
    if !body_key.is_empty() {
        let body = gtk::Label::builder()
            .label(i18n::tr(lang, body_key))
            .xalign(0.0)
            .wrap(true)
            .build();
        page.append(&body);
    }
    for key in bullets {
        page.append(&bullet_row(i18n::tr(lang, key)));
    }
    page
}

fn source_cards(lang: Lang) -> gtk::Box {
    let steam_icon = crate::widgets::icon_name("steam-symbolic", "steam-symbolic");
    let epic_icon = crate::widgets::icon_name("epic-symbolic", "applications-games-symbolic");
    let row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .halign(gtk::Align::Center)
        .build();
    for (icon, label_key) in [
        (steam_icon.as_str(), "steam"),
        (epic_icon.as_str(), "epic"),
        ("folder-symbolic", "local"),
    ] {
        let image = gtk::Image::builder()
            .icon_name(icon)
            .pixel_size(30)
            .halign(gtk::Align::Center)
            .build();
        let label = gtk::Label::builder()
            .label(i18n::tr(lang, label_key))
            .halign(gtk::Align::Center)
            .css_classes(["caption"])
            .build();
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .css_classes(["guide-card"])
            .build();
        card.append(&image);
        card.append(&label);
        row.append(&card);
    }
    row
}

fn cover_mocks(lang: Lang) -> gtk::Box {
    let row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(16)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Start)
        .build();
    for label_key in ["static", "animated"] {
        let image = gtk::Image::builder()
            .icon_name("image-x-generic-symbolic")
            .pixel_size(28)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .vexpand(true)
            .build();
        let cover = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .width_request(84)
            .height_request(126)
            .valign(gtk::Align::Start)
            .css_classes(["guide-mock-cover"])
            .build();
        cover.append(&image);
        let label = gtk::Label::builder()
            .label(i18n::tr(lang, label_key))
            .halign(gtk::Align::Center)
            .css_classes(["caption", "dim-label"])
            .build();
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .valign(gtk::Align::Start)
            .build();
        column.append(&cover);
        column.append(&label);
        row.append(&column);
    }
    row
}

fn play_mock(lang: Lang) -> gtk::Box {
    let play = gtk::Label::builder()
        .label(i18n::tr(lang, "play"))
        .halign(gtk::Align::Center)
        .css_classes(["guide-play"])
        .build();
    let chips = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk::Align::Center)
        .build();
    for text in ["Proton", i18n::tr(lang, "online_fix")] {
        let chip = gtk::Label::builder()
            .label(text)
            .css_classes(["guide-chip", "caption"])
            .build();
        chips.append(&chip);
    }
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .build();
    column.append(&play);
    column.append(&chips);
    column
}

fn big_picture_mock(lang: Lang) -> gtk::Box {
    let icon = gtk::Image::builder()
        .icon_name("game-controller-symbolic")
        .pixel_size(44)
        .halign(gtk::Align::Center)
        .build();
    let play = gtk::Label::builder()
        .label(i18n::tr(lang, "play"))
        .halign(gtk::Align::Center)
        .css_classes(["guide-play"])
        .build();
    let screen = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .halign(gtk::Align::Center)
        .css_classes(["guide-screen"])
        .build();
    screen.append(&icon);
    screen.append(&play);
    screen
}

fn setup_page(lang: Lang, window: &adw::Window, distro: &Distro) -> gtk::Box {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .valign(gtk::Align::Center)
        .build();

    let title = gtk::Label::builder()
        .label(i18n::tr(lang, "setup_title"))
        .xalign(0.0)
        .wrap(true)
        .css_classes(["title-2"])
        .build();
    let intro = gtk::Label::builder()
        .label(i18n::tr(lang, "setup_intro"))
        .xalign(0.0)
        .wrap(true)
        .build();
    content.append(&title);
    content.append(&intro);

    // Requirements, one short line each.
    let needs = gtk::Label::builder()
        .label(format!(
            "• {}\n• {}\n• {}\n• {}",
            i18n::tr(lang, "setup_need_gui"),
            i18n::tr(lang, "setup_need_umu"),
            i18n::tr(lang, "setup_need_tools"),
            i18n::tr(lang, "setup_need_steam"),
        ))
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dim-label"])
        .build();
    content.append(&needs);

    let families: Vec<Family> = match distro.family {
        Family::Unknown => vec![Family::Arch, Family::Debian, Family::Fedora],
        family => vec![family],
    };
    for family in families {
        let label = gtk::Label::builder()
            .label(family_label(family))
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build();
        content.append(&label);
        let command = command(family);
        let row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .css_classes(["setup-command"])
            .build();
        let text = gtk::Label::builder()
            .label(command)
            .xalign(0.0)
            .selectable(true)
            .hexpand(true)
            .wrap(true)
            .css_classes(["monospace"])
            .build();
        let copy = gtk::Button::builder()
            .icon_name("edit-copy-symbolic")
            .tooltip_text(i18n::tr(lang, "setup_copy"))
            .valign(gtk::Align::Center)
            .build();
        let window_copy = window.clone();
        let command_copy = command.to_string();
        copy.connect_clicked(move |_| {
            window_copy.clipboard().set_text(&command_copy);
        });
        row.append(&text);
        row.append(&copy);
        content.append(&row);
    }

    if distro.family == Family::Debian {
        let note = gtk::Label::builder()
            .label(i18n::tr(lang, "setup_umu_note"))
            .xalign(0.0)
            .wrap(true)
            .css_classes(["caption", "dim-label"])
            .build();
        content.append(&note);
    }

    content
}

pub(crate) fn show(ui: Rc<Ui>) {
    let lang = ui.lang();
    // The guide can stay open while the user installs packages: do not keep
    // decoding animated covers behind it.
    ui.pause_animations();
    let distro = detect();
    let window = adw::Window::builder()
        .transient_for(&ui.window)
        .modal(true)
        .default_width(640)
        .default_height(620)
        .build();
    window.set_title(Some(i18n::tr(lang, "guide_title")));

    let header = adw::HeaderBar::new();
    let header_title =
        adw::WindowTitle::new(i18n::tr(lang, "guide_title"), &format!("1 / {TOTAL_PAGES}"));
    header.set_title_widget(Some(&header_title));

    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(180)
        .vexpand(true)
        .build();
    stack.add_named(&setup_page(lang, &window, &distro), Some("page0"));
    stack.add_named(
        &text_page(
            lang,
            source_cards(lang),
            "guide_library_title",
            "guide_library_body",
            &[
                "guide_library_steam",
                "guide_library_epic",
                "guide_library_local",
                "guide_library_categories",
            ],
        ),
        Some("page1"),
    );
    stack.add_named(
        &text_page(
            lang,
            cover_mocks(lang),
            "guide_covers_title",
            "guide_covers_body",
            &[
                "guide_covers_global",
                "guide_covers_manager",
                "guide_covers_local",
            ],
        ),
        Some("page2"),
    );
    stack.add_named(
        &text_page(
            lang,
            play_mock(lang),
            "guide_play_title",
            "",
            &[
                "guide_play_launch",
                "guide_play_windows",
                "guide_play_components",
                "guide_play_close",
            ],
        ),
        Some("page3"),
    );
    stack.add_named(
        &text_page(
            lang,
            big_picture_mock(lang),
            "guide_bp_title",
            "guide_bp_body",
            &["guide_bp_enter", "guide_bp_exit"],
        ),
        Some("page4"),
    );
    stack.add_named(
        &text_page(
            lang,
            hero_box("object-select-symbolic", 40),
            "guide_finish_title",
            "",
            &[
                "guide_finish_shortcuts",
                "guide_finish_auto",
                "guide_finish_reopen",
            ],
        ),
        Some("page5"),
    );

    // Footer navigation: Skip on the left, page dots in the middle,
    // Back/Next (Start on the last page) on the right.
    let skip = gtk::Button::builder()
        .label(i18n::tr(lang, "guide_skip"))
        .css_classes(["flat", "pill"])
        .build();
    let dots: Vec<gtk::Label> = (0..TOTAL_PAGES)
        .map(|_| {
            gtk::Label::builder()
                .label("●")
                .css_classes(["guide-dot"])
                .build()
        })
        .collect();
    let dots_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(4)
        .halign(gtk::Align::Center)
        .hexpand(true)
        .build();
    for dot in &dots {
        dots_box.append(dot);
    }
    let back = gtk::Button::builder()
        .label(i18n::tr(lang, "guide_back"))
        .sensitive(false)
        .css_classes(["pill"])
        .build();
    let next = gtk::Button::builder()
        .label(i18n::tr(lang, "guide_next"))
        .css_classes(["suggested-action", "pill"])
        .build();

    let footer = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .build();
    footer.append(&skip);
    footer.append(&dots_box);
    footer.append(&back);
    footer.append(&next);

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .margin_top(8)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();
    content.append(&stack);
    content.append(&footer);

    let toolbar = adw::ToolbarView::builder().build();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&content));
    window.set_content(Some(&toolbar));

    let dots = Rc::new(dots);
    let page = Rc::new(Cell::new(0usize));
    let go = {
        let page = page.clone();
        let stack = stack.clone();
        let dots = dots.clone();
        let back = back.clone();
        let next = next.clone();
        let skip = skip.clone();
        let counter = header_title.clone();
        let next_label = i18n::tr(lang, "guide_next").to_string();
        let start_label = i18n::tr(lang, "guide_start").to_string();
        move |index: usize| {
            page.set(index);
            guide_go_to(index, &stack, &dots, &back, &skip);
            next.set_label(if index + 1 >= TOTAL_PAGES {
                &start_label
            } else {
                &next_label
            });
            counter.set_subtitle(&format!("{} / {TOTAL_PAGES}", index + 1));
        }
    };
    let go = Rc::new(go);

    let next_action: Rc<dyn Fn()> = {
        let go = go.clone();
        let page = page.clone();
        // Weak: the buttons calling this live inside the window, so a strong
        // capture would cycle the whole window tree after closing.
        let window = window.downgrade();
        Rc::new(move || {
            let index = page.get();
            if index + 1 >= TOTAL_PAGES {
                if let Some(window) = window.upgrade() {
                    window.close();
                }
            } else {
                go(index + 1);
            }
        })
    };
    let prev_action: Rc<dyn Fn()> = {
        let go = go.clone();
        let page = page.clone();
        Rc::new(move || {
            let index = page.get();
            if index > 0 {
                go(index - 1);
            }
        })
    };

    {
        let action = next_action.clone();
        next.connect_clicked(move |_| action());
    }
    {
        let action = prev_action.clone();
        back.connect_clicked(move |_| action());
    }
    {
        let window = window.downgrade();
        skip.connect_clicked(move |_| {
            if let Some(window) = window.upgrade() {
                window.close();
            }
        });
    }
    {
        let next_action = next_action.clone();
        let prev_action = prev_action.clone();
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, keyval, _, _| match keyval {
            gtk::gdk::Key::Right => {
                next_action();
                glib::Propagation::Stop
            }
            gtk::gdk::Key::Left => {
                prev_action();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        window.add_controller(keys);
    }

    go(0);

    // Any way of closing (Skip, Start, the window button, Esc) marks the
    // guide as seen; it can be reopened from About at any time.
    {
        let ui = ui.clone();
        window.connect_close_request(move |_| {
            ui.state.borrow_mut().settings.hide_setup_guide = true;
            ui.schedule_save_settings();
            ui.resume_animations();
            glib::Propagation::Proceed
        });
    }

    crate::cursors::apply_on_map(&window);
    window.present();
    let next_focus = next.clone();
    glib::timeout_add_local_once(std::time::Duration::from_millis(80), move || {
        next_focus.grab_focus();
    });
}
