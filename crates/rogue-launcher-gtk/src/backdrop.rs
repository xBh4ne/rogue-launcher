// SPDX-License-Identifier: GPL-3.0-or-later

//! Blurred 16:9 backdrops for the Big Picture interface.
//!
//! A portrait cover cannot fill a television screen without either cropping it
//! to a tiny strip or showing it stretched. Instead the cover is cropped to
//! 16:9, downscaled and blurred once in a worker thread, then cached as a small
//! JPEG. GTK only has to display a 480x270 texture, so changing game is cheap
//! even on a 4K television and the UI thread never decodes an image.

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender as MpscSender, channel};
use std::time::UNIX_EPOCH;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, RgbImage};

use rogue_launcher_core::util::fnv1a_hex;

use crate::dynamic_theme::Palette;
use crate::jobs::{Job, Sender};

const BACKDROP_WIDTH: u32 = 480;
const BACKDROP_HEIGHT: u32 = 270;
const JPEG_QUALITY: u8 = 82;
const BLUR_RADIUS: usize = 10;
/// Bump when the rendering changes so old cached art is regenerated.
const RENDER_VERSION: u32 = 4;
/// Hard budget for the backdrop cache: thousands of tiny JPEGs fit easily.
const CACHE_BUDGET: u64 = 192 * 1024 * 1024;

/// Bump when the Home blur rendering changes.
const HOME_BLUR_VERSION: u32 = 7;

#[derive(Debug)]
struct Request {
    game_id: String,
    generation: u64,
    source: PathBuf,
}

/// A single background worker. Backdrop generation is infrequent (only when
/// the selection changes) and the results are cached, so one worker is enough
/// and cannot starve the cover thumbnail pool.
pub struct BackdropPool {
    tx: MpscSender<Request>,
}

/// Same pipeline as [`BackdropPool`], but fed with the wide hero artwork. The
/// Home screen shows the result through a glass sheet on the left, so the title
/// and the Play pill sit on a soft, blurred ground.
pub struct HomeBlurPool {
    tx: MpscSender<Request>,
}

/// Extracts the two dominant colours of a cover for the flat Library backdrop.
/// Covers are small, so this runs on its own coalescing worker and never blocks
/// the UI thread.
pub struct PalettePool {
    tx: MpscSender<Request>,
}

#[derive(Clone, Copy)]
enum Kind {
    Backdrop,
    HomeBlur,
    Palette,
}

fn spawn_worker(cache_dir: PathBuf, jobs: Sender, kind: Kind) -> MpscSender<Request> {
    let (tx, rx) = channel::<Request>();
    let name = match kind {
        Kind::Backdrop => "rogue-launcher-backdrop",
        Kind::HomeBlur => "rogue-launcher-home-blur",
        Kind::Palette => "rogue-launcher-palette",
    };
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            loop {
                let Ok(mut request) = rx.recv() else {
                    return;
                };
                // While the previous artwork is being decoded the selection may
                // have moved several times. Drop the stale requests and only
                // prepare the latest one: navigating quickly must not build a
                // backlog of backgrounds nobody will see.
                while let Ok(newer) = rx.try_recv() {
                    request = newer;
                }
                let job = match kind {
                    Kind::Backdrop => Job::Backdrop {
                        game_id: request.game_id,
                        generation: request.generation,
                        path: ensure_backdrop(&cache_dir, &request.source),
                    },
                    Kind::HomeBlur => Job::HomeBlur {
                        game_id: request.game_id,
                        generation: request.generation,
                        path: ensure_home_blur(&cache_dir, &request.source),
                    },
                    Kind::Palette => Job::CoverColors {
                        game_id: request.game_id,
                        generation: request.generation,
                        palette: cover_theme(&request.source),
                    },
                };
                if jobs.send(job).is_err() {
                    return;
                }
            }
        })
        .ok();
    tx
}

impl BackdropPool {
    pub fn start(cache_dir: PathBuf, jobs: Sender) -> Self {
        Self {
            tx: spawn_worker(cache_dir, jobs, Kind::Backdrop),
        }
    }

    pub fn request(&self, game_id: &str, generation: u64, source: &Path) {
        let _ = self.tx.send(Request {
            game_id: game_id.to_string(),
            generation,
            source: source.to_path_buf(),
        });
    }
}

impl HomeBlurPool {
    pub fn start(cache_dir: PathBuf, jobs: Sender) -> Self {
        Self {
            tx: spawn_worker(cache_dir, jobs, Kind::HomeBlur),
        }
    }

    pub fn request(&self, game_id: &str, generation: u64, source: &Path) {
        let _ = self.tx.send(Request {
            game_id: game_id.to_string(),
            generation,
            source: source.to_path_buf(),
        });
    }
}

impl PalettePool {
    pub fn start(jobs: Sender) -> Self {
        Self {
            tx: spawn_worker(PathBuf::new(), jobs, Kind::Palette),
        }
    }

    pub fn request(&self, game_id: &str, generation: u64, source: &Path) {
        let _ = self.tx.send(Request {
            game_id: game_id.to_string(),
            generation,
            source: source.to_path_buf(),
        });
    }
}

/// Drops the least recently used backdrops when the cache grows too large.
/// Runs on a worker thread when the interface is first opened.
pub fn prune(cache_dir: &Path) {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return;
    };
    let mut files = Vec::new();
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let modified = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        total += meta.len();
        files.push((modified, meta.len(), entry.path()));
    }
    if total <= CACHE_BUDGET {
        return;
    }
    files.sort_by_key(|(modified, _, _)| *modified);
    for (_, len, path) in files {
        if total <= CACHE_BUDGET {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

/// Decodes a cover once and derives the per-game Big Picture palette.
/// This runs on the palette worker.
fn cover_theme(source: &Path) -> Option<Palette> {
    let image = image::ImageReader::open(source)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    Palette::from_image(&image)
}

fn ensure_backdrop(cache_dir: &Path, source: &Path) -> Option<PathBuf> {
    let meta = fs::metadata(source).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    let key = format!(
        "v{RENDER_VERSION}-{}-{modified}-{}",
        fnv1a_hex(&source.display().to_string()),
        meta.len()
    );
    let path = cache_dir.join(format!("{key}.jpg"));
    if fs::metadata(&path).is_ok_and(|meta| meta.len() > 0) {
        return Some(path);
    }

    let image = image::ImageReader::open(source)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let backdrop = render(&image)?;
    let mut bytes = Cursor::new(Vec::new());
    JpegEncoder::new_with_quality(&mut bytes, JPEG_QUALITY)
        .encode_image(&backdrop)
        .ok()?;
    fs::create_dir_all(cache_dir).ok()?;
    let tmp = cache_dir.join(format!(".{key}-{}.tmp", std::process::id()));
    fs::write(&tmp, bytes.into_inner()).ok()?;
    if fs::rename(&tmp, &path).is_err() {
        let _ = fs::remove_file(&tmp);
        return None;
    }
    Some(path)
}

/// Blurred hero variant for the Home glass sheet. The right edge fades to
/// transparent so it dissolves into the sharp hero instead of showing a seam.
fn ensure_home_blur(cache_dir: &Path, source: &Path) -> Option<PathBuf> {
    let meta = fs::metadata(source).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    let key = format!(
        "hero-v{HOME_BLUR_VERSION}-{}-{modified}-{}",
        fnv1a_hex(&source.display().to_string()),
        meta.len()
    );
    let path = cache_dir.join(format!("{key}.png"));
    if fs::metadata(&path).is_ok_and(|meta| meta.len() > 0) {
        return Some(path);
    }

    let image = image::ImageReader::open(source)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let blurred = render(&image)?;
    // The frosted sheet must show the *same* region the sharp hero shows under
    // it: the left part of the artwork. Re-cropping the centre (as it used to)
    // made the blur look like a clone of another part of the image. Crop the
    // left sheet here, then fade its right edge into the hero.
    const SHEET_FRACTION: f64 = 0.58;
    // Long, eased dissolve: a short linear ramp read as a visible seam between
    // the frosted sheet and the sharp hero.
    const FADE_START: f64 = 0.46;
    const FADE_END: f64 = 0.98;
    let sheet_w =
        ((blurred.width() as f64 * SHEET_FRACTION).round() as u32).clamp(1, blurred.width());
    let sheet = image::imageops::crop_imm(&blurred, 0, 0, sheet_w, blurred.height()).to_image();
    let mut rgba = DynamicImage::ImageRgb8(sheet).to_rgba8();
    let width = rgba.width().max(1) as f64;
    for (x, _y, pixel) in rgba.enumerate_pixels_mut() {
        let position = x as f64 / width;
        if position > FADE_START {
            let t = ((FADE_END - position) / (FADE_END - FADE_START)).clamp(0.0, 1.0);
            // smoothstep: soft start and end, no hard edge where the sheet meets
            // the sharp artwork.
            let alpha = t * t * (3.0 - 2.0 * t);
            pixel[3] = (pixel[3] as f64 * alpha).round() as u8;
        }
    }

    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(rgba)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .ok()?;
    fs::create_dir_all(cache_dir).ok()?;
    let tmp = cache_dir.join(format!(".{key}-{}.tmp", std::process::id()));
    fs::write(&tmp, bytes.into_inner()).ok()?;
    if fs::rename(&tmp, &path).is_err() {
        let _ = fs::remove_file(&tmp);
        return None;
    }
    Some(path)
}

/// Center-crops to 16:9, downscales and applies a separable box blur. At this
/// resolution the blur costs about a millisecond, and upscaling the result on
/// the GPU produces a soft, console-like backdrop without doing per-frame work.
fn render(source: &DynamicImage) -> Option<RgbImage> {
    let (width, height) = (source.width(), source.height());
    if width == 0 || height == 0 {
        return None;
    }
    let ratio = BACKDROP_WIDTH as f64 / BACKDROP_HEIGHT as f64;
    let (crop_w, crop_h) = if width as f64 / height as f64 > ratio {
        ((height as f64 * ratio).round() as u32, height)
    } else {
        (width, (width as f64 / ratio).round() as u32)
    };
    let x = (width - crop_w) / 2;
    let y = (height - crop_h) / 2;
    let cropped = source.crop_imm(x, y, crop_w.max(1), crop_h.max(1));
    let small = cropped
        .resize_exact(BACKDROP_WIDTH, BACKDROP_HEIGHT, FilterType::Triangle)
        .to_rgb8();
    let mut blurred = box_blur(&small, BLUR_RADIUS);
    // Real cover art can be very bright. Darken it and blend a little of the
    // application's night-blue palette in, so even neon artwork stays discreet
    // and the accent colour remains the only vivid blue on screen.
    const TINT: [u16; 3] = [10, 16, 30];
    for pixel in blurred.pixels_mut() {
        for channel in 0..3 {
            let mixed = (pixel[channel] as u16 * 3 + TINT[channel]) / 4;
            pixel[channel] = (mixed * 188 / 255) as u8;
        }
    }
    Some(blurred)
}

/// Separable box blur with a sliding window: O(width * height) per pass and no
/// allocation per pixel. The image is small, so this stays well under a
/// millisecond on any machine that can run the launcher.
fn box_blur(source: &RgbImage, radius: usize) -> RgbImage {
    if radius == 0 {
        return source.clone();
    }
    let (width, height) = (source.width() as usize, source.height() as usize);
    let mut horizontal = RgbImage::new(width as u32, height as u32);
    let mut vertical = RgbImage::new(width as u32, height as u32);
    let window = (radius * 2 + 1) as u32;

    for y in 0..height {
        let mut sums = [0u32; 3];
        let first = source.get_pixel(0, y as u32);
        for channel in 0..3 {
            sums[channel] += first[channel] as u32 * (radius as u32 + 1);
        }
        for x in 1..=radius.min(width - 1) {
            let pixel = source.get_pixel(x as u32, y as u32);
            for channel in 0..3 {
                sums[channel] += pixel[channel] as u32;
            }
        }
        for x in 0..width {
            let pixel = horizontal.get_pixel_mut(x as u32, y as u32);
            for channel in 0..3 {
                pixel[channel] = (sums[channel] / window) as u8;
            }
            let leaving = x.saturating_sub(radius);
            let entering = (x + radius + 1).min(width - 1);
            let leave = source.get_pixel(leaving as u32, y as u32);
            let enter = source.get_pixel(entering as u32, y as u32);
            for channel in 0..3 {
                sums[channel] = sums[channel]
                    .saturating_sub(leave[channel] as u32)
                    .saturating_add(enter[channel] as u32);
            }
        }
    }

    for x in 0..width {
        let mut sums = [0u32; 3];
        let first = horizontal.get_pixel(x as u32, 0);
        for channel in 0..3 {
            sums[channel] += first[channel] as u32 * (radius as u32 + 1);
        }
        for y in 1..=radius.min(height - 1) {
            let pixel = horizontal.get_pixel(x as u32, y as u32);
            for channel in 0..3 {
                sums[channel] += pixel[channel] as u32;
            }
        }
        for y in 0..height {
            let pixel = vertical.get_pixel_mut(x as u32, y as u32);
            for channel in 0..3 {
                pixel[channel] = (sums[channel] / window) as u8;
            }
            let leaving = y.saturating_sub(radius);
            let entering = (y + radius + 1).min(height - 1);
            let leave = horizontal.get_pixel(x as u32, leaving as u32);
            let enter = horizontal.get_pixel(x as u32, entering as u32);
            for channel in 0..3 {
                sums[channel] = sums[channel]
                    .saturating_sub(leave[channel] as u32)
                    .saturating_add(enter[channel] as u32);
            }
        }
    }

    vertical
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backdrop_is_cropped_to_sixteen_by_nine() {
        let source = DynamicImage::ImageRgb8(RgbImage::from_fn(600, 900, |x, y| {
            image::Rgb([(x % 255) as u8, (y % 255) as u8, 90])
        }));
        let rendered = render(&source).expect("backdrop");
        assert_eq!((rendered.width(), rendered.height()), (480, 270));
    }

    #[test]
    fn cached_backdrop_is_reused() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("cover.png");
        RgbImage::from_fn(240, 360, |x, y| {
            image::Rgb([(x % 255) as u8, (y % 255) as u8, 60])
        })
        .save(&source)
        .unwrap();
        let cache = dir.path().join("cache");
        let first = ensure_backdrop(&cache, &source).expect("backdrop");
        assert!(first.is_file());
        let second = ensure_backdrop(&cache, &source).expect("cached backdrop");
        assert_eq!(first, second);
    }
}
