// SPDX-License-Identifier: GPL-3.0-or-later

//! Background worker that resolves SteamGridDB heroes, logos and icons.
//!
//! Navigation can move faster than the network. Focused requests therefore
//! keep only the latest one, so scrolling through the home strip never builds
//! a queue of stale downloads. Automatic fetches for freshly imported games
//! are marked as batch requests and are never dropped: they fill the asset
//! cache in the background, long before Big Picture is opened.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender as MpscSender, channel};

use rogue_launcher_core::artwork::{ArtworkCache, fetch_artwork};
use rogue_launcher_core::model::Game;

use crate::jobs::{Job, Sender};

#[derive(Clone)]
struct Request {
    games: Vec<Game>,
    api_key: String,
    coalesce: bool,
}

/// Keeps focused navigation requests cheap without losing background work.
fn queue_requests(mut pending: Vec<Request>, incoming: Request) -> Vec<Request> {
    if incoming.coalesce && pending.last().is_some_and(|previous| previous.coalesce) {
        *pending.last_mut().expect("checked above") = incoming;
    } else {
        pending.push(incoming);
    }
    pending
}

#[derive(Clone)]
pub struct ArtworkFetcher {
    tx: MpscSender<Request>,
}

impl ArtworkFetcher {
    pub fn start(index: PathBuf, artwork_root: PathBuf, jobs: Sender) -> Self {
        let (tx, rx) = channel::<Request>();
        std::thread::Builder::new()
            .name("rogue-launcher-artwork".into())
            .spawn(move || {
                let mut cache = ArtworkCache::open(&index);
                loop {
                    let Ok(first) = rx.recv() else {
                        return;
                    };
                    let mut pending = vec![first];
                    while let Ok(newer) = rx.try_recv() {
                        pending = queue_requests(pending, newer);
                    }
                    for request in pending {
                        // One index write per request, not one per game.
                        cache.set_deferred(true);
                        for game in request.games {
                            let paths = fetch_artwork(
                                &game,
                                &request.api_key,
                                &artwork_root,
                                &mut cache,
                                false,
                            );
                            if let Some(logo) = paths.logo.as_deref() {
                                trim_logo(logo);
                            }
                            let error = paths.is_empty().then(|| "no artwork found".to_string());
                            if jobs
                                .send(Job::Artwork {
                                    game_id: game.id,
                                    paths,
                                    error,
                                })
                                .is_err()
                            {
                                return;
                            }
                        }
                        if let Err(error) = cache.flush() {
                            tracing::warn!("could not save artwork cache: {error}");
                        }
                    }
                }
            })
            .ok();
        Self { tx }
    }

    /// A focused request from Big Picture navigation: superseded by a newer
    /// focus change without wasting network work.
    pub fn request(&self, game: &Game, api_key: &str) {
        let _ = self.tx.send(Request {
            games: vec![game.clone()],
            api_key: api_key.to_string(),
            coalesce: true,
        });
    }

    /// Background requests for newly imported games. Every game is processed;
    /// games whose assets are already cached are skipped by the core cache.
    pub fn request_batch(&self, games: Vec<Game>, api_key: &str) {
        if games.is_empty() {
            return;
        }
        tracing::debug!("queued {} game(s) for background artwork", games.len());
        let _ = self.tx.send(Request {
            games,
            api_key: api_key.to_string(),
            coalesce: false,
        });
    }
}

/// Transparent PNG logos often carry a large empty border, which made the
/// logo look offset from the left edge. Trim the alpha bounds once after a
/// download; the core cache continues to point at the same file.
fn trim_logo(path: &Path) {
    if path.extension().and_then(|ext| ext.to_str()) != Some("png") {
        return;
    }
    let Ok(image) = image::open(path) else {
        return;
    };
    let image = image.to_rgba8();
    let (width, height) = image.dimensions();
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0;
    let mut max_y = 0;
    for (x, y, pixel) in image.enumerate_pixels() {
        if pixel[3] <= 8 {
            continue;
        }
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    if max_x < min_x || max_y < min_y {
        return;
    }
    if min_x == 0 && min_y == 0 && max_x + 1 == width && max_y + 1 == height {
        return;
    }
    let cropped =
        image::imageops::crop_imm(&image, min_x, min_y, max_x - min_x + 1, max_y - min_y + 1)
            .to_image();
    let tmp = path.with_extension("trim.png");
    if cropped.save(&tmp).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    } else {
        tracing::debug!("trimmed logo {}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rogue_launcher_core::model::{LaunchMode, Source};

    fn focused(name: &str) -> Request {
        Request {
            games: vec![Game::new(name, name, Source::Local, LaunchMode::Umu)],
            api_key: "key".into(),
            coalesce: true,
        }
    }

    fn batch(names: &[&str]) -> Request {
        Request {
            games: names
                .iter()
                .map(|name| Game::new(*name, *name, Source::Local, LaunchMode::Umu))
                .collect(),
            api_key: "key".into(),
            coalesce: false,
        }
    }

    #[test]
    fn focused_requests_coalesce_to_the_latest() {
        let pending = queue_requests(vec![focused("old")], focused("new"));
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].games[0].id, "new");
    }

    #[test]
    fn automatic_batches_are_never_dropped() {
        let pending = queue_requests(vec![focused("nav")], batch(&["a", "b"]));
        let pending = queue_requests(pending, focused("later"));
        assert_eq!(pending.len(), 3);
        assert_eq!(pending[0].games[0].id, "nav");
        assert_eq!(pending[1].games.len(), 2);
        assert_eq!(pending[2].games[0].id, "later");
    }
}
