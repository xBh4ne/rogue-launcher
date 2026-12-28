// SPDX-License-Identifier: GPL-3.0-or-later

//! Thin client for the public SteamGridDB v2 API.
//!
//! The API key is supplied by the user and is only stored in the local
//! configuration file (or the `ROGUE_LAUNCHER_SGDB_KEY` environment variable).

use serde::Deserialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SgdbError {
    #[error("no SteamGridDB API key configured")]
    NoApiKey,
    #[error("SteamGridDB request failed: {0}")]
    Request(String),
    #[error("SteamGridDB returned {status}: {message}")]
    Api { status: u16, message: String },
    #[error("invalid SteamGridDB response: {0}")]
    InvalidResponse(String),
}

#[derive(Debug, Clone, Deserialize)]
pub struct GameMatch {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub types: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Grid {
    pub id: u64,
    pub url: String,
    #[serde(default)]
    pub thumb: String,
    #[serde(default)]
    pub mime: String,
    #[serde(default)]
    pub style: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridType {
    Static,
    Animated,
}

impl GridType {
    pub fn api_value(self) -> &'static str {
        match self {
            GridType::Static => "static",
            GridType::Animated => "animated",
        }
    }
}

#[derive(Debug, Clone)]
pub struct SgdbClient {
    agent: ureq::Agent,
    key: String,
}

impl SgdbClient {
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            agent: crate::net::api_agent().clone(),
            key: key.into(),
        }
    }

    pub fn from_key(key: Option<String>) -> Result<Self, SgdbError> {
        let key = key
            .filter(|key| !key.trim().is_empty())
            .ok_or(SgdbError::NoApiKey)?;
        Ok(Self::new(key))
    }

    fn response<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, SgdbError> {
        let base = std::env::var("ROGUE_LAUNCHER_SGDB_API")
            .unwrap_or_else(|_| "https://www.steamgriddb.com".to_string());
        let mut response = self
            .agent
            .get(&format!("{base}{path}"))
            .header("Authorization", &format!("Bearer {}", self.key))
            .header("Accept", "application/json")
            .call()
            .map_err(|error| SgdbError::Request(error.to_string()))?;
        let status = response.status().as_u16();
        if status >= 400 {
            let message = response
                .body_mut()
                .read_to_string()
                .unwrap_or_else(|_| "unknown error".to_string());
            return Err(SgdbError::Api { status, message });
        }
        let bytes = response
            .body_mut()
            .read_to_vec()
            .map_err(|error| SgdbError::InvalidResponse(error.to_string()))?;
        serde_json::from_slice(&bytes)
            .map_err(|error| SgdbError::InvalidResponse(error.to_string()))
    }

    /// Search for a game by name.
    pub fn search(&self, name: &str) -> Result<Vec<GameMatch>, SgdbError> {
        let term = crate::util::url_escape(name.trim());
        if term.is_empty() {
            return Ok(Vec::new());
        }
        let response: ApiResponse<Vec<GameMatch>> =
            self.response(&format!("/api/v2/search/autocomplete/{term}"))?;
        Ok(response.data.unwrap_or_default())
    }

    /// Fetch grids for a SteamGridDB game id.
    ///
    /// The `dimensions` filter is deliberately not used: many games only have
    /// grids in nearby sizes (512x768, 660x930, ...). The caller picks a
    /// portrait grid, which keeps the 2:3 tile intact.
    pub fn grids(&self, game_id: u64, kind: GridType) -> Result<Vec<Grid>, SgdbError> {
        let response: ApiResponse<Vec<Grid>> = self.response(&format!(
            "/api/v2/grids/game/{game_id}?types={}",
            kind.api_value()
        ))?;
        Ok(prepare_grids(response))
    }

    /// SteamGridDB game id for a Steam app id, or `None` when the app has no
    /// SteamGridDB entry. Saves the title search for Steam imports.
    pub fn game_id_for_steam(&self, app_id: &str) -> Result<Option<u64>, SgdbError> {
        match self.response::<ApiResponse<GameMatch>>(&format!("/api/v2/games/steam/{app_id}")) {
            Ok(response) => Ok(response.data.map(|game| game.id)),
            Err(SgdbError::Api { status: 404, .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Fetch grids directly by Steam app id.
    ///
    /// This skips the title search request for Steam imports (and online-fix
    /// games carrying the real app id), roughly halving the round trips per
    /// cover and avoiding ambiguous title matches.
    pub fn grids_for_steam(&self, app_id: &str, kind: GridType) -> Result<Vec<Grid>, SgdbError> {
        let response: ApiResponse<Vec<Grid>> = self.response(&format!(
            "/api/v2/grids/steam/{app_id}?types={}",
            kind.api_value()
        ))?;
        Ok(prepare_grids(response))
    }

    /// Fetch heroes, logos or icons for a game.
    pub fn assets(&self, kind: AssetKind, source: &AssetSource) -> Result<Vec<Asset>, SgdbError> {
        let base = match source {
            AssetSource::Game(id) => {
                format!("/api/v2/{}/game/{id}", kind.path())
            }
            AssetSource::Steam(id) => {
                format!("/api/v2/{}/steam/{id}", kind.path())
            }
        };
        let response: ApiResponse<Vec<Asset>> =
            self.response(&format!("{base}?{}", kind.query()))?;
        let mut assets = response.data.unwrap_or_default();
        assets.retain_mut(normalize_asset);
        Ok(assets)
    }

    /// Downloads an image from SteamGridDB's CDN.
    pub fn download(&self, url: &str) -> Result<Vec<u8>, SgdbError> {
        let mut response = crate::net::download_agent()
            .get(url)
            .header("User-Agent", format!("RogueLauncher/{}", crate::VERSION))
            .call()
            .map_err(|error| SgdbError::Request(error.to_string()))?;
        if response.status().as_u16() >= 400 {
            return Err(SgdbError::Api {
                status: response.status().as_u16(),
                message: format!("download failed for {url}"),
            });
        }
        // Animated grids can be tens of megabytes; ureq's default 10 MB cap
        // is too small (80 MB still protects against runaway responses).
        response
            .body_mut()
            .with_config()
            .limit(80 * 1024 * 1024)
            .read_to_vec()
            .map_err(|error| SgdbError::Request(error.to_string()))
    }
}

#[derive(Debug, Deserialize)]
struct ApiResponse<T> {
    #[allow(dead_code)]
    success: Option<bool>,
    data: Option<T>,
}

fn prepare_grids(response: ApiResponse<Vec<Grid>>) -> Vec<Grid> {
    let mut grids = response.data.unwrap_or_default();
    grids.retain(|grid| !grid.url.is_empty());
    // Prefer portrait grids, then resolution, then a stable URL order.
    grids.sort_by(|a, b| {
        let a_portrait = a.height > a.width;
        let b_portrait = b.height > b.width;
        b_portrait
            .cmp(&a_portrait)
            .then_with(|| {
                (b.width as u64 * b.height as u64).cmp(&(a.width as u64 * a.height as u64))
            })
            .then_with(|| a.url.cmp(&b.url))
    });
    grids
}

/// SteamGridDB static asset categories used by the Big Picture home screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetKind {
    Hero,
    Logo,
    Icon,
}

impl AssetKind {
    fn path(self) -> &'static str {
        match self {
            AssetKind::Hero => "heroes",
            AssetKind::Logo => "logos",
            AssetKind::Icon => "icons",
        }
    }

    fn query(self) -> &'static str {
        // Do not filter by `mimes`: SteamGridDB's official icons are mostly
        // ICO files, so `mimes=image/png` silently removed the best artwork.
        // Unsupported payloads are converted to their PNG thumbnail below.
        let _ = self;
        "types=static&nsfw=false&humor=false&epilepsy=false&limit=50"
    }
}

/// True for image formats supported by the storage layer (steamgriddb ICO
/// icons are transcoded to PNG when stored or previewed).
fn supported_image_url(url: &str, mime: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let name = path.rsplit('/').next().unwrap_or("");
    if let Some((_, extension)) = name.rsplit_once('.') {
        return matches!(
            extension.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "avif" | "ico"
        );
    }
    let mime = mime.trim().to_ascii_lowercase();
    matches!(
        mime.as_str(),
        "image/png"
            | "image/jpeg"
            | "image/jpg"
            | "image/webp"
            | "image/gif"
            | "image/avif"
            | "image/vnd.microsoft.icon"
            | "image/x-icon"
            | "image/ico"
    )
}

/// Width and height encoded in a SteamGridDB thumbnail URL such as
/// `.../32/512x512.png`. Used for ICO icons, whose API width/height are 0.
fn dimensions_from_url(url: &str) -> Option<(u32, u32)> {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let name = path.rsplit('/').next().unwrap_or("");
    let stem = name.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(name);
    let (width, height) = stem.split_once(['x', 'X'])?;
    let width = width.parse().ok()?;
    let height = height.parse().ok()?;
    (width > 0 && height > 0).then_some((width, height))
}

/// Picks a downloadable usable image for the asset. Native ICO URLs are kept
/// (and transcoded to PNG when stored/previewed); an unusable URL falls back
/// to SteamGridDB's `thumb`, which is already an image.
fn normalize_asset(asset: &mut Asset) -> bool {
    let url_ok = !asset.url.is_empty() && supported_image_url(&asset.url, &asset.mime);
    if !url_ok {
        if asset.thumb.is_empty() || !supported_image_url(&asset.thumb, "") {
            return false;
        }
        asset.url = asset.thumb.clone();
        let lower = asset.url.to_ascii_lowercase();
        asset.mime = if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
            "image/jpeg".to_string()
        } else if lower.ends_with(".webp") {
            "image/webp".to_string()
        } else if lower.ends_with(".gif") {
            "image/gif".to_string()
        } else if lower.ends_with(".avif") {
            "image/avif".to_string()
        } else if lower.ends_with(".ico") {
            "image/vnd.microsoft.icon".to_string()
        } else {
            "image/png".to_string()
        };
    }
    if (asset.width == 0 || asset.height == 0)
        && let Some((width, height)) =
            dimensions_from_url(&asset.thumb).or_else(|| dimensions_from_url(&asset.url))
    {
        asset.width = width;
        asset.height = height;
    }
    true
}

/// Where a SteamGridDB asset list should be requested from.
#[derive(Debug, Clone)]
pub enum AssetSource {
    /// SteamGridDB's internal game id, obtained from a title search.
    Game(u64),
    /// A Steam app id, which SteamGridDB can resolve directly.
    Steam(String),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum StyleNames {
    One(String),
    Many(Vec<String>),
}

impl StyleNames {
    pub fn contains(&self, needle: &str) -> bool {
        match self {
            StyleNames::One(value) => value.eq_ignore_ascii_case(needle),
            StyleNames::Many(values) => values
                .iter()
                .any(|value| value.eq_ignore_ascii_case(needle)),
        }
    }
}

/// A hero, logo or icon returned by SteamGridDB.
#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    pub id: u64,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub thumb: String,
    #[serde(default)]
    pub mime: String,
    /// The API has returned this both as a string and as an array over time.
    #[serde(default)]
    pub style: Option<StyleNames>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
}

impl Asset {
    pub fn area(&self) -> u64 {
        self.width as u64 * self.height as u64
    }

    pub fn style_contains(&self, needle: &str) -> bool {
        self.style
            .as_ref()
            .is_some_and(|style| style.contains(needle))
    }

    pub fn language(&self) -> &str {
        self.language.as_deref().unwrap_or("")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_search_terms() {
        assert_eq!(crate::util::url_escape("Among Us"), "Among%20Us");
        assert_eq!(
            crate::util::url_escape("Hades&Hades II"),
            "Hades%26Hades%20II"
        );
    }

    fn asset(url: &str, thumb: &str, mime: &str) -> Asset {
        Asset {
            id: 1,
            url: url.to_string(),
            thumb: thumb.to_string(),
            mime: mime.to_string(),
            style: None,
            language: None,
            width: 0,
            height: 0,
        }
    }

    #[test]
    fn ico_icons_keep_their_url_and_take_dimensions_from_the_thumbnail() {
        let mut icon = asset(
            "https://cdn2.steamgriddb.com/icon/abc.ico",
            "https://cdn2.steamgriddb.com/icon/abc/32/512x512.png",
            "image/vnd.microsoft.icon",
        );
        assert!(normalize_asset(&mut icon));
        assert_eq!(icon.url, "https://cdn2.steamgriddb.com/icon/abc.ico");
        assert_eq!((icon.width, icon.height), (512, 512));
    }

    #[test]
    fn unsupported_urls_fall_back_to_the_thumbnail_when_possible() {
        let mut fallback = asset(
            "https://cdn2.steamgriddb.com/asset/file.bin",
            "https://cdn2.steamgriddb.com/asset/thumb.png",
            "application/octet-stream",
        );
        assert!(normalize_asset(&mut fallback));
        assert_eq!(fallback.url, "https://cdn2.steamgriddb.com/asset/thumb.png");
        assert_eq!(fallback.mime, "image/png");

        let mut png = asset(
            "https://cdn2.steamgriddb.com/icon/abc.png",
            "https://cdn2.steamgriddb.com/icon_thumb/abc.png",
            "image/png",
        );
        png.width = 256;
        png.height = 256;
        assert!(normalize_asset(&mut png));
        assert_eq!(png.url, "https://cdn2.steamgriddb.com/icon/abc.png");

        let mut broken = asset(
            "https://cdn2.steamgriddb.com/asset/file.bin",
            "https://cdn2.steamgriddb.com/asset/thumb.bin",
            "application/octet-stream",
        );
        assert!(!normalize_asset(&mut broken));
    }

    #[test]
    fn asset_queries_do_not_filter_out_ico_icons() {
        for kind in [AssetKind::Hero, AssetKind::Logo, AssetKind::Icon] {
            assert!(!kind.query().contains("mimes="));
        }
    }
}
