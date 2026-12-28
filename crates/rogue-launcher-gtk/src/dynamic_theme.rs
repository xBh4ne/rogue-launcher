// SPDX-License-Identifier: GPL-3.0-or-later

//! Per-game Big Picture palette.
//!
//! The extraction runs on the palette worker once per cover. The GTK main loop
//! only interpolates the resulting roles in OKLab and rewrites a tiny named
//! colour provider, so navigating a large library never decodes artwork here.

use std::collections::HashMap;

use image::DynamicImage;

/// Maximum OKLCH chroma for any generated role. Very saturated neon covers are
/// deliberately softened so the interface keeps its dark, restrained base.
const DYNAMIC_MAX_CHROMA: f64 = 0.13;
/// Fraction of the default palette mixed into every generated role.
const DYNAMIC_BLEND: f64 = 0.16;
/// WCAG AA for normal text and generated component outlines.
const DYNAMIC_MIN_CONTRAST: f64 = 4.5;
const DYNAMIC_MIN_COMPONENT_CONTRAST: f64 = 3.0;
const SAMPLE_SIZE: u32 = 48;
/// Material-style HCT-ish tones, expressed as OKLCH lightness. `bg` is the
/// page backdrop, `surface` the cards/rows and `surface_high` the controls.
const BG_TONE: f64 = 0.17;
const SURFACE_TONE: f64 = 0.24;
const SURFACE_HIGH_TONE: f64 = 0.30;
const SCRIM_TONE: f64 = 0.12;
const ON_SURFACE_CHROMA: f64 = 0.014;
/// Global-search scrim: dark, with a restrained amount of cover hue. Dark
/// enough to read as its own surface, never pure black.
const SEARCH_BG_TONE: f64 = 0.25;
const SEARCH_BG_CHROMA: f64 = 0.55;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// Page backdrop, darker than `surface` but never pure black.
    pub bg: u32,
    pub primary: u32,
    pub primary_focus: u32,
    pub on_primary: u32,
    pub primary_container: u32,
    pub on_primary_container: u32,
    pub secondary: u32,
    pub on_secondary: u32,
    pub surface: u32,
    pub surface_high: u32,
    pub on_surface: u32,
    pub on_surface_muted: u32,
    /// Secondary text role (tone ~80), used for subtitles and metadata.
    pub on_surface_variant: u32,
    pub outline: u32,
    pub scrim: u32,
    /// Light outer focus ring, guaranteed >= 3:1 against the surface.
    pub focus_ring: u32,
    /// Dark inner separator, guaranteed >= 3:1 against the button fill.
    pub focus_ring_inner: u32,
    /// Semantic status colours. Material keeps error tones recognisable
    /// instead of deriving them from the cover hue.
    pub error: u32,
    pub warning: u32,
    /// Mean luminance of the sampled artwork, cached with the palette so the
    /// detail scrim can adapt without decoding the cover on the main thread.
    pub artwork_luma: f64,
}

impl Default for Palette {
    /// Neutral, monochrome palette used without a guide game. Dark grey, not
    /// black and not the old mid-grey: bg tone ~11, surface ~14, text ~95/80.
    fn default() -> Self {
        Self {
            bg: 0x1b1b1d,
            primary: 0xd0d0d4,
            primary_focus: 0xe4e4e8,
            on_primary: 0x1b1b1d,
            primary_container: 0x3a3a3e,
            on_primary_container: 0xececf0,
            secondary: 0x8f8f95,
            on_secondary: 0x1b1b1d,
            surface: 0x262628,
            surface_high: 0x323235,
            on_surface: 0xf2f2f4,
            on_surface_muted: 0xc8c8cc,
            on_surface_variant: 0xc8c8cc,
            outline: 0xa0a0a6,
            scrim: 0x0c0c0e,
            focus_ring: 0xf4f4f6,
            focus_ring_inner: 0x1b1b1d,
            error: 0xff8a80,
            warning: 0xffc46b,
            artwork_luma: 0.0,
        }
    }
}

impl Palette {
    pub fn from_image(image: &DynamicImage) -> Option<Self> {
        // One downscale feeds both the source-colour binning and the luma
        // sample (each used to resize the full cover again on its own).
        let small = image
            .resize_exact(
                SAMPLE_SIZE,
                SAMPLE_SIZE,
                image::imageops::FilterType::Triangle,
            )
            .to_rgb8();
        let source = source_color(&small)?;
        let mut palette = Self::from_source(source);
        palette.artwork_luma = sample_luma(&small);
        Some(palette)
    }

    fn from_source(source: Oklch) -> Self {
        let base = Self::default();
        let hue = source.h;
        let chroma = source.c.clamp(0.018, DYNAMIC_MAX_CHROMA);

        let primary = role(
            Oklch {
                l: 0.74,
                c: (chroma * 0.82).clamp(0.025, 0.095),
                h: hue,
            },
            base.primary,
        );
        let primary_focus = role(
            Oklch {
                l: 0.81,
                c: (chroma * 0.82).clamp(0.025, 0.095),
                h: hue,
            },
            base.primary_focus,
        );
        let primary_container = role(
            Oklch {
                l: 0.30,
                c: (chroma * 0.56).clamp(0.012, 0.065),
                h: hue,
            },
            base.primary_container,
        );
        let secondary = role(
            Oklch {
                l: 0.66,
                c: (chroma * 0.38).clamp(0.010, 0.045),
                h: hue,
            },
            base.secondary,
        );
        let bg = role(
            Oklch {
                l: BG_TONE,
                c: (chroma * 0.10).clamp(0.002, 0.014),
                h: hue,
            },
            base.bg,
        );
        let surface = role(
            Oklch {
                l: SURFACE_TONE,
                c: (chroma * 0.12).clamp(0.004, 0.020),
                h: hue,
            },
            base.surface,
        );
        let (focus_ring, focus_ring_inner) = focus_ring_colors(primary, surface, hue);
        let surface_high = role(
            Oklch {
                l: SURFACE_HIGH_TONE,
                c: (chroma * 0.20).clamp(0.005, 0.032),
                h: hue,
            },
            base.surface_high,
        );
        let outline = role(
            Oklch {
                l: 0.79,
                c: (chroma * 0.62).clamp(0.028, 0.100),
                h: hue,
            },
            base.outline,
        );
        let scrim = role(
            Oklch {
                l: SCRIM_TONE,
                c: (chroma * 0.08).clamp(0.002, 0.012),
                h: hue,
            },
            base.scrim,
        );

        let on_primary = contrast_color(
            Oklch {
                l: 0.17,
                c: (chroma * 0.18).clamp(0.005, 0.025),
                h: hue,
            },
            primary,
            DYNAMIC_MIN_CONTRAST,
        );
        let on_primary_container = contrast_color(
            Oklch {
                l: 0.93,
                c: (chroma * 0.24).clamp(0.006, 0.035),
                h: hue,
            },
            primary_container,
            DYNAMIC_MIN_CONTRAST,
        );
        let on_secondary = contrast_color(
            Oklch {
                l: 0.17,
                c: 0.006,
                h: hue,
            },
            secondary,
            DYNAMIC_MIN_CONTRAST,
        );
        let on_surface = contrast_color(
            Oklch {
                l: 0.96,
                c: ON_SURFACE_CHROMA,
                h: hue,
            },
            surface,
            DYNAMIC_MIN_CONTRAST,
        );
        let on_surface_variant = contrast_color(
            Oklch {
                l: 0.82,
                c: ON_SURFACE_CHROMA,
                h: hue,
            },
            surface,
            DYNAMIC_MIN_CONTRAST,
        );
        let outline = ensure_contrast_rgb(outline, surface, DYNAMIC_MIN_COMPONENT_CONTRAST);

        Self {
            bg,
            primary,
            primary_focus,
            on_primary,
            primary_container,
            on_primary_container,
            secondary,
            on_secondary,
            surface,
            surface_high,
            on_surface,
            on_surface_muted: on_surface_variant,
            on_surface_variant,
            outline,
            scrim,
            focus_ring,
            focus_ring_inner,
            error: base.error,
            warning: base.warning,
            artwork_luma: 0.0,
        }
    }

    /// Very dark, slightly tinted background for the fullscreen search overlay.
    pub fn search_background(&self) -> u32 {
        let source = Oklch::from_rgb(self.primary);
        Oklch {
            l: SEARCH_BG_TONE,
            c: (source.c * SEARCH_BG_CHROMA).clamp(0.002, 0.05),
            h: source.h,
        }
        .to_rgb()
    }

    /// Variables used only inside the search overlay, so scrolling the results
    /// never repaints the Home palette underneath. The overlay reads the whole
    /// set from the focused cover, so its background and controls always belong
    /// to the same palette.
    pub fn search_css(self) -> String {
        format!(
            "@define-color dyn_search_surface #{:06x};\n\
             @define-color dyn_search_surface_high #{:06x};\n\
             @define-color dyn_search_on_surface #{:06x};\n\
             @define-color dyn_search_on_surface_muted #{:06x};\n\
             @define-color dyn_search_outline #{:06x};\n\
             @define-color dyn_search_scrim #{:06x};\n\
             @define-color dyn_search_focus_ring #{:06x};\n\
             @define-color dyn_search_primary #{:06x};\n\
             @define-color dyn_search_on_primary #{:06x};\n",
            self.search_background(),
            self.surface_high,
            self.on_surface,
            self.on_surface_muted,
            self.outline,
            self.scrim,
            self.focus_ring,
            self.primary,
            self.on_primary,
        )
    }

    pub fn lerp(self, other: Self, progress: f64) -> Self {
        let progress = progress.clamp(0.0, 1.0);
        let mix = |a: u32, b: u32| mix_oklab(a, b, progress);
        Self {
            bg: mix(self.bg, other.bg),
            primary: mix(self.primary, other.primary),
            primary_focus: mix(self.primary_focus, other.primary_focus),
            on_primary: mix(self.on_primary, other.on_primary),
            primary_container: mix(self.primary_container, other.primary_container),
            on_primary_container: mix(self.on_primary_container, other.on_primary_container),
            secondary: mix(self.secondary, other.secondary),
            on_secondary: mix(self.on_secondary, other.on_secondary),
            surface: mix(self.surface, other.surface),
            surface_high: mix(self.surface_high, other.surface_high),
            on_surface: mix(self.on_surface, other.on_surface),
            on_surface_muted: mix(self.on_surface_muted, other.on_surface_muted),
            on_surface_variant: mix(self.on_surface_variant, other.on_surface_variant),
            outline: mix(self.outline, other.outline),
            scrim: mix(self.scrim, other.scrim),
            focus_ring: mix(self.focus_ring, other.focus_ring),
            focus_ring_inner: mix(self.focus_ring_inner, other.focus_ring_inner),
            error: mix(self.error, other.error),
            warning: mix(self.warning, other.warning),
            artwork_luma: self.artwork_luma + (other.artwork_luma - self.artwork_luma) * progress,
        }
    }

    pub fn to_css(self) -> String {
        format!(
            "@define-color dyn_bg #{:06x};\n\
             @define-color dyn_primary #{:06x};\n\
             @define-color dyn_primary_focus #{:06x};\n\
             @define-color dyn_on_primary #{:06x};\n\
             @define-color dyn_primary_container #{:06x};\n\
             @define-color dyn_on_primary_container #{:06x};\n\
             @define-color dyn_secondary #{:06x};\n\
             @define-color dyn_on_secondary #{:06x};\n\
             @define-color dyn_surface #{:06x};\n\
             @define-color dyn_surface_high #{:06x};\n\
             @define-color dyn_on_surface #{:06x};\n\
             @define-color dyn_on_surface_muted #{:06x};\n\
             @define-color dyn_on_surface_variant #{:06x};\n\
             @define-color dyn_outline #{:06x};\n\
             @define-color dyn_scrim #{:06x};\n\
             @define-color dyn_focus_ring #{:06x};\n\
             @define-color dyn_focus_ring_inner #{:06x};\n\
             @define-color dyn_error #{:06x};\n\
             @define-color dyn_warning #{:06x};\n",
            self.bg,
            self.primary,
            self.primary_focus,
            self.on_primary,
            self.primary_container,
            self.on_primary_container,
            self.secondary,
            self.on_secondary,
            self.surface,
            self.surface_high,
            self.on_surface,
            self.on_surface_muted,
            self.on_surface_variant,
            self.outline,
            self.scrim,
            self.focus_ring,
            self.focus_ring_inner,
            self.error,
            self.warning,
        )
    }
}

/// Outer ring is light and must read against the dark surface; inner ring is
/// whatever contrasts with the button fill. With sand-coloured primaries no
/// single colour can do both, hence the two-level ring.
fn focus_ring_colors(primary: u32, surface: u32, hue: f64) -> (u32, u32) {
    let outer = contrast_color(
        Oklch {
            l: 0.96,
            c: 0.012,
            h: hue,
        },
        surface,
        DYNAMIC_MIN_COMPONENT_CONTRAST,
    );
    let inner = contrast_color(
        Oklch {
            l: 0.16,
            c: 0.010,
            h: hue,
        },
        primary,
        DYNAMIC_MIN_COMPONENT_CONTRAST,
    );
    (outer, inner)
}

fn role(generated: Oklch, fallback: u32) -> u32 {
    mix_oklab(generated.to_rgb(), fallback, DYNAMIC_BLEND)
}

pub(crate) fn contrast_color(generated: Oklch, background: u32, minimum: f64) -> u32 {
    let mut color = generated;
    let background_luma = relative_luminance(background);
    let direction = if background_luma > 0.42 { -1.0 } else { 1.0 };
    for _ in 0..24 {
        let rgb = color.to_rgb();
        if contrast_ratio(rgb, background) >= minimum {
            return rgb;
        }
        color.l = (color.l + direction * 0.045).clamp(0.0, 1.0);
        if color.l <= 0.001 || color.l >= 0.999 {
            color.c = 0.0;
        }
    }
    color.to_rgb()
}

fn ensure_contrast_rgb(foreground: u32, background: u32, minimum: f64) -> u32 {
    if contrast_ratio(foreground, background) >= minimum {
        return foreground;
    }
    let mut color = Oklch::from_rgb(foreground);
    let direction = if relative_luminance(background) > 0.42 {
        -1.0
    } else {
        1.0
    };
    for _ in 0..20 {
        color.l = (color.l + direction * 0.05).clamp(0.0, 1.0);
        color.c *= 0.92;
        let rgb = color.to_rgb();
        if contrast_ratio(rgb, background) >= minimum {
            return rgb;
        }
    }
    color.to_rgb()
}

/// Mean OKLab lightness of the artwork, sampled once on the worker together
/// with the palette. Used by the detail scrim to stay discreet on dark art and
/// slightly stronger on bright art.
fn sample_luma(small: &image::RgbImage) -> f64 {
    let mut sum = 0.0;
    for pixel in small.pixels() {
        let rgb = u32::from_be_bytes([0, pixel[0], pixel[1], pixel[2]]);
        sum += Oklab::from_rgb(rgb).l;
    }
    sum / (SAMPLE_SIZE * SAMPLE_SIZE) as f64
}

fn source_color(small: &image::RgbImage) -> Option<Oklch> {
    let mut bins: HashMap<u16, (f64, f64, f64, f64)> = HashMap::new();
    let mut all_weight = 0.0;
    let mut all = (0.0, 0.0, 0.0);
    for pixel in small.pixels() {
        let rgb = u32::from_be_bytes([0, pixel[0], pixel[1], pixel[2]]);
        let color = Oklch::from_rgb(rgb);
        if color.l < 0.08 || color.l > 0.94 || color.c < 0.025 {
            continue;
        }
        let key =
            ((pixel[0] >> 4) as u16) << 8 | ((pixel[1] >> 4) as u16) << 4 | (pixel[2] >> 4) as u16;
        let weight = 1.0 + color.c * 5.0;
        let entry = bins.entry(key).or_insert((0.0, 0.0, 0.0, 0.0));
        entry.0 += weight;
        entry.1 += pixel[0] as f64 * weight;
        entry.2 += pixel[1] as f64 * weight;
        entry.3 += pixel[2] as f64 * weight;
        all_weight += weight;
        all.0 += pixel[0] as f64 * weight;
        all.1 += pixel[1] as f64 * weight;
        all.2 += pixel[2] as f64 * weight;
    }
    let (r, g, b) = if let Some((_, (weight, r, g, b))) =
        bins.into_iter().max_by(|a, b| a.1.0.total_cmp(&b.1.0))
    {
        let weight = weight.max(1.0);
        (r / weight, g / weight, b / weight)
    } else if all_weight > 0.0 {
        (all.0 / all_weight, all.1 / all_weight, all.2 / all_weight)
    } else {
        return None;
    };
    let rgb = (r.round().clamp(0.0, 255.0) as u32) << 16
        | (g.round().clamp(0.0, 255.0) as u32) << 8
        | b.round().clamp(0.0, 255.0) as u32;
    let source = Oklch::from_rgb(rgb);
    (source.c >= 0.018).then_some(source)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Oklch {
    pub(crate) l: f64,
    pub(crate) c: f64,
    pub(crate) h: f64,
}

impl Oklch {
    pub(crate) fn from_rgb(rgb: u32) -> Self {
        let lab = Oklab::from_rgb(rgb);
        let c = lab.a.hypot(lab.b);
        let h = if c < 1e-6 {
            0.0
        } else {
            lab.b.atan2(lab.a).to_degrees().rem_euclid(360.0)
        };
        Self { l: lab.l, c, h }
    }

    pub(crate) fn to_rgb(self) -> u32 {
        let radians = self.h.to_radians();
        let mut chroma = self.c.clamp(0.0, DYNAMIC_MAX_CHROMA);
        for _ in 0..12 {
            let lab = Oklab {
                l: self.l.clamp(0.0, 1.0),
                a: chroma * radians.cos(),
                b: chroma * radians.sin(),
            };
            if let Some(rgb) = lab.try_to_rgb() {
                return rgb;
            }
            chroma *= 0.82;
        }
        Oklab {
            l: self.l.clamp(0.0, 1.0),
            a: 0.0,
            b: 0.0,
        }
        .try_to_rgb()
        .unwrap_or(0)
    }
}

#[derive(Clone, Copy)]
struct Oklab {
    l: f64,
    a: f64,
    b: f64,
}

impl Oklab {
    fn from_rgb(rgb: u32) -> Self {
        let r = srgb_to_linear(((rgb >> 16) & 0xff) as f64 / 255.0);
        let g = srgb_to_linear(((rgb >> 8) & 0xff) as f64 / 255.0);
        let b = srgb_to_linear((rgb & 0xff) as f64 / 255.0);
        let l = 0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b;
        let m = 0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b;
        let s = 0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b;
        let l_ = l.cbrt();
        let m_ = m.cbrt();
        let s_ = s.cbrt();
        Self {
            l: 0.210_454_255_3 * l_ + 0.793_617_785_0 * m_ - 0.004_072_046_8 * s_,
            a: 1.977_998_495_1 * l_ - 2.428_592_205_0 * m_ + 0.450_593_709_9 * s_,
            b: 0.025_904_037_1 * l_ + 0.782_771_766_2 * m_ - 0.808_675_766_0 * s_,
        }
    }

    fn try_to_rgb(self) -> Option<u32> {
        let l_ = self.l + 0.396_337_777_4 * self.a + 0.215_803_757_3 * self.b;
        let m_ = self.l - 0.105_561_345_8 * self.a - 0.063_854_172_8 * self.b;
        let s_ = self.l - 0.089_484_177_5 * self.a - 1.291_485_548_0 * self.b;
        let l = l_ * l_ * l_;
        let m = m_ * m_ * m_;
        let s = s_ * s_ * s_;
        let r = 4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s;
        let g = -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s;
        let b = -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701_0 * s;
        // A round trip through OKLab can overshoot a channel by a few ULPs
        // (especially for saturated primaries). Accept that and clamp instead
        // of dropping the hue and falling back to grey.
        const EPSILON: f64 = 1e-4;
        if !(-EPSILON..=1.0 + EPSILON).contains(&r)
            || !(-EPSILON..=1.0 + EPSILON).contains(&g)
            || !(-EPSILON..=1.0 + EPSILON).contains(&b)
        {
            return None;
        }
        Some(
            ((linear_to_srgb(r).clamp(0.0, 1.0) * 255.0).round() as u32) << 16
                | ((linear_to_srgb(g).clamp(0.0, 1.0) * 255.0).round() as u32) << 8
                | (linear_to_srgb(b).clamp(0.0, 1.0) * 255.0).round() as u32,
        )
    }
}

fn mix_oklab(a: u32, b: u32, t: f64) -> u32 {
    if t <= 0.0 || a == b {
        return a;
    }
    if t >= 1.0 {
        return b;
    }
    let a = Oklab::from_rgb(a);
    let b = Oklab::from_rgb(b);
    let mixed = Oklab {
        l: a.l + (b.l - a.l) * t,
        a: a.a + (b.a - a.a) * t,
        b: a.b + (b.b - a.b) * t,
    };
    mixed.try_to_rgb().unwrap_or_else(|| {
        let fallback = Oklch {
            l: mixed.l,
            c: 0.0,
            h: 0.0,
        };
        fallback.to_rgb()
    })
}

fn srgb_to_linear(value: f64) -> f64 {
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(value: f64) -> f64 {
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

fn relative_luminance(rgb: u32) -> f64 {
    let r = srgb_to_linear(((rgb >> 16) & 0xff) as f64 / 255.0);
    let g = srgb_to_linear(((rgb >> 8) & 0xff) as f64 / 255.0);
    let b = srgb_to_linear((rgb & 0xff) as f64 / 255.0);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

pub(crate) fn contrast_ratio(a: u32, b: u32) -> f64 {
    let a = relative_luminance(a);
    let b = relative_luminance(b);
    let (light, dark) = if a > b { (a, b) } else { (b, a) };
    (light + 0.05) / (dark + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_palette_meets_text_contrast() {
        let p = Palette::default();
        assert!(contrast_ratio(p.on_primary, p.primary) >= 4.5);
        assert!(contrast_ratio(p.on_primary_container, p.primary_container) >= 4.5);
        assert!(contrast_ratio(p.on_surface, p.surface) >= 4.5);
        assert!(contrast_ratio(p.on_surface_muted, p.surface) >= 4.5);
        assert!(contrast_ratio(p.outline, p.surface) >= 3.0);
    }

    #[test]
    fn neutral_palette_is_dark_monochrome_and_readable() {
        let p = Palette::default();
        for color in [p.bg, p.surface, p.surface_high, p.primary] {
            let lab = Oklch::from_rgb(color);
            assert!(lab.c <= 0.02, "neutral palette must stay monochrome");
        }
        let bg_tone = Oklab::from_rgb(p.bg).l;
        assert!(bg_tone > 0.20 && bg_tone < 0.26, "bg is a dark grey");
        assert!(Oklab::from_rgb(p.on_surface).l >= 0.94);
        assert!(contrast_ratio(p.on_surface_variant, p.surface) >= 4.5);
        assert!(contrast_ratio(p.on_surface, p.bg) >= 4.5);
    }

    #[test]
    fn generated_surfaces_are_not_near_black() {
        for primary in [0xd8c3ad, 0x000000, 0xffffff, 0xff2020, 0x102060] {
            let palette = Palette {
                primary,
                ..Palette::default()
            };
            let p = Palette::from_source(Oklch::from_rgb(primary));
            assert!(Oklab::from_rgb(p.bg).l > 0.12);
            assert!(Oklab::from_rgb(p.surface).l > 0.18);
            assert!(Oklab::from_rgb(p.surface_high).l > 0.24);
            assert!(contrast_ratio(p.on_surface_variant, p.surface) >= 4.5);
            let _ = palette;
        }
    }

    #[test]
    fn search_background_stays_dark_and_tinted() {
        for primary in [0xd8c3ad, 0x000000, 0xffffff, 0xff2020, 0x102060] {
            let palette = Palette {
                primary,
                ..Palette::default()
            };
            let background = palette.search_background();
            let oklch = Oklch::from_rgb(background);
            assert!(oklch.l <= 0.30, "background must stay dark");
            assert!(oklch.l >= 0.15, "background must not be pure black");
        }
        for primary in [0xd8c3ad, 0xff2020, 0x102060] {
            let palette = Palette {
                primary,
                ..Palette::default()
            };
            let chroma = Oklch::from_rgb(palette.search_background()).c;
            assert!(
                chroma >= 0.01,
                "background must keep a hint of the cover hue for {primary:06x}"
            );
        }
    }

    #[test]
    fn focus_rings_contrast_with_fill_and_surface() {
        let surface = 0x05070d;
        for primary in [
            0xd8c3ad, // sand, like Potato Please
            0x000000, 0xffffff, 0xff2020, 0x102060,
        ] {
            let (outer, inner) = focus_ring_colors(primary, surface, 30.0);
            assert!(
                contrast_ratio(outer, surface) >= DYNAMIC_MIN_COMPONENT_CONTRAST,
                "outer ring must read on the surface for {primary:06x}"
            );
            assert!(
                contrast_ratio(inner, primary) >= DYNAMIC_MIN_COMPONENT_CONTRAST,
                "inner ring must read on the fill for {primary:06x}"
            );
        }
    }

    #[test]
    fn lerp_is_stable_at_ends() {
        let a = Palette::default();
        let b = Palette {
            primary: 0xcc3344,
            ..a
        };
        assert_eq!(a.lerp(b, 0.0), a);
        assert_eq!(a.lerp(b, 1.0), b);
    }
}
