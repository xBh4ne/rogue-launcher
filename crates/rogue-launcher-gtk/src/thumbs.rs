// SPDX-License-Identifier: GPL-3.0-or-later

//! Cover thumbnail cache for the grid and the list.
//!
//! Store covers are 600x900 (or larger) images. Handing the original to every
//! `GtkPicture` keeps one full size texture per tile: a few hundred games cost
//! hundreds of megabytes of RAM even when most tiles are off screen. Tiles
//! only need their display size, so covers are decoded once on a small worker
//! pool, scaled, and stored in the thumbnail cache. Subsequent starts load the
//! cached thumbnail directly.
//!
//! The originals are never modified: only cached, scaled files reach
//! `GtkPicture`, and a failed thumbnail falls back to the original.

use std::collections::HashSet;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use image::ImageFormat;
use image::codecs::jpeg::JpegEncoder;

use rogue_launcher_core::util::fnv1a_hex;

use std::sync::mpsc::Sender as MpscSender;

use crate::jobs::{CoverTarget, Job, Sender};

const WORKERS: usize = 3;
const JPEG_QUALITY: u8 = 86;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
struct ThumbRequest {
    target: CoverTarget,
    generation: u64,
    source: PathBuf,
    width: u32,
    height: u32,
}

type ThumbKey = (CoverTarget, u64, PathBuf, u32, u32);

/// Handle to the thumbnail worker pool. Dropping it stops the workers.
pub struct ThumbPool {
    tx: MpscSender<ThumbRequest>,
    /// Requests currently queued or decoding. Pause/resume and reload paths
    /// often ask for the same tile twice in quick succession; without this
    /// two workers would decode the identical cover concurrently and race
    /// on the cache rename.
    inflight: Arc<Mutex<HashSet<ThumbKey>>>,
}

impl ThumbPool {
    pub fn start(cache_dir: PathBuf, jobs: Sender) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<ThumbRequest>();
        let rx = Arc::new(Mutex::new(rx));
        let inflight: Arc<Mutex<HashSet<ThumbKey>>> = Arc::new(Mutex::new(HashSet::new()));
        for _ in 0..WORKERS {
            let rx = rx.clone();
            let jobs = jobs.clone();
            let cache_dir = cache_dir.clone();
            let inflight = inflight.clone();
            std::thread::Builder::new()
                .name("rogue-launcher-thumb".into())
                .spawn(move || {
                    loop {
                        let request = match rx.lock() {
                            Ok(guard) => guard.recv(),
                            Err(poison) => poison.into_inner().recv(),
                        };
                        let Ok(request) = request else {
                            // The UI dropped the pool: stop the worker.
                            return;
                        };
                        let path = ensure_thumbnail(
                            &cache_dir,
                            &request.source,
                            request.width,
                            request.height,
                        );
                        if path.is_none() {
                            tracing::debug!(
                                "thumbnail generation failed for {} (falling back to the original)",
                                request.source.display()
                            );
                        }
                        let _ = jobs.send(Job::CoverThumb {
                            target: request.target.clone(),
                            generation: request.generation,
                            path,
                        });
                        if let Ok(mut set) = inflight.lock() {
                            set.remove(&(
                                request.target,
                                request.generation,
                                request.source.clone(),
                                request.width,
                                request.height,
                            ));
                        }
                    }
                })
                .ok();
        }
        Self { tx, inflight }
    }

    pub fn request(
        &self,
        target: CoverTarget,
        generation: u64,
        source: &Path,
        width: u32,
        height: u32,
    ) {
        let width = width.max(1);
        let height = height.max(1);
        let key: ThumbKey = (
            target.clone(),
            generation,
            source.to_path_buf(),
            width,
            height,
        );
        if let Ok(mut set) = self.inflight.lock()
            && !set.insert(key.clone())
        {
            return;
        }
        if self
            .tx
            .send(ThumbRequest {
                target,
                generation,
                source: source.to_path_buf(),
                width,
                height,
            })
            .is_err()
            && let Ok(mut set) = self.inflight.lock()
        {
            set.remove(&key);
        }
    }
}

/// Returns a cache path for the given cover and size, generating it when
/// needed. `None` means the caller should fall back to the original file.
pub(crate) fn ensure_thumbnail(
    cache_dir: &Path,
    source: &Path,
    width: u32,
    height: u32,
) -> Option<PathBuf> {
    let Ok(meta) = fs::metadata(source) else {
        tracing::warn!("cover not found: {}", source.display());
        return None;
    };
    let source_len = meta.len();
    let source_mtime = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    // The path hash is stable (it groups all variants of one cover), the
    // variant changes when the file is replaced so stale thumbs can be pruned.
    let path_hash = fnv1a_hex(&source.display().to_string());
    let variant = format!("{source_mtime}-{source_len}");
    let prefix = format!("{path_hash}-{variant}");
    let dir = cache_dir;
    let find_cached = |extension: &str| -> Option<PathBuf> {
        let path = dir.join(format!("{prefix}-{width}x{height}.{extension}"));
        (fs::metadata(&path).is_ok_and(|meta| meta.len() > 0)).then_some(path)
    };
    for extension in ["jpg", "png"] {
        if let Some(path) = find_cached(extension) {
            return Some(path);
        }
    }

    let image = match image::ImageReader::open(source)
        .and_then(|reader| reader.with_guessed_format())
        .and_then(|reader| reader.decode().ok().ok_or(std::io::Error::other("decode")))
    {
        Ok(image) => image,
        Err(error) => {
            tracing::warn!("cover decode failed for {}: {error}", source.display());
            return None;
        }
    };
    // Always hand GtkPicture a decoded, static file. Returning the original
    // for small images also returned animated WebP/GIF files, which GtkPicture
    // cannot render: it silently substitutes a broken-image icon instead.
    // Never enlarge, though: small covers keep their own resolution.
    let ratio = (width as f64 / image.width() as f64)
        .min(height as f64 / image.height() as f64)
        .min(1.0);
    let target_width = (image.width() as f64 * ratio).round().max(1.0) as u32;
    let target_height = (image.height() as f64 * ratio).round().max(1.0) as u32;
    let thumbnail = image.resize(
        target_width,
        target_height,
        image::imageops::FilterType::Triangle,
    );
    let (extension, format) = if thumbnail.color().has_alpha() {
        ("png", ImageFormat::Png)
    } else {
        ("jpg", ImageFormat::Jpeg)
    };
    let mut bytes = Cursor::new(Vec::new());
    let encoded = if format == ImageFormat::Jpeg {
        JpegEncoder::new_with_quality(&mut bytes, JPEG_QUALITY).encode_image(&thumbnail)
    } else {
        thumbnail.write_to(&mut bytes, ImageFormat::Png)
    };
    if encoded.is_err() {
        return None;
    }
    if fs::create_dir_all(dir).is_err() {
        return None;
    }
    let path = dir.join(format!("{prefix}-{width}x{height}.{extension}"));
    let tmp = dir.join(format!(
        ".{prefix}-{width}x{height}.{}.{}.tmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    if fs::write(&tmp, bytes.into_inner()).is_err() {
        let _ = fs::remove_file(&tmp);
        return None;
    }
    if fs::rename(&tmp, &path).is_err() {
        let _ = fs::remove_file(&tmp);
        return None;
    }
    remove_stale(dir, &path_hash, width, height, &path);
    Some(path)
}

/// Drops thumbnails generated from an older version of the same cover (the
/// file name embeds the source mtime and length).
fn remove_stale(dir: &Path, path_hash: &str, width: u32, height: u32, keep: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let stem = format!("{path_hash}-");
    let size = format!("-{width}x{height}.");
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.starts_with(&stem) && name.contains(&size) && entry.path() != keep {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_cover(path: &Path, width: u32, height: u32) {
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x % 255) as u8, (y % 255) as u8, 120])
        });
        image.save(path).unwrap();
    }

    #[test]
    fn generates_and_reuses_a_scaled_thumbnail() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("cover.png");
        write_cover(&source, 600, 900);
        let cache = dir.path().join("cache");

        let first = ensure_thumbnail(&cache, &source, 180, 270).expect("thumbnail");
        assert!(first.starts_with(&cache));
        assert!(first.is_file());
        let size = image::image_dimensions(&first).unwrap();
        assert!(size.0 <= 180 && size.1 <= 270);

        let second = ensure_thumbnail(&cache, &source, 180, 270).expect("cached thumbnail");
        assert_eq!(first, second);
    }

    #[test]
    fn small_covers_still_get_a_static_thumbnail() {
        // A source smaller than the requested size must not be passed through
        // unchanged: animated WebP/GIF files would reach GtkPicture, which
        // replaces them with a broken-image icon.
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("small.png");
        write_cover(&source, 120, 180);
        let cache = dir.path().join("cache");
        let thumb = ensure_thumbnail(&cache, &source, 180, 270).expect("thumbnail");
        assert!(thumb.starts_with(&cache));
        assert!(thumb.is_file());
        let size = image::image_dimensions(&thumb).unwrap();
        assert!(size.0 <= 120 && size.1 <= 180);
        assert_eq!(thumb, ensure_thumbnail(&cache, &source, 180, 270).unwrap());
    }
}
