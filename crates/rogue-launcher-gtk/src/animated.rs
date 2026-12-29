// SPDX-License-Identifier: GPL-3.0-or-later

//! Animated cover decoding and playback, off the main thread.
//!
//! Decoding a whole animation up front and keeping every frame in memory made
//! large covers (hundreds of frames, 100+ MB each) slow to start and heavy on
//! RAM. Frames are now decoded once into a compact on-disk cache and played
//! back by streaming them from that file: starting an animation costs one
//! frame read, memory stays bounded, and scrolling does not stall while a
//! multi-hundred-megabyte buffer is loaded.
//!
//! Playback runs at 30-50 fps. Frames are stepped with a virtual clock because
//! gdk-pixbuf's animation iterator is time based; advancing it with the wall
//! clock in a decode loop stores duplicate frames and makes animations look
//! frozen.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use gtk::gdk::{MemoryFormat, MemoryTexture};
use gtk::gdk_pixbuf::prelude::*;
use gtk::gdk_pixbuf::{InterpType, Pixbuf, PixbufLoader};
use image::AnimationDecoder;
use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::imageops::FilterType;

use rogue_launcher_core::util::fnv1a_hex;

use crate::jobs::{CoverFrame, Job, Sender};

const MIN_DELAY: Duration = Duration::from_millis(20);
/// Guarantee at least 30 frames per second: a slower source delay is shortened
/// to this interval. Faster frames keep their own delay down to `MIN_DELAY`.
const MAX_FRAME_INTERVAL: Duration = Duration::from_millis(1000 / 30);
const CACHE_VERSION: u8 = 3;
const CACHE_MAGIC: &[u8; 4] = b"LXAF";
const CACHE_MAX_BYTES: u64 = 1536 * 1024 * 1024;
const PRUNE_EVERY: u64 = 8;
/// Absolute guard against a corrupt header requesting an absurd allocation.
const MAX_CACHED_FRAMES: u32 = 20_000;

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);
static SAVE_COUNTER: AtomicU64 = AtomicU64::new(0);
static ACTIVE_BUILDS: LazyLock<Mutex<HashSet<PathBuf>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

/// Marks a frame cache that a worker is currently streaming and writing, so
/// the background warmer does not decode the same cover in parallel.
struct ActiveBuildGuard(PathBuf);

impl ActiveBuildGuard {
    fn acquire(path: PathBuf) -> Self {
        if let Ok(mut active) = ACTIVE_BUILDS.lock() {
            active.insert(path.clone());
        }
        Self(path)
    }
}

impl Drop for ActiveBuildGuard {
    fn drop(&mut self) {
        if let Ok(mut active) = ACTIVE_BUILDS.lock() {
            active.remove(&self.0);
        }
    }
}

fn build_active(path: &Path) -> bool {
    ACTIVE_BUILDS
        .lock()
        .is_ok_and(|active| active.contains(path))
}

/// Unique id for one animation worker, used by the UI to release its budget
/// slot when the worker exits.
pub fn next_token() -> u64 {
    NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImageAnimation {
    WebP,
    Gif,
    Apng,
}

fn image_animation(path: &Path) -> Option<ImageAnimation> {
    let ext = path.extension().and_then(|ext| ext.to_str())?;
    if ext.eq_ignore_ascii_case("webp") {
        Some(ImageAnimation::WebP)
    } else if ext.eq_ignore_ascii_case("gif") {
        Some(ImageAnimation::Gif)
    } else if ext.eq_ignore_ascii_case("png") && png_has_animation(path) {
        Some(ImageAnimation::Apng)
    } else {
        None
    }
}

/// True for formats that may contain more than one frame.
pub fn is_animated_path(path: &Path) -> bool {
    image_animation(path).is_some()
}

/// APNG detection opens and walks the file; tiles ask about the same cover
/// repeatedly (enqueue, refresh, manager previews), so memoize by
/// path+size+mtime. Bounded: the whole cache is dropped past 512 entries.
fn png_has_animation(path: &Path) -> bool {
    type ApngCache = HashMap<(PathBuf, u64, i64), bool>;
    static CACHE: Mutex<Option<ApngCache>> = Mutex::new(None);
    let stamp = std::fs::metadata(path).ok().map(|meta| {
        (
            meta.len(),
            meta.modified()
                .ok()
                .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos() as i64)
                .unwrap_or(0),
        )
    });
    let key = stamp.map(|(len, mtime)| (path.to_path_buf(), len, mtime));
    if let Some(key) = &key
        && let Ok(cache) = CACHE.lock()
        && let Some(cache) = cache.as_ref()
        && let Some(&hit) = cache.get(key)
    {
        return hit;
    }
    let result = png_has_animation_uncached(path);
    if let Some(key) = key
        && let Ok(mut cache) = CACHE.lock()
    {
        let cache = cache.get_or_insert_with(HashMap::new);
        if cache.len() > 512 {
            cache.clear();
        }
        cache.insert(key, result);
    }
    result
}

fn png_has_animation_uncached(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut reader = BufReader::new(file);
    let mut signature = [0u8; 8];
    if reader.read_exact(&mut signature).is_err() || signature != SIGNATURE {
        return false;
    }
    // Walk the chunks instead of scanning a fixed window: a large metadata
    // chunk can put `acTL` well beyond the first few kilobytes.
    loop {
        let mut header = [0u8; 8];
        if reader.read_exact(&mut header).is_err() {
            return false;
        }
        let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        let kind = &header[4..8];
        if kind == b"acTL" {
            return true;
        }
        if kind == b"IDAT" || kind == b"IEND" || length > 64 * 1024 * 1024 {
            return false;
        }
        if reader
            .seek(SeekFrom::Current(i64::from(length) + 4))
            .is_err()
        {
            return false;
        }
    }
}

/// Invalidates any worker currently streaming this tile and returns the new
/// generation that the next worker must use.
pub fn invalidate(generation: &Arc<AtomicU64>) -> u64 {
    generation.fetch_add(1, Ordering::SeqCst) + 1
}

/// Location of one frame inside a cache file.
struct CachedFrame {
    offset: u64,
    delay: Duration,
}

/// Header and frame directory of a cache file, read without loading pixels.
struct CacheIndex {
    width: i32,
    height: i32,
    stride: usize,
    has_alpha: bool,
    frames: Vec<CachedFrame>,
}

/// Starts streaming frames for one tile. The worker stops as soon as the
/// tile generation changes or the main loop drops the receiver. `max_fps`
/// caps the frame rate for small previews; `token` is reported back with
/// [`Job::AnimationReady`] and [`Job::AnimationEnded`].
#[allow(clippy::too_many_arguments)]
pub fn spawn_with_fps_limit(
    game_id: String,
    path: PathBuf,
    generation: Arc<AtomicU64>,
    my_generation: u64,
    tx: Sender,
    width: i32,
    height: i32,
    max_fps: u32,
    token: u64,
    cache_dir: PathBuf,
) {
    let tx_end = tx.clone();
    std::thread::spawn(move || {
        struct EndGuard {
            token: u64,
            tx: Sender,
        }
        impl Drop for EndGuard {
            fn drop(&mut self) {
                let _ = self.tx.send(Job::AnimationEnded { token: self.token });
            }
        }
        let _end = EndGuard { token, tx: tx_end };

        if width <= 0 || height <= 0 {
            return;
        }
        let Some(cache) = cache_file(&cache_dir, &path, width, height) else {
            return;
        };
        if let Some(index) = cache_index(&cache, width, height) {
            let _ = tx.send(Job::AnimationReady { token });
            play_cached(
                &game_id,
                &cache,
                &index,
                &generation,
                my_generation,
                &tx,
                max_fps,
            );
            return;
        }

        // No decoded cache yet: start playing the first loop straight from the
        // decoder instead of waiting for the entire animation to be decoded.
        // The same pass writes the frame cache, so later starts hit the fast
        // cached path above.
        let active = ActiveBuildGuard::acquire(cache.clone());
        let mut ready_sent = false;
        let mut streamed = false;
        if let Some(kind) = image_animation(&path) {
            match stream_live_and_cache(
                &game_id,
                &path,
                kind,
                width,
                height,
                &generation,
                my_generation,
                &tx,
                max_fps,
                &cache,
                token,
                &mut ready_sent,
            ) {
                Ok(()) => streamed = true,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => return,
                Err(error) => {
                    tracing::debug!("animation {} live stream failed: {error}", path.display());
                }
            }
        }
        drop(active);
        if streamed && let Some(index) = cache_index(&cache, width, height) {
            if !ready_sent {
                let _ = tx.send(Job::AnimationReady { token });
            }
            play_cached(
                &game_id,
                &cache,
                &index,
                &generation,
                my_generation,
                &tx,
                max_fps,
            );
            return;
        }
        if !ready_sent {
            let _ = tx.send(Job::AnimationReady { token });
        }
        tracing::debug!(
            "animation {} decoded with the gdk-pixbuf fallback",
            path.display()
        );
        play_gdk_animation(
            &game_id,
            &path,
            width,
            height,
            &generation,
            my_generation,
            &tx,
            max_fps,
        );
    });
}

/// Playback from the on-disk frame cache: one frame is read at a time, so a
/// long animation does not keep hundreds of megabytes in RAM and starts as
/// soon as its index is available.
#[allow(clippy::too_many_arguments)]
fn play_cached(
    game_id: &str,
    cache: &Path,
    index: &CacheIndex,
    generation: &Arc<AtomicU64>,
    my_generation: u64,
    tx: &Sender,
    max_fps: u32,
) {
    let Ok(mut file) = File::open(cache) else {
        return;
    };
    let frame_bytes = index.stride.saturating_mul(index.height.max(1) as usize);
    if frame_bytes == 0 {
        return;
    }
    let mut buffer = vec![0u8; frame_bytes];
    loop {
        for frame in &index.frames {
            if generation.load(Ordering::SeqCst) != my_generation {
                return;
            }
            if file.seek(SeekFrom::Start(frame.offset)).is_err()
                || file.read_exact(&mut buffer).is_err()
            {
                return;
            }
            let bytes =
                glib::Bytes::from_owned(std::mem::replace(&mut buffer, vec![0u8; frame_bytes]));
            if tx
                .send(Job::CoverFrame(CoverFrame {
                    game_id: game_id.to_string(),
                    generation: my_generation,
                    width: index.width,
                    height: index.height,
                    stride: index.stride,
                    has_alpha: index.has_alpha,
                    bytes,
                }))
                .is_err()
            {
                return;
            }
            if !sleep_until_stopped(
                playback_delay(frame.delay, max_fps),
                generation,
                my_generation,
            ) {
                return;
            }
        }
    }
}

/// Creates the texture on the GTK main thread from a worker-decoded frame.
/// The shared `glib::Bytes` is wrapped without copying.
pub fn texture_for(frame: CoverFrame) -> Option<MemoryTexture> {
    let expected = frame.stride.saturating_mul(frame.height.max(0) as usize);
    if frame.width <= 0 || frame.height <= 0 || frame.bytes.len() < expected {
        return None;
    }
    let format = if frame.has_alpha {
        MemoryFormat::R8g8b8a8
    } else {
        MemoryFormat::R8g8b8
    };
    Some(MemoryTexture::new(
        frame.width,
        frame.height,
        format,
        &frame.bytes,
        frame.stride,
    ))
}

/// Writes a frame cache incrementally while the worker streams its first loop
/// to the UI. Dropping it before [`Self::finish`] removes the incomplete file.
struct CacheFileWriter {
    tmp: PathBuf,
    cache: PathBuf,
    writer: Option<BufWriter<File>>,
    state: CacheWriteState,
    width: i32,
    height: i32,
    finished: bool,
}

impl CacheFileWriter {
    fn create(cache: &Path, width: i32, height: i32) -> std::io::Result<Self> {
        let dir = cache.parent().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "animation cache path has no parent",
            )
        })?;
        fs::create_dir_all(dir)?;
        let tmp = dir.join(format!(
            ".{}.{}.{}.tmp",
            cache
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("animation"),
            std::process::id(),
            NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)
        ));
        let file = File::create(&tmp)?;
        let mut writer = BufWriter::new(file);
        let header = (|| -> std::io::Result<()> {
            writer.write_all(CACHE_MAGIC)?;
            writer.write_all(&[CACHE_VERSION, 0])?;
            // width, height, stride and frame count are patched in finish().
            writer.write_all(&[0u8; 16])
        })();
        if let Err(error) = header {
            let _ = fs::remove_file(&tmp);
            return Err(error);
        }
        Ok(Self {
            tmp,
            cache: cache.to_path_buf(),
            writer: Some(writer),
            state: CacheWriteState::default(),
            width,
            height,
            finished: false,
        })
    }

    fn write_frame(
        &mut self,
        pixels: &[u8],
        stride: usize,
        has_alpha: bool,
        delay: Duration,
    ) -> std::io::Result<()> {
        let writer = self
            .writer
            .as_mut()
            .expect("cache writer is open until finish");
        write_frame(writer, pixels, stride, has_alpha, delay, &mut self.state)
    }

    fn finish(mut self) -> std::io::Result<()> {
        if self.state.count == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "animation has no frames",
            ));
        }
        let mut writer = self
            .writer
            .take()
            .expect("cache writer is open until finish");
        writer.flush()?;
        writer.seek(SeekFrom::Start(5))?;
        writer.write_all(&[u8::from(self.state.has_alpha)])?;
        writer.write_all(&(self.width as u32).to_le_bytes())?;
        writer.write_all(&(self.height as u32).to_le_bytes())?;
        writer.write_all(&(self.state.stride as u32).to_le_bytes())?;
        writer.write_all(&self.state.count.to_le_bytes())?;
        writer.flush()?;
        drop(writer);
        fs::rename(&self.tmp, &self.cache)?;
        self.finished = true;
        maintain_after_save(&self.cache, self.width, self.height);
        Ok(())
    }
}

impl Drop for CacheFileWriter {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        self.writer.take();
        let _ = fs::remove_file(&self.tmp);
    }
}

fn maintain_after_save(cache: &Path, width: i32, height: i32) {
    if SAVE_COUNTER
        .fetch_add(1, Ordering::Relaxed)
        .is_multiple_of(PRUNE_EVERY)
        && let Some(dir) = cache.parent()
    {
        // Only the current animation size is useful; stale sizes from an
        // older cover-size setting must not consume the cache budget.
        prune_cache(dir, CACHE_MAX_BYTES, Some((width, height)));
    }
}

/// Streams the first loop directly to the UI while writing the decoded frame
/// cache. The worker sends `AnimationReady` with the first frame, so playback
/// starts immediately even on a cache miss; later loops use [`play_cached`].
#[allow(clippy::too_many_arguments)]
fn stream_live_and_cache(
    game_id: &str,
    source: &Path,
    kind: ImageAnimation,
    width: i32,
    height: i32,
    generation: &Arc<AtomicU64>,
    my_generation: u64,
    tx: &Sender,
    max_fps: u32,
    cache: &Path,
    token: u64,
    ready_sent: &mut bool,
) -> std::io::Result<()> {
    match kind {
        ImageAnimation::WebP => stream_webp_live(
            game_id,
            source,
            width,
            height,
            generation,
            my_generation,
            tx,
            max_fps,
            cache,
            token,
            ready_sent,
        ),
        ImageAnimation::Gif | ImageAnimation::Apng => stream_image_live(
            game_id,
            source,
            kind,
            width,
            height,
            generation,
            my_generation,
            tx,
            max_fps,
            cache,
            token,
            ready_sent,
        ),
    }
}

fn announce_ready(tx: &Sender, token: u64, ready_sent: &mut bool) -> std::io::Result<()> {
    if !*ready_sent {
        tx.send(Job::AnimationReady { token })
            .map_err(|_| interrupted())?;
        *ready_sent = true;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn stream_webp_live(
    game_id: &str,
    source: &Path,
    width: i32,
    height: i32,
    generation: &Arc<AtomicU64>,
    my_generation: u64,
    tx: &Sender,
    max_fps: u32,
    cache_path: &Path,
    token: u64,
    ready_sent: &mut bool,
) -> std::io::Result<()> {
    let file_bytes = fs::read(source)?;
    let total = image_webp::WebPDecoder::new(Cursor::new(file_bytes.as_slice()))
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string()))?
        .num_frames() as usize;
    if total == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "no WebP frames",
        ));
    }
    let loader = PixbufLoader::new();
    loader.connect_size_prepared(move |loader, _, _| {
        loader.set_size(width, height);
    });
    loader
        .write(&file_bytes)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string()))?;
    loader
        .close()
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string()))?;
    let animation = loader
        .animation()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "no WebP animation"))?;
    let mut cache = CacheFileWriter::create(cache_path, width, height)?;
    let mut clock = SystemTime::now();
    let iter = animation.iter(Some(clock));
    for index in 0..total {
        if generation.load(Ordering::SeqCst) != my_generation {
            return Err(interrupted());
        }
        let started = Instant::now();
        let pixbuf = iter.pixbuf();
        let delay = iter
            .delay_time()
            .unwrap_or(Duration::from_millis(100))
            .max(Duration::from_millis(1));
        let (bytes, stride, has_alpha) = pixbuf_bytes(&pixbuf, width, height)?;
        announce_ready(tx, token, ready_sent)?;
        cache.write_frame(bytes.as_ref(), stride, has_alpha, delay)?;
        if tx
            .send(Job::CoverFrame(CoverFrame {
                game_id: game_id.to_string(),
                generation: my_generation,
                width,
                height,
                stride,
                has_alpha,
                bytes,
            }))
            .is_err()
        {
            return Err(interrupted());
        }
        if index + 1 < total {
            clock += delay + Duration::from_millis(1);
            iter.advance(clock);
        }
        let wait = playback_delay(delay, max_fps).saturating_sub(started.elapsed());
        if !wait.is_zero() && !sleep_until_stopped(wait, generation, my_generation) {
            return Err(interrupted());
        }
    }
    cache.finish()
}

#[allow(clippy::too_many_arguments)]
fn stream_image_live(
    game_id: &str,
    source: &Path,
    kind: ImageAnimation,
    width: i32,
    height: i32,
    generation: &Arc<AtomicU64>,
    my_generation: u64,
    tx: &Sender,
    max_fps: u32,
    cache_path: &Path,
    token: u64,
    ready_sent: &mut bool,
) -> std::io::Result<()> {
    let file = BufReader::new(File::open(source)?);
    let frames: Box<dyn Iterator<Item = image::ImageResult<image::Frame>>> = match kind {
        ImageAnimation::Gif => Box::new(
            GifDecoder::new(file)
                .map_err(|error| {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string())
                })?
                .into_frames(),
        ),
        ImageAnimation::Apng => Box::new(
            PngDecoder::new(file)
                .map_err(|error| {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string())
                })?
                .apng()
                .map_err(|error| {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string())
                })?
                .into_frames(),
        ),
        ImageAnimation::WebP => unreachable!(),
    };
    let mut cache = CacheFileWriter::create(cache_path, width, height)?;
    let mut count = 0usize;
    for frame in frames {
        if generation.load(Ordering::SeqCst) != my_generation {
            return Err(interrupted());
        }
        let started = Instant::now();
        let frame = frame.map_err(|error| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string())
        })?;
        let (numerator, denominator) = frame.delay().numer_denom_ms();
        let delay_ms = if denominator == 0 {
            100
        } else {
            (u64::from(numerator) / u64::from(denominator)).max(1)
        };
        let delay = Duration::from_millis(delay_ms);
        let buffer = frame.into_buffer();
        let resized =
            image::imageops::resize(&buffer, width as u32, height as u32, FilterType::Triangle);
        let stride = width as usize * 4;
        announce_ready(tx, token, ready_sent)?;
        cache.write_frame(resized.as_raw(), stride, true, delay)?;
        let bytes = glib::Bytes::from_owned(resized.into_raw());
        if tx
            .send(Job::CoverFrame(CoverFrame {
                game_id: game_id.to_string(),
                generation: my_generation,
                width,
                height,
                stride,
                has_alpha: true,
                bytes,
            }))
            .is_err()
        {
            return Err(interrupted());
        }
        count += 1;
        let wait = playback_delay(delay, max_fps).saturating_sub(started.elapsed());
        if !wait.is_zero() && !sleep_until_stopped(wait, generation, my_generation) {
            return Err(interrupted());
        }
    }
    if count == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "animation has no frames",
        ));
    }
    cache.finish()
}

// ---------------------------------------------------------------------------
// Decoding to the frame cache
// ---------------------------------------------------------------------------

/// Decodes the whole loop directly into the cache file, one frame at a time.
/// Memory use stays close to a single frame even for animations with hundreds
/// of frames.
fn decode_to_cache(
    source: &Path,
    width: i32,
    height: i32,
    generation: &Arc<AtomicU64>,
    my_generation: u64,
    cache: &Path,
) -> bool {
    let Some(kind) = image_animation(source) else {
        return false;
    };
    let Some(dir) = cache.parent() else {
        return false;
    };
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let tmp = dir.join(format!(
        ".{}.{}.{}.tmp",
        cache
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("animation"),
        std::process::id(),
        NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| -> std::io::Result<()> {
        let file = File::create(&tmp)?;
        let mut writer = BufWriter::new(file);
        writer.write_all(CACHE_MAGIC)?;
        writer.write_all(&[CACHE_VERSION, 0])?;
        // width, height, stride and frame count are patched at the end.
        writer.write_all(&[0u8; 16])?;

        let mut state = CacheWriteState::default();
        match kind {
            ImageAnimation::WebP => decode_webp_stream(
                source,
                width,
                height,
                generation,
                my_generation,
                &mut writer,
                &mut state,
            )?,
            ImageAnimation::Gif | ImageAnimation::Apng => decode_image_stream(
                source,
                kind,
                width,
                height,
                generation,
                my_generation,
                &mut writer,
                &mut state,
            )?,
        }
        if state.count == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "animation has no frames",
            ));
        }
        writer.flush()?;
        writer.seek(SeekFrom::Start(5))?;
        writer.write_all(&[u8::from(state.has_alpha)])?;
        writer.write_all(&(width as u32).to_le_bytes())?;
        writer.write_all(&(height as u32).to_le_bytes())?;
        writer.write_all(&(state.stride as u32).to_le_bytes())?;
        writer.write_all(&state.count.to_le_bytes())?;
        writer.flush()?;
        drop(writer);
        fs::rename(&tmp, cache)?;
        if SAVE_COUNTER
            .fetch_add(1, Ordering::Relaxed)
            .is_multiple_of(PRUNE_EVERY)
            && let Some(dir) = cache.parent()
        {
            // Only the current animation size is useful; stale sizes from an
            // older cover-size setting must not consume the cache budget.
            prune_cache(dir, CACHE_MAX_BYTES, Some((width, height)));
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.is_ok()
}

#[derive(Default)]
struct CacheWriteState {
    count: u32,
    stride: usize,
    has_alpha: bool,
}

fn write_frame(
    writer: &mut impl Write,
    pixels: &[u8],
    stride: usize,
    has_alpha: bool,
    delay: Duration,
    state: &mut CacheWriteState,
) -> std::io::Result<()> {
    if state.count == 0 {
        state.stride = stride;
        state.has_alpha = has_alpha;
    }
    let delay_ms = delay.as_millis().min(u32::MAX as u128) as u32;
    writer.write_all(&delay_ms.to_le_bytes())?;
    writer.write_all(&(pixels.len() as u32).to_le_bytes())?;
    writer.write_all(pixels)?;
    state.count = state.count.saturating_add(1);
    Ok(())
}

fn interrupted() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::Interrupted, "animation cancelled")
}

/// WebP frames are decoded by gdk-pixbuf (libwebp) at the tile size.
/// `image-webp` provides the frame count. The iterator is driven by a virtual
/// clock so every frame is stored exactly once.
fn decode_webp_stream(
    source: &Path,
    width: i32,
    height: i32,
    generation: &Arc<AtomicU64>,
    my_generation: u64,
    writer: &mut impl Write,
    state: &mut CacheWriteState,
) -> std::io::Result<()> {
    let file_bytes = fs::read(source)?;
    let total = image_webp::WebPDecoder::new(Cursor::new(file_bytes.as_slice()))
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string()))?
        .num_frames() as usize;
    if total == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "no WebP frames",
        ));
    }
    let loader = PixbufLoader::new();
    loader.connect_size_prepared(move |loader, _, _| {
        loader.set_size(width, height);
    });
    loader
        .write(&file_bytes)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string()))?;
    loader
        .close()
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string()))?;
    let animation = loader
        .animation()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "no WebP animation"))?;

    let mut clock = SystemTime::now();
    let iter = animation.iter(Some(clock));
    for _ in 0..total {
        if generation.load(Ordering::SeqCst) != my_generation {
            return Err(interrupted());
        }
        let pixbuf = iter.pixbuf();
        let delay = iter
            .delay_time()
            .unwrap_or(Duration::from_millis(100))
            .max(Duration::from_millis(1));
        let (bytes, stride, has_alpha) = pixbuf_bytes(&pixbuf, width, height)?;
        write_frame(writer, bytes.as_ref(), stride, has_alpha, delay, state)?;
        clock += delay + Duration::from_millis(1);
        iter.advance(clock);
    }
    Ok(())
}

/// GIF and APNG are decoded with the Rust `image` decoders, scaled to the tile
/// size. The iterator is sequential and time independent.
#[allow(clippy::too_many_arguments)]
fn decode_image_stream(
    source: &Path,
    kind: ImageAnimation,
    width: i32,
    height: i32,
    generation: &Arc<AtomicU64>,
    my_generation: u64,
    writer: &mut impl Write,
    state: &mut CacheWriteState,
) -> std::io::Result<()> {
    let file = BufReader::new(File::open(source)?);
    let frames: Box<dyn Iterator<Item = image::ImageResult<image::Frame>>> = match kind {
        ImageAnimation::Gif => Box::new(
            GifDecoder::new(file)
                .map_err(|error| {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string())
                })?
                .into_frames(),
        ),
        ImageAnimation::Apng => Box::new(
            PngDecoder::new(file)
                .map_err(|error| {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string())
                })?
                .apng()
                .map_err(|error| {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string())
                })?
                .into_frames(),
        ),
        ImageAnimation::WebP => unreachable!(),
    };
    for frame in frames {
        if generation.load(Ordering::SeqCst) != my_generation {
            return Err(interrupted());
        }
        let frame = frame.map_err(|error| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string())
        })?;
        let (numerator, denominator) = frame.delay().numer_denom_ms();
        let delay_ms = if denominator == 0 {
            100
        } else {
            (u64::from(numerator) / u64::from(denominator)).max(1)
        };
        let buffer = frame.into_buffer();
        let resized =
            image::imageops::resize(&buffer, width as u32, height as u32, FilterType::Triangle);
        let stride = width as usize * 4;
        write_frame(
            writer,
            resized.as_raw(),
            stride,
            true,
            Duration::from_millis(delay_ms),
            state,
        )?;
    }
    Ok(())
}

fn pixbuf_bytes(
    pixbuf: &Pixbuf,
    width: i32,
    height: i32,
) -> std::io::Result<(glib::Bytes, usize, bool)> {
    let scaled;
    let pixbuf = if pixbuf.width() == width && pixbuf.height() == height {
        pixbuf
    } else {
        scaled = pixbuf
            .scale_simple(width, height, InterpType::Bilinear)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "cannot scale"))?;
        &scaled
    };
    let stride = pixbuf.rowstride() as usize;
    let has_alpha = pixbuf.has_alpha();
    Ok((pixbuf.read_pixel_bytes(), stride, has_alpha))
}

// ---------------------------------------------------------------------------
// Cache file index and maintenance
// ---------------------------------------------------------------------------

fn cache_file(dir: &Path, source: &Path, width: i32, height: i32) -> Option<PathBuf> {
    let meta = fs::metadata(source).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    let key = format!(
        "v{CACHE_VERSION}:{}:{}:{}:{width}x{height}",
        source.display(),
        modified,
        meta.len()
    );
    Some(dir.join(format!("{}.lxa", fnv1a_hex(&key))))
}

fn cache_index(path: &Path, width: i32, height: i32) -> Option<CacheIndex> {
    let mut file = File::open(path).ok()?;
    let mut header = [0u8; 22];
    file.read_exact(&mut header).ok()?;
    if &header[0..4] != CACHE_MAGIC || header[4] != CACHE_VERSION {
        return None;
    }
    let has_alpha = header[5] != 0;
    let cached_width = u32::from_le_bytes(header[6..10].try_into().ok()?) as i32;
    let cached_height = u32::from_le_bytes(header[10..14].try_into().ok()?) as i32;
    let stride = u32::from_le_bytes(header[14..18].try_into().ok()?) as usize;
    let count = u32::from_le_bytes(header[18..22].try_into().ok()?);
    if cached_width != width
        || cached_height != height
        || stride == 0
        || count == 0
        || count > MAX_CACHED_FRAMES
    {
        return None;
    }
    let frame_bytes = stride.checked_mul(height.max(1) as usize)?;
    let mut offset = 22u64;
    let mut frames = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let mut entry = [0u8; 8];
        file.read_exact(&mut entry).ok()?;
        let delay = u32::from_le_bytes(entry[0..4].try_into().ok()?);
        let length = u32::from_le_bytes(entry[4..8].try_into().ok()?) as usize;
        if length != frame_bytes {
            return None;
        }
        frames.push(CachedFrame {
            offset: offset + 8,
            delay: Duration::from_millis(u64::from(delay).max(1)),
        });
        offset = offset.checked_add(8 + length as u64)?;
        file.seek(SeekFrom::Start(offset)).ok()?;
    }
    let file_len = file.metadata().ok()?.len();
    if file_len < offset {
        return None;
    }
    Some(CacheIndex {
        width,
        height,
        stride,
        has_alpha,
        frames,
    })
}

/// Pre-decodes animated covers into the frame cache without playing them.
/// Called once in the background after startup so scrolling to a different
/// part of the library finds ready frames instead of a static thumbnail while
/// a multi-megabyte loop is decoded immediately on demand.
pub fn warm_cache(cache_dir: PathBuf, sources: Vec<PathBuf>, width: i32, height: i32) {
    if width <= 0 || height <= 0 {
        return;
    }
    // Drop caches for other tile sizes before warming: with several stale
    // sizes the 1 GiB budget would evict the frames that are actually used.
    prune_animation_cache(&cache_dir, Some((width, height)));
    let mut warmed = 0usize;
    let mut checked = 0usize;
    for source in sources {
        checked += 1;
        if checked.is_multiple_of(8) && dir_size(&cache_dir) > CACHE_MAX_BYTES / 10 * 9 {
            tracing::debug!("animation cache warm stopped: cache is nearly full");
            break;
        }
        let Some(cache) = cache_file(&cache_dir, &source, width, height) else {
            continue;
        };
        if build_active(&cache) || cache_index(&cache, width, height).is_some() {
            continue;
        }
        let _active = ActiveBuildGuard::acquire(cache.clone());
        let generation = Arc::new(AtomicU64::new(0));
        if decode_to_cache(&source, width, height, &generation, 0, &cache) {
            warmed += 1;
        }
    }
    if warmed > 0 {
        tracing::debug!("animation cache warmed for {warmed} covers");
    }
}

fn dir_size(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.metadata().ok())
                .filter(|meta| meta.is_file())
                .map(|meta| meta.len())
                .sum()
        })
        .unwrap_or(0)
}

/// Keeps the decoded frame cache under control. Called at startup and
/// periodically by workers after a cache write. Files written by an older
/// decoder version (including the duplicate-frame caches) are removed.
pub fn prune_animation_cache(dir: &Path, expected: Option<(i32, i32)>) {
    prune_cache(dir, CACHE_MAX_BYTES, expected);
}

fn prune_cache(dir: &Path, max_bytes: u64, expected: Option<(i32, i32)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.starts_with('.') && name.ends_with(".tmp") {
            let pid = name
                .trim_start_matches('.')
                .trim_end_matches(".tmp")
                .rsplit('.')
                .nth(1)
                .and_then(|value| value.parse::<u32>().ok());
            if let Some(pid) = pid
                && pid != std::process::id()
                && !Path::new("/proc").join(pid.to_string()).exists()
            {
                let _ = fs::remove_file(entry.path());
            }
            continue;
        }
        if !name.ends_with(".lxa") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if let Ok(mut file) = fs::File::open(entry.path()) {
            let mut header = [0u8; 22];
            if file.read_exact(&mut header).is_ok() {
                let wrong_version = &header[0..4] != CACHE_MAGIC || header[4] != CACHE_VERSION;
                let wrong_size = expected.is_some_and(|(width, height)| {
                    let cached_width =
                        u32::from_le_bytes(header[6..10].try_into().unwrap_or_default()) as i32;
                    let cached_height =
                        u32::from_le_bytes(header[10..14].try_into().unwrap_or_default()) as i32;
                    cached_width != width || cached_height != height
                });
                if wrong_version || wrong_size {
                    let _ = fs::remove_file(entry.path());
                    continue;
                }
            }
        }
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        total += meta.len();
        files.push((modified, meta.len(), entry.path()));
    }
    if total <= max_bytes {
        return;
    }
    files.sort_by_key(|(modified, _, _)| *modified);
    let target = max_bytes / 10 * 9;
    let mut removed = 0usize;
    for (_, len, path) in files {
        if total <= target {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
            removed += 1;
        }
    }
    if removed > 0 {
        tracing::info!("animation cache pruned: {removed} files removed");
    }
}

/// Frame interval: at least 30 fps for full animations, own delay for previews.
fn playback_delay(delay: Duration, max_fps: u32) -> Duration {
    if max_fps == 0 {
        delay.clamp(MIN_DELAY, MAX_FRAME_INTERVAL)
    } else {
        delay.max(Duration::from_millis(1000 / u64::from(max_fps.max(1))))
    }
}

/// Streams frames from gdk-pixbuf when the fast decoders cannot read a file.
/// The source clock advances by the frame delay, so every frame is shown even
/// when the display cadence differs from the file.
#[allow(clippy::too_many_arguments)]
fn play_gdk_animation(
    game_id: &str,
    path: &Path,
    width: i32,
    height: i32,
    generation: &Arc<AtomicU64>,
    my_generation: u64,
    tx: &Sender,
    max_fps: u32,
) {
    let Ok(animation) = gtk::gdk_pixbuf::PixbufAnimation::from_file(path) else {
        return;
    };
    let mut clock = SystemTime::now();
    let iter = animation.iter(Some(clock));
    loop {
        if generation.load(Ordering::SeqCst) != my_generation {
            return;
        }
        let Ok((bytes, stride, has_alpha)) = pixbuf_bytes(&iter.pixbuf(), width, height) else {
            return;
        };
        if tx
            .send(Job::CoverFrame(CoverFrame {
                game_id: game_id.to_string(),
                generation: my_generation,
                width,
                height,
                stride,
                has_alpha,
                bytes,
            }))
            .is_err()
        {
            return;
        }
        let source_delay = iter
            .delay_time()
            .unwrap_or(Duration::from_millis(100))
            .max(Duration::from_millis(1));
        clock += source_delay + Duration::from_millis(1);
        iter.advance(clock);
        if !sleep_until_stopped(
            playback_delay(source_delay, max_fps),
            generation,
            my_generation,
        ) {
            return;
        }
    }
}

fn sleep_until_stopped(delay: Duration, generation: &Arc<AtomicU64>, my_generation: u64) -> bool {
    let deadline = Instant::now() + delay;
    loop {
        if generation.load(Ordering::SeqCst) != my_generation {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(10)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_runs_at_least_30_fps() {
        assert_eq!(
            playback_delay(Duration::from_millis(100), 0),
            MAX_FRAME_INTERVAL
        );
        assert_eq!(playback_delay(Duration::from_millis(5), 0), MIN_DELAY);
        // Small previews keep their own slow frame rate.
        assert_eq!(
            playback_delay(Duration::from_millis(10), 4),
            Duration::from_millis(250)
        );
    }

    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + 12);
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&[0, 0, 0, 0]); // CRC is not validated by the scanner
        out
    }

    #[test]
    fn apng_is_detected_after_large_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cover.png");
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend(chunk(b"tEXt", &vec![b'x'; 20000]));
        png.extend(chunk(b"acTL", &[0, 0, 0, 1, 0, 0, 0, 0]));
        png.extend(chunk(b"IDAT", &[0; 8]));
        std::fs::write(&path, png).unwrap();
        assert!(png_has_animation(&path));
    }

    #[test]
    fn static_png_is_not_animated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("static.png");
        image::RgbaImage::new(4, 4).save(&path).unwrap();
        assert!(!png_has_animation(&path));
    }

    #[test]
    fn cache_miss_streams_frames_before_the_cache_is_finished() {
        use image::codecs::gif::{GifEncoder, Repeat};
        use image::{Delay, Frame, Rgba, RgbaImage};

        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("cover-animated.gif");
        let mut bytes = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut bytes);
            encoder.set_repeat(Repeat::Infinite).unwrap();
            for (index, color) in [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]]
                .into_iter()
                .enumerate()
            {
                let frame = Frame::from_parts(
                    RgbaImage::from_pixel(8, 8, Rgba(color)),
                    0,
                    0,
                    Delay::from_numer_denom_ms(40 + index as u32, 1),
                );
                encoder.encode_frame(frame).unwrap();
            }
        }
        std::fs::write(&source, bytes).unwrap();

        let cache_dir = dir.path().join("cache");
        let (tx, rx) = crate::jobs::channel();
        let generation = Arc::new(AtomicU64::new(1));
        spawn_with_fps_limit(
            "test:1".into(),
            source.clone(),
            generation.clone(),
            1,
            tx,
            8,
            8,
            30,
            7,
            cache_dir.clone(),
        );

        let mut ready = false;
        let mut frames = Vec::new();
        let cache = cache_file(&cache_dir, &source, 8, 8).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(Job::AnimationReady { token }) => {
                    assert_eq!(token, 7);
                    ready = true;
                }
                Ok(Job::CoverFrame(frame)) => {
                    assert_eq!(frame.game_id, "test:1");
                    assert_eq!(frame.generation, 1);
                    assert_eq!((frame.width, frame.height), (8, 8));
                    if frames.len() < 3 {
                        frames.push(frame.bytes.as_ref()[0..4].to_vec());
                    } else if cache_index(&cache, 8, 8).is_some() {
                        break;
                    }
                }
                Ok(_) => {}
                Err(_) => {}
            }
            if frames.len() == 3 && cache_index(&cache, 8, 8).is_some() {
                break;
            }
        }
        generation.fetch_add(1, Ordering::SeqCst);
        assert!(ready, "AnimationReady must arrive with the first frame");
        assert_eq!(frames.len(), 3);
        assert_ne!(frames[0], frames[1]);
        assert_ne!(frames[1], frames[2]);
        assert!(cache_index(&cache, 8, 8).is_some());
    }

    #[test]
    fn cache_index_reads_frame_offsets_without_pixels_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.lxa");
        let width = 2i32;
        let height = 2i32;
        let stride = 2 * 4;
        let mut state = CacheWriteState::default();
        let file = File::create(&path).unwrap();
        let mut writer = BufWriter::new(file);
        writer.write_all(CACHE_MAGIC).unwrap();
        writer.write_all(&[CACHE_VERSION, 1]).unwrap();
        writer.write_all(&[0u8; 16]).unwrap();
        for delay in [30u64, 40] {
            write_frame(
                &mut writer,
                &vec![7u8; stride * height as usize],
                stride,
                true,
                Duration::from_millis(delay),
                &mut state,
            )
            .unwrap();
        }
        writer.flush().unwrap();
        writer.seek(SeekFrom::Start(5)).unwrap();
        writer.write_all(&[1]).unwrap();
        writer.write_all(&(width as u32).to_le_bytes()).unwrap();
        writer.write_all(&(height as u32).to_le_bytes()).unwrap();
        writer.write_all(&(stride as u32).to_le_bytes()).unwrap();
        writer.write_all(&state.count.to_le_bytes()).unwrap();
        writer.flush().unwrap();
        drop(writer);

        let index = cache_index(&path, width, height).unwrap();
        assert_eq!(index.frames.len(), 2);
        assert_eq!(index.stride, stride);
        assert!(index.has_alpha);
        assert_eq!(index.frames[0].delay, Duration::from_millis(30));
        assert_eq!(index.frames[1].delay, Duration::from_millis(40));
    }
}
