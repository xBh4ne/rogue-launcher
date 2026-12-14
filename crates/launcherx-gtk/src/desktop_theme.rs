// SPDX-License-Identifier: GPL-3.0-or-later

//! Subtle desktop palette derived from the system theme.
//!
//! The desktop Launcher follows the user's GTK/Libadwaita theme, including
//! custom colour schemes that define the standard `@window_bg_color`,
//! `@accent_bg_color`, ... named colours. This module reads those resolved
//! colours and rewrites them as a restrained, cohesive palette:
//!
//! * large surfaces keep the theme lightness but their chroma is softly capped
//!   so the tint is never loud;
//! * a neutral stock theme gets a light accent tint over its backgrounds;
//! * primary buttons use a softened accent (pastel on dark, slightly lighter
//!   on light) with an automatically chosen readable foreground;
//! * when no system accent/theme colour is detected the whole desktop falls
//!   back to a neutral greyscale palette.
//!
//! Big Picture uses its own per-game `@dyn_*` palette and is untouched.

use std::rc::Rc;

use adw::prelude::*;

use crate::dynamic_theme::{Oklch, contrast_color, contrast_ratio};

/// Above `GTK_STYLE_PROVIDER_PRIORITY_USER` (800), so the derived desktop
/// palette overrides both the stock theme and a custom `gtk-4.0/gtk.css`
/// colour block while keeping Big Picture's `@dyn_*` names separate.
const PROVIDER_PRIORITY: u32 = gtk::STYLE_PROVIDER_PRIORITY_USER + 10;

/// Threshold at which a surface counts as visibly tinted by the system theme
/// instead of a neutral stock surface. Stock Adwaita neutrals stay below
/// 0.008; custom Material-style themes sit around 0.011-0.016.
const CUSTOM_TINT_THRESHOLD: f64 = 0.008;
/// Chroma below which an accent is considered neutral/greyscale.
const ACCENT_MIN_CHROMA: f64 = 0.022;
/// Maximum surface chroma for the softest large areas.
const SURFACE_MAX_CHROMA: f64 = 0.018;
/// Maximum chroma of the primary button accent on dark and light themes.
const ACCENT_MAX_CHROMA_DARK: f64 = 0.085;
const ACCENT_MAX_CHROMA_LIGHT: f64 = 0.088;

#[derive(Clone, Copy, Debug)]
struct ThemeInput {
    dark: bool,
    /// True when the resolved theme differs from stock Adwaita surfaces,
    /// meaning a custom colour scheme (`gtk.css`, Material theme, ...) is in
    /// use and its existing tints should be preserved.
    custom: bool,
    /// Chromatic accent colour from the system/theme, or `None` for greyscale.
    accent: Option<u32>,
    accent_fg_hint: Option<u32>,
    accent_color_hint: Option<u32>,
    window_bg: u32,
    view_bg: u32,
    headerbar_bg: u32,
    sidebar_bg: u32,
    secondary_sidebar_bg: u32,
    dialog_bg: u32,
    popover_bg: u32,
    /// `(rgb, alpha)` of the card colour. Translucent cards are left to the
    /// theme so they blend over our tinted background automatically.
    card_bg: Option<(u32, f64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DesktopPalette {
    window_bg: u32,
    view_bg: u32,
    headerbar_bg: u32,
    sidebar_bg: u32,
    secondary_sidebar_bg: u32,
    dialog_bg: u32,
    popover_bg: u32,
    card_bg: Option<u32>,
    accent_bg: u32,
    accent_fg: u32,
    accent_color: u32,
    cover_bg: u32,
}

#[derive(Clone, Copy)]
enum Surface {
    Window,
    View,
    Headerbar,
    Sidebar,
    SecondarySidebar,
    Dialog,
    Popover,
    Card,
    Cover,
}

impl Surface {
    fn max_chroma(self) -> f64 {
        match self {
            Surface::Window | Surface::View => 0.016,
            Surface::Headerbar | Surface::Sidebar => SURFACE_MAX_CHROMA,
            Surface::SecondarySidebar => 0.017,
            Surface::Dialog | Surface::Popover | Surface::Card => SURFACE_MAX_CHROMA,
            Surface::Cover => 0.016,
        }
    }

    fn tint_factor(self) -> f64 {
        match self {
            Surface::Window => 0.070,
            Surface::View => 0.065,
            Surface::Headerbar | Surface::Sidebar => 0.085,
            Surface::SecondarySidebar => 0.080,
            Surface::Dialog | Surface::Popover => 0.095,
            Surface::Card => 0.090,
            Surface::Cover => 0.085,
        }
    }
}

impl DesktopPalette {
    fn from_theme(input: &ThemeInput) -> Self {
        let accent = input.accent.map(Oklch::from_rgb);
        let tint = |base, surface| tint_surface(base, accent, surface, input.custom, input.dark);
        let window_bg = tint(input.window_bg, Surface::Window);
        let view_bg = tint(input.view_bg, Surface::View);
        let headerbar_bg = tint(input.headerbar_bg, Surface::Headerbar);
        let sidebar_bg = tint(input.sidebar_bg, Surface::Sidebar);
        let secondary_sidebar_bg = tint(input.secondary_sidebar_bg, Surface::SecondarySidebar);
        let dialog_bg = tint(input.dialog_bg, Surface::Dialog);
        let popover_bg = tint(input.popover_bg, Surface::Popover);
        let card_bg = input
            .card_bg
            .and_then(|(rgb, alpha)| (alpha >= 0.999).then(|| tint(rgb, Surface::Card)));
        let (accent_bg, accent_fg, accent_color) = accent_colors(input, accent, window_bg, view_bg);
        let view_lab = Oklch::from_rgb(view_bg);
        let cover_l = if input.dark {
            (view_lab.l + 0.055).clamp(0.22, 0.34)
        } else {
            (view_lab.l - 0.07).clamp(0.84, 0.93)
        };
        let cover_base = Oklch {
            l: cover_l,
            c: view_lab.c,
            h: view_lab.h,
        }
        .to_rgb();
        let cover_bg = tint(cover_base, Surface::Cover);
        Self {
            window_bg,
            view_bg,
            headerbar_bg,
            sidebar_bg,
            secondary_sidebar_bg,
            dialog_bg,
            popover_bg,
            card_bg,
            accent_bg,
            accent_fg,
            accent_color,
            cover_bg,
        }
    }

    fn css(&self) -> String {
        let mut css = String::new();
        let mut color = |name: &str, value: u32| {
            css.push_str(&format!("@define-color {name} #{value:06x};\n"));
        };
        color("window_bg_color", self.window_bg);
        color("view_bg_color", self.view_bg);
        color("headerbar_bg_color", self.headerbar_bg);
        color("headerbar_backdrop_color", self.headerbar_bg);
        color("sidebar_bg_color", self.sidebar_bg);
        color("sidebar_backdrop_color", self.sidebar_bg);
        color("secondary_sidebar_bg_color", self.secondary_sidebar_bg);
        color(
            "secondary_sidebar_backdrop_color",
            self.secondary_sidebar_bg,
        );
        color("dialog_bg_color", self.dialog_bg);
        color("popover_bg_color", self.popover_bg);
        color("thumbnail_bg_color", self.cover_bg);
        color("accent_bg_color", self.accent_bg);
        color("accent_fg_color", self.accent_fg);
        color("accent_color", self.accent_color);
        color("lx_cover_bg", self.cover_bg);
        if let Some(card_bg) = self.card_bg {
            color("card_bg_color", card_bg);
        }
        css
    }
}

/// Keeps a surface at the theme's lightness while softening its tint: custom
/// theme colours keep their hue up to the cap, neutral stock surfaces receive
/// a faint accent tint.
fn tint_surface(
    base: u32,
    accent: Option<Oklch>,
    surface: Surface,
    custom: bool,
    dark: bool,
) -> u32 {
    let base = Oklch::from_rgb(base);
    let Some(accent) = accent else {
        return Oklch {
            l: base.l,
            c: 0.0,
            h: 0.0,
        }
        .to_rgb();
    };
    let cap = surface.max_chroma();
    let (c, h) = if custom && base.c >= CUSTOM_TINT_THRESHOLD {
        (base.c.min(cap), base.h)
    } else {
        let factor = if dark {
            surface.tint_factor()
        } else {
            surface.tint_factor() * 0.55
        };
        let min = if dark { 0.0035 } else { 0.0020 };
        ((accent.c * factor).clamp(min, cap), accent.h)
    };
    Oklch { l: base.l, c, h }.to_rgb()
}

fn accent_colors(
    input: &ThemeInput,
    accent: Option<Oklch>,
    window_bg: u32,
    view_bg: u32,
) -> (u32, u32, u32) {
    let Some(raw) = accent else {
        let accent_bg = if input.dark {
            Oklch {
                l: 0.78,
                c: 0.0,
                h: 0.0,
            }
            .to_rgb()
        } else {
            Oklch {
                l: 0.40,
                c: 0.0,
                h: 0.0,
            }
            .to_rgb()
        };
        let accent_fg = pick_foreground(accent_bg, 0.0);
        let source = Oklch {
            l: if input.dark { 0.82 } else { 0.35 },
            c: 0.0,
            h: 0.0,
        };
        return (
            accent_bg,
            accent_fg,
            readable_accent(source, window_bg, view_bg),
        );
    };
    let cap = if input.dark {
        ACCENT_MAX_CHROMA_DARK
    } else {
        ACCENT_MAX_CHROMA_LIGHT
    };
    let target_l = if input.dark {
        raw.l.clamp(0.72, 0.86)
    } else {
        raw.l.clamp(0.58, 0.74)
    };
    let accent_bg = Oklch {
        l: target_l,
        c: raw.c.min(cap),
        h: raw.h,
    }
    .to_rgb();
    let accent_fg = input
        .accent_fg_hint
        .filter(|hint| contrast_ratio(*hint, accent_bg) >= 4.5)
        .unwrap_or_else(|| pick_foreground(accent_bg, raw.h));
    let accent_color = input
        .accent_color_hint
        .filter(|hint| {
            contrast_ratio(*hint, window_bg) >= 4.5 && contrast_ratio(*hint, view_bg) >= 4.5
        })
        .unwrap_or_else(|| {
            let source = Oklch {
                l: if input.dark {
                    raw.l.clamp(0.78, 0.90)
                } else {
                    raw.l.clamp(0.32, 0.48)
                },
                c: raw.c.min(cap),
                h: raw.h,
            };
            readable_accent(source, window_bg, view_bg)
        });
    (accent_bg, accent_fg, accent_color)
}

fn pick_foreground(background: u32, hue: f64) -> u32 {
    let dark = Oklch {
        l: 0.16,
        c: 0.012,
        h: hue,
    }
    .to_rgb();
    let light = Oklch {
        l: 0.97,
        c: 0.010,
        h: hue,
    }
    .to_rgb();
    if contrast_ratio(dark, background) >= contrast_ratio(light, background) {
        dark
    } else {
        light
    }
}

fn readable_accent(source: Oklch, window_bg: u32, view_bg: u32) -> u32 {
    let first = contrast_color(source, window_bg, 4.5);
    if contrast_ratio(first, view_bg) >= 4.5 {
        first
    } else {
        contrast_color(source, view_bg, 4.5)
    }
}

fn rgba_parts(rgba: &gtk::gdk::RGBA) -> (u32, f64) {
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u32;
    let rgb = channel(rgba.red()) << 16 | channel(rgba.green()) << 8 | channel(rgba.blue());
    (rgb, f64::from(rgba.alpha()))
}

#[allow(deprecated)] // StyleContext remains the only API to resolve named theme colours.
fn lookup_color(context: &gtk::StyleContext, name: &str) -> Option<(u32, f64)> {
    context.lookup_color(name).map(|color| rgba_parts(&color))
}

fn max_channel_diff(a: u32, b: u32) -> i32 {
    let channels = |value: u32| {
        [
            ((value >> 16) & 0xff) as i32,
            ((value >> 8) & 0xff) as i32,
            (value & 0xff) as i32,
        ]
    };
    let a = channels(a);
    let b = channels(b);
    (0..3).map(|i| (a[i] - b[i]).abs()).max().unwrap_or(0)
}

struct StockColors {
    window: u32,
    view: u32,
    headerbar: u32,
    sidebar: u32,
    secondary_sidebar: u32,
    dialog: u32,
    popover: u32,
    card_alpha: f64,
}

fn stock_colors(dark: bool) -> StockColors {
    if dark {
        StockColors {
            window: 0x222226,
            view: 0x1d1d20,
            headerbar: 0x2e2e32,
            sidebar: 0x2e2e32,
            secondary_sidebar: 0x28282c,
            dialog: 0x36363a,
            popover: 0x36363a,
            card_alpha: 0.08,
        }
    } else {
        StockColors {
            window: 0xfafafb,
            view: 0xffffff,
            headerbar: 0xffffff,
            sidebar: 0xebebed,
            secondary_sidebar: 0xf3f3f5,
            dialog: 0xfafafb,
            popover: 0xffffff,
            card_alpha: 1.0,
        }
    }
}

/// Reads the resolved colours of the current system GTK/Libadwaita theme.
#[allow(deprecated)]
fn read_system() -> ThemeInput {
    let style = adw::StyleManager::default();
    let dark = style.is_dark();
    let stock = stock_colors(dark);
    let context = gtk::Label::new(None).style_context();
    let rgb_or = |name: &str, fallback: u32| {
        lookup_color(&context, name)
            .map(|(rgb, _)| rgb)
            .unwrap_or(fallback)
    };
    let window_bg = rgb_or("window_bg_color", stock.window);
    let view_bg = rgb_or("view_bg_color", stock.view);
    let headerbar_bg = rgb_or("headerbar_bg_color", stock.headerbar);
    let sidebar_bg = rgb_or("sidebar_bg_color", stock.sidebar);
    let secondary_sidebar_bg = rgb_or("secondary_sidebar_bg_color", stock.secondary_sidebar);
    let dialog_bg = rgb_or("dialog_bg_color", stock.dialog);
    let popover_bg = rgb_or("popover_bg_color", stock.popover);
    let card_bg = lookup_color(&context, "card_bg_color");
    let custom = [
        (window_bg, stock.window),
        (view_bg, stock.view),
        (headerbar_bg, stock.headerbar),
        (sidebar_bg, stock.sidebar),
        (secondary_sidebar_bg, stock.secondary_sidebar),
        (dialog_bg, stock.dialog),
        (popover_bg, stock.popover),
    ]
    .into_iter()
    .any(|(resolved, expected)| max_channel_diff(resolved, expected) > 8)
        || card_bg.is_some_and(|(_, alpha)| (alpha - stock.card_alpha).abs() > 0.05);

    let supports_accent = style.is_system_supports_accent_colors();
    let resolved_accent = lookup_color(&context, "accent_bg_color").map(|(rgb, _)| rgb);
    let system_accent = rgba_parts(&style.accent_color_rgba()).0;
    let stock_accent = rgba_parts(&adw::AccentColor::Blue.to_standalone_rgba(dark)).0;
    let candidate = resolved_accent.or(if supports_accent {
        Some(system_accent)
    } else {
        None
    });
    let accent_present = candidate.is_some_and(|rgb| {
        Oklch::from_rgb(rgb).c >= ACCENT_MIN_CHROMA
            && (supports_accent || custom || max_channel_diff(rgb, stock_accent) > 14)
    });
    let accent = if accent_present { candidate } else { None };
    let accent_fg_hint = lookup_color(&context, "accent_fg_color").map(|(rgb, _)| rgb);
    let accent_color_hint = lookup_color(&context, "accent_color").map(|(rgb, _)| rgb);

    ThemeInput {
        dark,
        custom,
        accent,
        accent_fg_hint,
        accent_color_hint,
        window_bg,
        view_bg,
        headerbar_bg,
        sidebar_bg,
        secondary_sidebar_bg,
        dialog_bg,
        popover_bg,
        card_bg,
    }
}

/// Installs the derived desktop palette and keeps it in sync with theme and
/// accent changes.
pub(crate) fn install() {
    let Some(_) = gtk::gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    let apply: Rc<dyn Fn()> = {
        let provider = provider.clone();
        Rc::new(move || {
            if let Some(display) = gtk::gdk::Display::default() {
                gtk::style_context_remove_provider_for_display(&display, &provider);
            }
            // Read the system theme with our override detached so a rebuild
            // never reads back the palette it generated itself.
            let input = read_system();
            let palette = DesktopPalette::from_theme(&input);
            provider.load_from_string(&palette.css());
            if let Some(display) = gtk::gdk::Display::default() {
                gtk::style_context_add_provider_for_display(&display, &provider, PROVIDER_PRIORITY);
            }
        })
    };
    apply();

    let style = adw::StyleManager::default();
    for connect in [0, 1, 2, 3, 4] {
        let apply = apply.clone();
        match connect {
            0 => {
                style.connect_accent_color_notify(move |_| apply());
            }
            1 => {
                style.connect_accent_color_rgba_notify(move |_| apply());
            }
            2 => {
                style.connect_color_scheme_notify(move |_| apply());
            }
            3 => {
                style.connect_dark_notify(move |_| apply());
            }
            _ => {
                style.connect_system_supports_accent_colors_notify(move |_| apply());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(dark: bool, accent: Option<u32>, custom: bool) -> ThemeInput {
        let stock = stock_colors(dark);
        ThemeInput {
            dark,
            custom,
            accent,
            accent_fg_hint: None,
            accent_color_hint: None,
            window_bg: stock.window,
            view_bg: stock.view,
            headerbar_bg: stock.headerbar,
            sidebar_bg: stock.sidebar,
            secondary_sidebar_bg: stock.secondary_sidebar,
            dialog_bg: stock.dialog,
            popover_bg: stock.popover,
            card_bg: None,
        }
    }

    #[test]
    fn grayscale_fallback_has_no_tint_and_readable_buttons() {
        for dark in [true, false] {
            let palette = DesktopPalette::from_theme(&input(dark, None, false));
            for color in [
                palette.window_bg,
                palette.view_bg,
                palette.headerbar_bg,
                palette.sidebar_bg,
                palette.dialog_bg,
                palette.popover_bg,
                palette.accent_bg,
                palette.accent_color,
                palette.cover_bg,
            ] {
                assert!(
                    Oklch::from_rgb(color).c <= 0.002,
                    "color {color:06x} is tinted"
                );
            }
            assert!(contrast_ratio(palette.accent_fg, palette.accent_bg) >= 4.5);
        }
    }

    #[test]
    fn stock_theme_gets_a_light_accent_tint_without_losing_lightness() {
        let mut theme = input(true, Some(0x9141ac), false);
        theme.accent_fg_hint = Some(0xffffff);
        let palette = DesktopPalette::from_theme(&theme);
        let window = Oklch::from_rgb(palette.window_bg);
        assert!(window.c > 0.006 && window.c <= 0.016);
        assert!((window.l - Oklch::from_rgb(0x222226).l).abs() < 0.01);
        let accent = Oklch::from_rgb(palette.accent_bg);
        assert!(accent.c <= ACCENT_MAX_CHROMA_DARK);
        assert!(contrast_ratio(palette.accent_fg, palette.accent_bg) >= 4.5);
        // The saturated stock accent must not stay white-on-dark purple.
        assert_ne!(palette.accent_fg, 0xffffff);
    }

    #[test]
    fn custom_theme_colours_are_preserved_when_soft() {
        let mut theme = input(true, Some(0xdbbce6), true);
        theme.window_bg = 0x1d181e;
        theme.view_bg = 0x161217;
        theme.sidebar_bg = 0x231e25;
        theme.dialog_bg = 0x1d181e;
        theme.popover_bg = 0x231e25;
        theme.headerbar_bg = 0x1d181e;
        theme.secondary_sidebar_bg = 0x1d181e;
        theme.accent_fg_hint = Some(0x4e3759);
        let palette = DesktopPalette::from_theme(&theme);
        assert_eq!(palette.window_bg, 0x1d181e);
        assert_eq!(palette.sidebar_bg, 0x231e25);
        assert_eq!(palette.accent_bg, 0xdbbce6);
        assert_eq!(palette.accent_fg, 0x4e3759);
    }

    #[test]
    fn overly_saturated_theme_surfaces_are_softened() {
        let mut theme = input(true, Some(0xdbbce6), true);
        theme.window_bg = 0x401040;
        let palette = DesktopPalette::from_theme(&theme);
        // 8-bit rounding can nudge the reconstructed chroma slightly above
        // the requested cap.
        assert!(Oklch::from_rgb(palette.window_bg).c <= 0.017);
    }
}
