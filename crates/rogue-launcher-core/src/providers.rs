// SPDX-License-Identifier: GPL-3.0-or-later

//! Modular cover providers with automatic fallback.
//!
//! Each provider is enabled/configured through [`ProviderConfig`] and returns
//! a [`CoverCandidate`] (a direct image URL). The caller downloads the image
//! into the local cover cache and records the source in `cover_sources.json`.
//!
//! Every request is logged with the provider, game, query, endpoint, HTTP
//! status, duration, result count and the chosen identifiers. Secrets (client
//! secret, access token, API keys) are never part of a log message.

use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::cover_search::{MATCH_THRESHOLD, match_score, normalize, search_variants};
use crate::covers;
use crate::model::Game;
use crate::sgdb::{Grid, GridType, SgdbClient, SgdbError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    #[default]
    SteamGridDb,
    Igdb,
    Rawg,
    LaunchBox,
    TheGamesDb,
    ScreenScraper,
    MobyGames,
    /// Steam's public storefront database. No account and no API key.
    Steam,
}

impl ProviderKind {
    pub fn label(self) -> &'static str {
        match self {
            ProviderKind::SteamGridDb => "SteamGridDB",
            ProviderKind::Igdb => "IGDB",
            ProviderKind::Rawg => "RAWG",
            ProviderKind::LaunchBox => "LaunchBox",
            ProviderKind::TheGamesDb => "TheGamesDB",
            ProviderKind::ScreenScraper => "ScreenScraper",
            ProviderKind::MobyGames => "MobyGames",
            ProviderKind::Steam => "Steam",
        }
    }

    pub fn needs_key(self) -> bool {
        !matches!(self, ProviderKind::LaunchBox | ProviderKind::Steam)
    }

    /// True when the images returned by this provider are usually landscape.
    pub fn is_landscape(self) -> bool {
        self == ProviderKind::Rawg
    }
}

impl std::fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

/// Credentials and flags for one provider. Stored in `config.json` (private).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    pub enabled: bool,
    pub api_key: String,
    pub client_id: String,
    pub client_secret: String,
    pub username: String,
    pub password: String,
}

impl ProviderConfig {
    pub fn new(kind: ProviderKind) -> Self {
        Self {
            kind,
            // The portrait sources that give the best quality/coverage for a
            // 2:3 grid, plus keyless Steam. The others remain available but
            // disabled.
            enabled: matches!(kind, ProviderKind::SteamGridDb | ProviderKind::Steam),
            api_key: String::new(),
            client_id: String::new(),
            client_secret: String::new(),
            username: String::new(),
            password: String::new(),
        }
    }

    pub fn has_credentials(&self) -> bool {
        match self.kind {
            ProviderKind::SteamGridDb
            | ProviderKind::Rawg
            | ProviderKind::TheGamesDb
            | ProviderKind::MobyGames => !self.api_key.trim().is_empty(),
            ProviderKind::Igdb => {
                !self.client_id.trim().is_empty() && !self.client_secret.trim().is_empty()
            }
            // ScreenScraper always requires the developer credentials assigned
            // by the ScreenScraper team (`devid`/`devpassword`). The optional
            // user account is stored in username/password.
            ProviderKind::ScreenScraper => {
                !self.client_id.trim().is_empty() && !self.client_secret.trim().is_empty()
            }
            // Steam needs no credentials at all.
            ProviderKind::LaunchBox | ProviderKind::Steam => true,
        }
    }
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self::new(ProviderKind::SteamGridDb)
    }
}

/// Providers exposed by the application. The other integrations remain in the
/// codebase as optional internals, but are not selectable and are removed from
/// saved settings.
pub const SUPPORTED_PROVIDERS: [ProviderKind; 2] = [
    ProviderKind::SteamGridDb,
    // Keyless by design: it always works, so it is the safety net for users
    // who configured nothing.
    ProviderKind::Steam,
];

/// A provider that can appear in Preferences and in the fallback chain.
pub fn is_supported(kind: ProviderKind) -> bool {
    SUPPORTED_PROVIDERS.contains(&kind)
}

pub fn default_configs() -> Vec<ProviderConfig> {
    SUPPORTED_PROVIDERS
        .into_iter()
        .map(ProviderConfig::new)
        .collect()
}

/// Returns a copy of the game whose `name` is the effective cover search title.
/// The returned copy is only used for provider queries; ids and local paths
/// always stay on the original game.
pub fn cover_search_game(game: &Game) -> Game {
    let mut search = game.clone();
    search.name = game.search_title().to_string();
    search
}

/// Moves one configured provider to the position of another.
///
/// The vector length and the set of provider kinds are invariant: the source
/// is removed before being inserted, so repeated drags can never duplicate an
/// entry. Returns `true` when the order changed.
pub fn reorder_provider(
    providers: &mut Vec<ProviderConfig>,
    source: ProviderKind,
    target: ProviderKind,
) -> bool {
    if source == target {
        return false;
    }
    let Some(from) = providers.iter().position(|item| item.kind == source) else {
        return false;
    };
    let Some(to) = providers.iter().position(|item| item.kind == target) else {
        return false;
    };
    let item = providers.remove(from);
    // Dropping downwards inserts after the target; upwards inserts before it.
    providers.insert(to.min(providers.len()), item);
    true
}

/// A cover image found by a provider, before downloading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverCandidate {
    pub url: String,
    pub kind: GridType,
    pub provider: ProviderKind,
    pub resource_id: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("{0} is not configured")]
    NotConfigured(ProviderKind),
    #[error("no matching game found")]
    NotFound,
    #[error("matching game has no cover")]
    NoCover,
    #[error("authentication failed (HTTP {status})")]
    Auth { status: u16 },
    #[error("rate limit reached (HTTP {status})")]
    RateLimited { status: u16 },
    #[error("request timed out")]
    Timeout,
    #[error("network error: {0}")]
    Network(String),
    #[error("HTTP {status}: {message}")]
    Http { status: u16, message: String },
    #[error("invalid response: {0}")]
    InvalidResponse(String),
    #[error("invalid image URL: {0}")]
    ImageUrl(String),
    #[error("image download failed: {0}")]
    Download(String),
    #[error("could not save cover: {0}")]
    Save(String),
}

impl ProviderError {
    /// Missing data is not a failure: the game simply has no cover there.
    pub fn is_missing(&self) -> bool {
        matches!(self, ProviderError::NotFound | ProviderError::NoCover)
    }

    pub fn category(&self) -> &'static str {
        match self {
            ProviderError::NotConfigured(_) => "not-configured",
            ProviderError::NotFound => "not-found",
            ProviderError::NoCover => "no-cover",
            ProviderError::Auth { .. } => "authentication",
            ProviderError::RateLimited { .. } => "rate-limit",
            ProviderError::Timeout => "timeout",
            ProviderError::Network(_) => "network",
            ProviderError::Http { .. } => "http",
            ProviderError::InvalidResponse(_) => "invalid-response",
            ProviderError::ImageUrl(_) => "invalid-image-url",
            ProviderError::Download(_) => "download",
            ProviderError::Save(_) => "save",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptOutcome {
    Found,
    NotFound,
    NoCover,
    Failed,
}

impl AttemptOutcome {
    pub fn label(self) -> &'static str {
        match self {
            AttemptOutcome::Found => "found",
            AttemptOutcome::NotFound => "not-found",
            AttemptOutcome::NoCover => "no-cover",
            AttemptOutcome::Failed => "error",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProviderAttempt {
    pub provider: ProviderKind,
    pub outcome: AttemptOutcome,
    pub message: Option<String>,
    pub elapsed_ms: u128,
    pub queries: usize,
}

#[derive(Debug, Clone, Default)]
pub struct CoverSearchResult {
    pub candidate: Option<CoverCandidate>,
    pub attempts: Vec<ProviderAttempt>,
}

impl CoverSearchResult {
    pub fn has_errors(&self) -> bool {
        self.attempts
            .iter()
            .any(|attempt| attempt.outcome == AttemptOutcome::Failed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderEvent {
    Started(ProviderKind),
    Finished(ProviderKind),
}

fn agent() -> &'static ureq::Agent {
    crate::net::api_agent()
}

/// Normalized name similarity (0..1). Kept as a public helper for callers and
/// tests; provider matching uses the more tolerant [`match_score`].
pub fn name_score(a: &str, b: &str) -> f64 {
    match_score(a, b)
}

struct HttpResponse {
    status: u16,
    body: Vec<u8>,
    content_type: String,
    elapsed: Duration,
}

impl HttpResponse {
    fn ensure_success(&self) -> Result<(), ProviderError> {
        if (200..300).contains(&self.status) {
            Ok(())
        } else {
            Err(http_error(self.status, &body_snippet(&self.body)))
        }
    }

    fn json(&self) -> Result<Value, ProviderError> {
        serde_json::from_slice(&self.body)
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))
    }
}

fn body_snippet(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim();
    let mut snippet: String = text.chars().take(200).collect();
    if text.chars().count() > 200 {
        snippet.push('…');
    }
    snippet
}

fn http_error(status: u16, message: &str) -> ProviderError {
    if status == 400 && message.to_ascii_lowercase().contains("invalid client") {
        return ProviderError::Auth { status };
    }
    match status {
        401 | 403 => ProviderError::Auth { status },
        429 => ProviderError::RateLimited { status },
        _ => ProviderError::Http {
            status,
            message: message.to_string(),
        },
    }
}

fn classify_ureq(error: ureq::Error) -> ProviderError {
    match error {
        ureq::Error::StatusCode(status) => http_error(status, ""),
        ureq::Error::Timeout(_) => ProviderError::Timeout,
        ureq::Error::Io(error) if error.kind() == std::io::ErrorKind::TimedOut => {
            ProviderError::Timeout
        }
        other => ProviderError::Network(other.to_string()),
    }
}

fn get(
    provider: ProviderKind,
    endpoint: &str,
    url: &str,
    headers: &[(&str, &str)],
) -> Result<HttpResponse, ProviderError> {
    let started = Instant::now();
    tracing::debug!("{provider}: GET {endpoint}");
    let mut request = agent().get(url).header("Accept", "application/json");
    for (key, value) in headers {
        request = request.header(*key, *value);
    }
    let mut response = request.call().map_err(classify_ureq)?;
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let body = response
        .body_mut()
        .with_config()
        .limit(16 * 1024 * 1024)
        .read_to_vec()
        .map_err(|error| ProviderError::Network(error.to_string()))?;
    tracing::debug!(
        "{provider}: response GET {endpoint} status={status} ms={} bytes={} content_type={content_type}",
        started.elapsed().as_millis(),
        body.len()
    );
    Ok(HttpResponse {
        status,
        body,
        content_type,
        elapsed: started.elapsed(),
    })
}

fn post(
    provider: ProviderKind,
    endpoint: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<HttpResponse, ProviderError> {
    let started = Instant::now();
    tracing::debug!("{provider}: POST {endpoint}");
    let mut request = agent()
        .post(url)
        .header("Accept", "application/json")
        .header("Content-Type", "text/plain");
    for (key, value) in headers {
        request = request.header(*key, *value);
    }
    let mut response = request.send(body).map_err(classify_ureq)?;
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let body = response
        .body_mut()
        .with_config()
        .limit(16 * 1024 * 1024)
        .read_to_vec()
        .map_err(|error| ProviderError::Network(error.to_string()))?;
    tracing::debug!(
        "{provider}: response POST {endpoint} status={status} ms={} bytes={} content_type={content_type}",
        started.elapsed().as_millis(),
        body.len()
    );
    Ok(HttpResponse {
        status,
        body,
        content_type,
        elapsed: started.elapsed(),
    })
}

fn map_sgdb(error: SgdbError) -> ProviderError {
    match error {
        SgdbError::NoApiKey => ProviderError::NotConfigured(ProviderKind::SteamGridDb),
        SgdbError::Api { status, message } => http_error(status, &message),
        SgdbError::Request(message) => {
            if message.to_lowercase().contains("timed out") {
                ProviderError::Timeout
            } else {
                ProviderError::Network(message)
            }
        }
        SgdbError::InvalidResponse(message) => ProviderError::InvalidResponse(message),
    }
}

fn url_escape(value: &str) -> String {
    crate::util::url_escape(value)
}

/// Queries a single provider. Never blocks the UI: call from a worker thread.
pub fn fetch(
    kind: ProviderKind,
    game: &Game,
    cfg: &ProviderConfig,
) -> Result<CoverCandidate, ProviderError> {
    fetch_for_grid(kind, game, cfg, GridType::Static)
}

/// Same as [`fetch`], but asks SteamGridDB for the requested grid type.
/// Other providers only expose static artwork and keep that behaviour.
pub fn fetch_for_grid(
    kind: ProviderKind,
    game: &Game,
    cfg: &ProviderConfig,
    grid_kind: GridType,
) -> Result<CoverCandidate, ProviderError> {
    fetch_for_grid_with_fallback(kind, game, cfg, grid_kind, true)
}

/// Like [`fetch_for_grid`], but never substitutes a static SteamGridDB grid
/// when no grid of the requested kind exists. Used to ask specifically whether
/// a game has an animated cover.
pub fn fetch_exact_for_grid(
    kind: ProviderKind,
    game: &Game,
    cfg: &ProviderConfig,
    grid_kind: GridType,
) -> Result<CoverCandidate, ProviderError> {
    fetch_for_grid_with_fallback(kind, game, cfg, grid_kind, false)
}

fn fetch_for_grid_with_fallback(
    kind: ProviderKind,
    game: &Game,
    cfg: &ProviderConfig,
    grid_kind: GridType,
    static_fallback: bool,
) -> Result<CoverCandidate, ProviderError> {
    if !cfg.has_credentials() {
        return Err(ProviderError::NotConfigured(kind));
    }
    let started = Instant::now();
    let result = match kind {
        ProviderKind::SteamGridDb => fetch_sgdb(game, cfg, grid_kind, static_fallback),
        ProviderKind::Igdb => fetch_igdb(game, cfg),
        ProviderKind::Rawg => fetch_rawg(game, cfg),
        ProviderKind::LaunchBox => fetch_launchbox(game),
        ProviderKind::TheGamesDb => fetch_thegamesdb(game, cfg),
        ProviderKind::ScreenScraper => fetch_screenscraper(game, cfg),
        ProviderKind::MobyGames => fetch_mobygames(game, cfg),
        ProviderKind::Steam => fetch_steam(game),
    };
    match &result {
        Ok(candidate) => tracing::info!(
            "cover provider={} game={:?} outcome=found title={:?} resource={} url={} elapsed_ms={}",
            kind,
            game.name,
            candidate.title,
            candidate.resource_id,
            candidate.url,
            started.elapsed().as_millis()
        ),
        Err(error) => tracing::info!(
            "cover provider={} game={:?} outcome={} reason={} elapsed_ms={}",
            kind,
            game.name,
            error.category(),
            error,
            started.elapsed().as_millis()
        ),
    }
    result
}

// ---------------------------------------------------------------------------
// SteamGridDB
// ---------------------------------------------------------------------------

/// Animated grids are optional: an empty result set means the game has no
/// animation, so the static grid must be saved instead.
fn resolved_grid_kind(requested: GridType, grids_empty: bool) -> GridType {
    if grids_empty && requested == GridType::Animated {
        GridType::Static
    } else {
        requested
    }
}

fn pick_grid(grids: &[Grid]) -> Option<&Grid> {
    grids
        .iter()
        .filter(|grid| grid.height > grid.width && !grid.url.is_empty())
        .max_by_key(|grid| (grid.width as u64) * (grid.height as u64))
        .or_else(|| grids.iter().find(|grid| !grid.url.is_empty()))
}

fn sgdb_candidate(title: String, grid: Grid, kind: GridType) -> CoverCandidate {
    CoverCandidate {
        url: grid.url,
        kind,
        provider: ProviderKind::SteamGridDb,
        resource_id: grid.id.to_string(),
        title,
        width: grid.width,
        height: grid.height,
    }
}

/// Grids for a known Steam app id, including the animated -> static fallback
/// unless an exact kind was requested.
fn sgdb_grids_by_steam(
    client: &SgdbClient,
    app_id: &str,
    grid_kind: GridType,
    static_fallback: bool,
) -> Result<Option<(Grid, GridType)>, SgdbError> {
    let grids = client.grids_for_steam(app_id, grid_kind)?;
    let resolved = if static_fallback {
        resolved_grid_kind(grid_kind, grids.is_empty())
    } else {
        grid_kind
    };
    let (grids, grid_kind) = if resolved != grid_kind {
        (client.grids_for_steam(app_id, resolved)?, resolved)
    } else {
        (grids, grid_kind)
    };
    Ok(pick_grid(&grids).cloned().map(|grid| (grid, grid_kind)))
}

fn fetch_sgdb(
    game: &Game,
    cfg: &ProviderConfig,
    grid_kind: GridType,
    static_fallback: bool,
) -> Result<CoverCandidate, ProviderError> {
    let client = SgdbClient::new(cfg.api_key.trim());
    // Direct Steam lookup skips the title search request (one fewer round
    // trip) and cannot pick a wrong title for Steam imports and online-fix
    // games that know their real app id. Fall back to the title search when
    // SteamGridDB has no entry under that app id.
    if let Some(app_id) = steam_known_app_id(game) {
        match sgdb_grids_by_steam(&client, &app_id, grid_kind, static_fallback) {
            Ok(Some((grid, kind))) => {
                tracing::debug!(
                    "SteamGridDB: steam app_id={} game={:?} grid={} kind={}",
                    app_id,
                    game.name,
                    grid.id,
                    kind.api_value()
                );
                return Ok(sgdb_candidate(game.name.clone(), grid, kind));
            }
            Ok(None) | Err(SgdbError::Api { status: 404, .. }) => {}
            Err(error) => return Err(map_sgdb(error)),
        }
    }
    let mut last_missing = ProviderError::NotFound;
    for variant in search_variants(&game.name).into_iter().take(5) {
        let matches = client.search(&variant).map_err(map_sgdb)?;
        tracing::debug!(
            "SteamGridDB: search game={:?} query={:?} results={}",
            game.name,
            variant,
            matches.len()
        );
        let best = matches
            .iter()
            .filter_map(|item| {
                let score = match_score(&game.name, &item.name);
                (score >= MATCH_THRESHOLD).then_some((score, item))
            })
            .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let Some((_, best)) = best else {
            continue;
        };
        let grids = client.grids(best.id, grid_kind).map_err(map_sgdb)?;
        let resolved = if static_fallback {
            resolved_grid_kind(grid_kind, grids.is_empty())
        } else {
            grid_kind
        };
        let (grids, grid_kind) = if resolved != grid_kind {
            (client.grids(best.id, resolved).map_err(map_sgdb)?, resolved)
        } else {
            (grids, grid_kind)
        };
        tracing::debug!(
            "SteamGridDB: game id={} title={:?} grids={} kind={}",
            best.id,
            best.name,
            grids.len(),
            grid_kind.api_value()
        );
        let Some(grid) = pick_grid(&grids) else {
            // With `static_fallback` false an exact animated lookup simply has
            // no cover instead of switching to static grids.
            last_missing = ProviderError::NoCover;
            continue;
        };
        return Ok(sgdb_candidate(best.name.clone(), grid.clone(), grid_kind));
    }
    Err(last_missing)
}

// ---------------------------------------------------------------------------
// IGDB
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct CachedToken {
    client_id: String,
    access: String,
    expires_at: Instant,
}

static IGDB_TOKEN: OnceLock<Mutex<Option<CachedToken>>> = OnceLock::new();

fn igdb_token(cfg: &ProviderConfig) -> Result<String, ProviderError> {
    let client_id = cfg.client_id.trim().to_string();
    let cache = IGDB_TOKEN.get_or_init(|| Mutex::new(None));
    {
        let guard = cache.lock().unwrap_or_else(|poison| poison.into_inner());
        if let Some(token) = guard.as_ref()
            && token.client_id == client_id
            && token.expires_at > Instant::now() + Duration::from_secs(60)
        {
            return Ok(token.access.clone());
        }
    }

    // The token endpoint expects query parameters. The client secret is part of
    // the request but is never logged.
    let mut response = agent()
        .post("https://id.twitch.tv/oauth2/token")
        .query("client_id", &client_id)
        .query("client_secret", cfg.client_secret.trim())
        .query("grant_type", "client_credentials")
        .send_empty()
        .map_err(classify_ureq)?;
    let status = response.status().as_u16();
    let mut body = Vec::new();
    response
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .reader()
        .read_to_end(&mut body)
        .map_err(|error| ProviderError::Network(error.to_string()))?;
    if !(200..300).contains(&status) {
        let error = http_error(status, &body_snippet(&body));
        tracing::warn!(
            "IGDB: token request failed status={} category={}",
            status,
            error.category()
        );
        return Err(error);
    }
    let data: Value = serde_json::from_slice(&body)
        .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
    let access = data["access_token"]
        .as_str()
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| ProviderError::InvalidResponse("missing access_token".into()))?
        .to_string();
    let expires_in = data["expires_in"].as_u64().unwrap_or(3600);
    tracing::info!("IGDB: access token acquired (expires_in={expires_in}s)");
    {
        let mut guard = cache.lock().unwrap_or_else(|poison| poison.into_inner());
        *guard = Some(CachedToken {
            client_id,
            access: access.clone(),
            expires_at: Instant::now() + Duration::from_secs(expires_in),
        });
    }
    Ok(access)
}

fn invalidate_igdb_token() {
    if let Some(cache) = IGDB_TOKEN.get() {
        let mut guard = cache.lock().unwrap_or_else(|poison| poison.into_inner());
        *guard = None;
    }
}

fn escape_igdb(value: &str) -> String {
    value
        .replace(['"', '\\', '\n', '\r'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn igdb_post_json(
    cfg: &ProviderConfig,
    body: &str,
    queries: &mut usize,
) -> Result<Vec<Value>, ProviderError> {
    let headers = |token: &str| {
        vec![
            ("Client-ID", cfg.client_id.trim().to_string()),
            ("Authorization", format!("Bearer {token}")),
        ]
    };
    let mut token = igdb_token(cfg)?;
    let mut attempt = 0;
    loop {
        *queries += 1;
        let header_values = headers(&token);
        let header_refs: Vec<(&str, &str)> = header_values
            .iter()
            .map(|(key, value)| (*key, value.as_str()))
            .collect();
        let response = post(
            ProviderKind::Igdb,
            "api.igdb.com/v4/games",
            "https://api.igdb.com/v4/games",
            &header_refs,
            body,
        )?;
        if response.status == 401 && attempt == 0 {
            tracing::info!("IGDB: token rejected, refreshing once");
            invalidate_igdb_token();
            token = igdb_token(cfg)?;
            attempt += 1;
            continue;
        }
        response.ensure_success()?;
        tracing::debug!(
            "IGDB: response status={} ms={} bytes={} content_type={}",
            response.status,
            response.elapsed.as_millis(),
            response.body.len(),
            response.content_type
        );
        let data = response.json()?;
        return data
            .as_array()
            .cloned()
            .ok_or_else(|| ProviderError::InvalidResponse("expected an array".into()));
    }
}

#[derive(Debug)]
struct IgdbMatch {
    score: f64,
    title: String,
    image_id: String,
    width: u32,
    height: u32,
    release: i64,
    windows: bool,
}

fn igdb_year(item: &Value) -> i64 {
    item["first_release_date"].as_i64().unwrap_or(i64::MAX)
}

fn igdb_windows(item: &Value) -> bool {
    item["platforms"].as_array().is_some_and(|platforms| {
        platforms.iter().any(|platform| {
            platform["name"].as_str().is_some_and(|name| {
                let name = name.to_ascii_lowercase();
                name.contains("windows") || name == "pc" || name.contains("linux")
            })
        })
    })
}

fn igdb_best(results: &[Value], requested: &str) -> Option<IgdbMatch> {
    let mut primary_best: Option<IgdbMatch> = None;
    let mut alternative_best: Option<IgdbMatch> = None;
    for item in results {
        let Some(title) = item["name"].as_str().map(str::to_string) else {
            continue;
        };
        let Some(image_id) = item["cover"]["image_id"].as_str() else {
            continue;
        };
        if image_id.is_empty() {
            continue;
        }
        let base = IgdbMatch {
            score: 0.0,
            title,
            image_id: image_id.to_string(),
            width: item["cover"]["width"].as_u64().unwrap_or(0) as u32,
            height: item["cover"]["height"].as_u64().unwrap_or(0) as u32,
            release: igdb_year(item),
            windows: igdb_windows(item),
        };
        let primary = match_score(requested, &base.title);
        if primary >= MATCH_THRESHOLD {
            let candidate = IgdbMatch {
                score: primary,
                ..base
            };
            if primary_best
                .as_ref()
                .is_none_or(|current| igdb_better(&candidate, current))
            {
                primary_best = Some(candidate);
            }
            continue;
        }
        // Alternative names often alias the original title on remasters and
        // re-releases. They are only considered when the primary title is not
        // a confident match, and only if no primary title matched at all.
        let mut alt_score = 0.0_f64;
        if let Some(alternatives) = item["alternative_names"].as_array() {
            for alternative in alternatives {
                if let Some(name) = alternative["name"].as_str() {
                    alt_score = alt_score.max(match_score(requested, name));
                }
            }
        }
        if alt_score >= MATCH_THRESHOLD {
            let candidate = IgdbMatch {
                score: alt_score,
                ..base
            };
            if alternative_best
                .as_ref()
                .is_none_or(|current| igdb_better(&candidate, current))
            {
                alternative_best = Some(candidate);
            }
        }
    }
    primary_best.or(alternative_best)
}

fn igdb_better(a: &IgdbMatch, b: &IgdbMatch) -> bool {
    if (a.score - b.score).abs() > f64::EPSILON {
        return a.score > b.score;
    }
    if a.windows != b.windows {
        return a.windows;
    }
    // Unqualified titles prefer the original release over a later remaster.
    a.release < b.release
}

fn igdb_candidate(found: IgdbMatch) -> CoverCandidate {
    CoverCandidate {
        url: format!(
            "https://images.igdb.com/igdb/image/upload/t_cover_big_2x/{}.jpg",
            found.image_id
        ),
        provider: ProviderKind::Igdb,
        kind: GridType::Static,
        resource_id: found.image_id,
        title: found.title,
        width: found.width,
        height: found.height,
    }
}

fn fetch_igdb(game: &Game, cfg: &ProviderConfig) -> Result<CoverCandidate, ProviderError> {
    let fields = "name,alternative_names.name,cover.image_id,cover.width,cover.height,first_release_date,platforms.name,version_parent";
    let variants = search_variants(&game.name);
    let mut saw_no_cover = false;
    let mut queries = 0usize;
    let mut best: Option<IgdbMatch> = None;

    for variant in variants.iter().take(5) {
        let body = format!(
            "search \"{}\"; fields {fields}; where version_parent = null; limit 12;",
            escape_igdb(variant)
        );
        let results = igdb_post_json(cfg, &body, &mut queries)?;
        tracing::info!(
            "IGDB: search game={:?} query={:?} results={}",
            game.name,
            variant,
            results.len()
        );
        if results.is_empty() {
            continue;
        }
        if let Some(found) = igdb_best(&results, &game.name) {
            // A near-exact title is safe to use immediately. Weaker matches are
            // kept while the remaining variants run, so a remaster cannot win
            // over the original with the same score.
            if found.score >= 0.97 {
                return Ok(igdb_candidate(found));
            }
            if best
                .as_ref()
                .is_none_or(|current| igdb_better(&found, current))
            {
                best = Some(found);
            }
        }
        if results.iter().any(|item| {
            let title = item["name"].as_str().unwrap_or_default();
            match_score(&game.name, title) >= MATCH_THRESHOLD
                && item["cover"]["image_id"].as_str().is_none()
        }) {
            saw_no_cover = true;
        }
        if queries >= 5 {
            break;
        }
    }

    if let Some(found) = best {
        return Ok(igdb_candidate(found));
    }

    // IGDB's `search` clause sometimes misses titles that are only indexed as
    // alternative names (for example "The Finals"). A wildcard query on both
    // columns is used as a last resort.
    let needle = escape_igdb(&normalize(&game.name));
    if !needle.is_empty() {
        let body = format!(
            "fields {fields}; where name ~ *\"{needle}\"* | alternative_names.name ~ *\"{needle}\"*; limit 20;"
        );
        let results = igdb_post_json(cfg, &body, &mut queries)?;
        tracing::info!(
            "IGDB: wildcard game={:?} query={:?} results={}",
            game.name,
            needle,
            results.len()
        );
        if let Some(found) = igdb_best(&results, &game.name) {
            return Ok(igdb_candidate(found));
        }
    }

    if saw_no_cover {
        Err(ProviderError::NoCover)
    } else {
        Err(ProviderError::NotFound)
    }
}

// ---------------------------------------------------------------------------
// RAWG
// ---------------------------------------------------------------------------

fn fetch_rawg(game: &Game, cfg: &ProviderConfig) -> Result<CoverCandidate, ProviderError> {
    let mut last_missing = ProviderError::NotFound;
    for variant in search_variants(&game.name).into_iter().take(5) {
        let url = format!(
            "https://api.rawg.io/api/games?key={}&search={}&search_precise=true&page_size=10",
            cfg.api_key.trim(),
            url_escape(&variant)
        );
        let response = get(ProviderKind::Rawg, "api.rawg.io/api/games", &url, &[])?;
        response.ensure_success()?;
        let data = response.json()?;
        let results = data["results"]
            .as_array()
            .ok_or_else(|| ProviderError::InvalidResponse("missing results array".into()))?;
        tracing::info!(
            "RAWG: search game={:?} query={:?} results={} status={} ms={}",
            game.name,
            variant,
            results.len(),
            response.status,
            response.elapsed.as_millis()
        );
        let best = results
            .iter()
            .filter_map(|item| {
                let title = item["name"].as_str()?;
                let image = item["background_image"].as_str()?;
                // RAWG uses screenshots as `background_image` when a game has
                // no real cover; those must never become a cover.
                if image.is_empty() || image.contains("/screenshots/") {
                    return None;
                }
                let score = match_score(&game.name, title);
                (score >= MATCH_THRESHOLD).then_some((
                    score,
                    title.to_string(),
                    image.to_string(),
                    item["id"].to_string(),
                ))
            })
            .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        if let Some((_, title, url, id)) = best {
            tracing::debug!("RAWG: selected title={:?} id={} image={}", title, id, url);
            return Ok(CoverCandidate {
                url,
                provider: ProviderKind::Rawg,
                kind: GridType::Static,
                resource_id: id,
                title,
                width: 0,
                height: 0,
            });
        }
        last_missing = ProviderError::NotFound;
    }
    Err(last_missing)
}

// ---------------------------------------------------------------------------
// LaunchBox Games Database
// ---------------------------------------------------------------------------

fn launchbox_front(detail: &Value) -> Option<(String, u32, u32)> {
    let images = detail["gameImages"].as_array()?;
    let mut best: Option<(u8, &Value)> = None;
    for image in images {
        let key = image["imageTypeKey"].as_u64().unwrap_or(0);
        let name = image["imageTypeName"].as_str().unwrap_or_default();
        if key != 11 && !name.starts_with("Box - Front") {
            continue;
        }
        let region = image["regionName"].as_str().unwrap_or_default();
        let rank = match region {
            "North America" => 0,
            "Europe" => 1,
            "World" => 2,
            _ => 3,
        };
        if best.as_ref().is_none_or(|(current, _)| rank < *current) {
            best = Some((rank, image));
        }
    }
    let (_, image) = best?;
    let file = image["fullGameImageFileName"]
        .as_str()
        .filter(|name| !name.is_empty())
        .or_else(|| image["imageFileName"].as_str())?;
    Some((
        file.to_string(),
        image["fullGameImageWidth"].as_u64().unwrap_or(0) as u32,
        image["fullGameImageHeight"].as_u64().unwrap_or(0) as u32,
    ))
}

fn fetch_launchbox(game: &Game) -> Result<CoverCandidate, ProviderError> {
    let mut last_missing = ProviderError::NotFound;
    for variant in search_variants(&game.name).into_iter().take(4) {
        let url = format!(
            "https://gamesdb-api.launchbox-app.com/api/search?title={}",
            url_escape(&variant)
        );
        let response = get(
            ProviderKind::LaunchBox,
            "gamesdb-api.launchbox-app.com/api/search",
            &url,
            &[],
        )?;
        response.ensure_success()?;
        let data = response.json()?;
        let results = data["data"]
            .as_array()
            .ok_or_else(|| ProviderError::InvalidResponse("missing data array".into()))?;
        tracing::info!(
            "LaunchBox: search game={:?} query={:?} results={} status={} ms={}",
            game.name,
            variant,
            results.len(),
            response.status,
            response.elapsed.as_millis()
        );
        let best = results
            .iter()
            .filter_map(|item| {
                let title = item["name"].as_str()?;
                let key = item["gameKey"].as_u64()?;
                let score = match_score(&game.name, title);
                (score >= MATCH_THRESHOLD).then_some((score, title.to_string(), key))
            })
            .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let Some((_, title, key)) = best else {
            continue;
        };
        let detail_url = format!("https://gamesdb-api.launchbox-app.com/api/games/details/{key}");
        let detail_response = get(
            ProviderKind::LaunchBox,
            "gamesdb-api.launchbox-app.com/api/games/details",
            &detail_url,
            &[],
        )?;
        detail_response.ensure_success()?;
        let detail = detail_response.json()?;
        let Some((file, width, height)) = launchbox_front(&detail) else {
            last_missing = ProviderError::NoCover;
            continue;
        };
        tracing::debug!(
            "LaunchBox: selected gameKey={} title={:?} image={}",
            key,
            title,
            file
        );
        return Ok(CoverCandidate {
            url: format!("https://images.launchbox-app.com/{file}"),
            provider: ProviderKind::LaunchBox,
            kind: GridType::Static,
            resource_id: key.to_string(),
            title,
            width,
            height,
        });
    }
    Err(last_missing)
}

// ---------------------------------------------------------------------------
// TheGamesDB
// ---------------------------------------------------------------------------

fn tgdb_images(images: &Value) -> Vec<&Value> {
    match images {
        Value::Array(items) => items.iter().collect(),
        Value::Object(map) => map
            .values()
            .filter_map(Value::as_array)
            .flat_map(|items| items.iter())
            .collect(),
        _ => Vec::new(),
    }
}

fn tgdb_base_url(data: &Value) -> String {
    data["base_url"]["original"]
        .as_str()
        .or_else(|| data["base_url"]["boxart"]["original"].as_str())
        .unwrap_or("https://cdn.thegamesdb.net/images/original/")
        .to_string()
}

fn fetch_thegamesdb(game: &Game, cfg: &ProviderConfig) -> Result<CoverCandidate, ProviderError> {
    for variant in search_variants(&game.name).into_iter().take(4) {
        let url = format!(
            "https://api.thegamesdb.net/v1/Games/ByGameName?apikey={}&name={}",
            cfg.api_key.trim(),
            url_escape(&variant)
        );
        let response = get(
            ProviderKind::TheGamesDb,
            "api.thegamesdb.net/v1/Games/ByGameName",
            &url,
            &[],
        )?;
        response.ensure_success()?;
        let data = response.json()?;
        let games = data["data"]["games"]
            .as_array()
            .ok_or_else(|| ProviderError::InvalidResponse("missing games array".into()))?;
        tracing::info!(
            "TheGamesDB: search game={:?} query={:?} results={} status={} ms={}",
            game.name,
            variant,
            games.len(),
            response.status,
            response.elapsed.as_millis()
        );
        let best = games
            .iter()
            .filter_map(|item| {
                // The API exposes `game_title`; older examples used
                // `game_name`. Both are accepted for compatibility.
                let title = item["game_title"]
                    .as_str()
                    .or_else(|| item["game_name"].as_str())?;
                let id = item["id"].as_u64()?;
                let score = match_score(&game.name, title);
                if score < MATCH_THRESHOLD {
                    return None;
                }
                let pc = item["platform"].as_u64() == Some(1);
                Some((score, pc, title.to_string(), id))
            })
            .max_by(|a, b| {
                a.0.partial_cmp(&b.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.1.cmp(&b.1))
            });
        let Some((_, _, title, id)) = best else {
            continue;
        };

        let art_url = format!(
            "https://api.thegamesdb.net/v1/Games/Images?apikey={}&games_id={}&types=boxart",
            cfg.api_key.trim(),
            id
        );
        let art_response = get(
            ProviderKind::TheGamesDb,
            "api.thegamesdb.net/v1/Games/Images",
            &art_url,
            &[],
        )?;
        art_response.ensure_success()?;
        let art = art_response.json()?;
        let base = tgdb_base_url(&art["data"]);
        let images = tgdb_images(&art["data"]["images"]);
        let image = images
            .iter()
            .find(|image| {
                image["type"].as_str() == Some("boxart") && image["side"].as_str() == Some("front")
            })
            .or_else(|| {
                images
                    .iter()
                    .find(|image| image["type"].as_str() == Some("boxart"))
            })
            .and_then(|image| image["filename"].as_str())
            .ok_or(ProviderError::NoCover)?;
        tracing::debug!(
            "TheGamesDB: selected id={} title={:?} image={}",
            id,
            title,
            image
        );
        return Ok(CoverCandidate {
            url: format!(
                "{}{}",
                base.trim_end_matches('/').to_string() + "/",
                image.trim_start_matches('/')
            ),
            provider: ProviderKind::TheGamesDb,
            kind: GridType::Static,
            resource_id: id.to_string(),
            title,
            width: 0,
            height: 0,
        });
    }
    Err(ProviderError::NotFound)
}

// ---------------------------------------------------------------------------
// Steam
// ---------------------------------------------------------------------------

/// Steam storefront search. Public, no key, no account.
const STEAM_STORE_SEARCH: &str = "https://store.steampowered.com/api/storesearch";
/// The same public CDN the Steam client uses for its grid artwork.
const STEAM_CDN: &str = "https://cdn.cloudflare.steamstatic.com/steam/apps";
/// Store metadata used by the Steam client itself, including every asset name.
const STEAM_STORE_ITEMS: &str = "https://api.steampowered.com/IStoreBrowseService/GetItems/v1";
const STEAM_ASSET_BASE: &str = "https://shared.steamstatic.com/store_item_assets/";
const STEAM_COMMUNITY_BASE: &str = "https://shared.steamstatic.com/community_assets/images/apps";

/// Every piece of artwork Steam publishes for one app.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SteamAssets {
    pub app_id: String,
    pub name: String,
    /// 600x900 portrait capsule.
    pub cover: Option<String>,
    /// Wide library hero (1920x620 or larger).
    pub hero: Option<String>,
    /// Transparent title logo.
    pub logo: Option<String>,
    /// Square client icon (32x32), the one Steam uses for shortcuts.
    pub icon: Option<String>,
}

fn numeric_app_id(value: &str) -> Option<String> {
    let id = value.trim();
    (!id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())).then(|| id.to_string())
}

/// Steam app id when the game carries one: Steam imports have it in `app_id`,
/// local and Epic online-fix imports know the real app id from the fix files.
pub fn steam_known_app_id(game: &Game) -> Option<String> {
    game.app_id.as_deref().and_then(numeric_app_id).or_else(|| {
        game.meta
            .get("onlinefix_app_id")
            .and_then(|value| value.as_str())
            .and_then(numeric_app_id)
    })
}

/// Portrait capsule URLs for an app id, best (and smallest) first.
fn steam_cover_urls(app_id: &str) -> [String; 2] {
    [
        format!("{STEAM_CDN}/{app_id}/library_600x900.jpg"),
        format!("{STEAM_CDN}/{app_id}/library_600x900_2x.jpg"),
    ]
}

/// Store results for a title, best first.
///
/// Store names often carry an edition word, a subtitle or a trademark symbol,
/// so the score alone can tie ("Half-Life 2" and "Half-Life 2: Update"). An
/// exact normalized match wins, then the shorter name, because the base game
/// is the shorter entry.
fn steam_matches(requested: &str, data: &Value) -> Vec<(String, String)> {
    let requested_norm = normalize(requested);
    let Some(items) = data["items"].as_array() else {
        return Vec::new();
    };
    let mut scored: Vec<(f64, bool, usize, String, String)> = Vec::new();
    for item in items {
        if item["type"].as_str().is_some_and(|kind| kind != "app") {
            continue;
        }
        let (Some(name), Some(id)) = (item["name"].as_str(), item["id"].as_u64()) else {
            continue;
        };
        let score = match_score(requested, name);
        if score < MATCH_THRESHOLD {
            continue;
        }
        scored.push((
            score,
            normalize(name) == requested_norm,
            name.chars().count(),
            id.to_string(),
            name.to_string(),
        ));
    }
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.4.cmp(&b.4))
    });
    scored
        .into_iter()
        .map(|(_, _, _, id, name)| (id, name))
        .collect()
}

fn steam_search(query: &str) -> Result<Vec<(String, String)>, ProviderError> {
    let url = format!(
        "{STEAM_STORE_SEARCH}/?term={}&l=english&cc=us",
        url_escape(query)
    );
    let response = get(
        ProviderKind::Steam,
        "store.steampowered.com/api/storesearch",
        &url,
        &[],
    )?;
    response.ensure_success()?;
    let data = response.json()?;
    tracing::info!(
        "Steam: search query={query:?} results={} status={} ms={}",
        data["items"].as_array().map_or(0, |items| items.len()),
        response.status,
        response.elapsed.as_millis()
    );
    Ok(steam_matches(query, &data))
}

/// True when the CDN really serves an image at this URL. Some delisted apps
/// answer 200 with an empty body, so the content type is checked too. A
/// transport error is reported as "not proven" instead of aborting the
/// caller: the next candidate (or the store-asset fallback) may still work,
/// and the eventual download re-validates the payload anyway.
fn steam_image_exists(url: &str) -> bool {
    let response = match agent().head(url).header("Accept", "image/*").call() {
        Ok(response) => response,
        Err(error) => {
            tracing::debug!("Steam HEAD {url} failed: {}", classify_ureq(error));
            return false;
        }
    };
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return false;
    }
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    content_type.starts_with("image/")
}

/// Resolves the Steam app id for a game: directly for Steam imports, by title
/// on the public store search otherwise.
pub fn steam_app_id(game: &Game) -> Result<Option<String>, ProviderError> {
    if let Some(app_id) = steam_known_app_id(game) {
        return Ok(Some(app_id));
    }
    for variant in search_variants(&game.name).into_iter().take(4) {
        if let Some((app_id, _)) = steam_search(&variant)?.into_iter().next() {
            return Ok(Some(app_id));
        }
    }
    Ok(None)
}

fn steam_store_url(format: &str, filename: &str) -> String {
    format!(
        "{STEAM_ASSET_BASE}{}",
        format.replace("${FILENAME}", filename)
    )
}

/// Parses the `GetItems` store entry into public URLs.
fn parse_steam_assets(app_id: &str, item: &Value) -> SteamAssets {
    let format = item["assets"]["asset_url_format"]
        .as_str()
        .unwrap_or_default();
    let asset = |key: &str| {
        item["assets"][key]
            .as_str()
            .filter(|filename| !filename.is_empty() && !format.is_empty())
            .map(|filename| steam_store_url(format, filename))
    };
    let icon = item["assets"]["community_icon"]
        .as_str()
        .filter(|hash| !hash.is_empty())
        .map(|hash| format!("{STEAM_COMMUNITY_BASE}/{app_id}/{hash}.jpg"));
    SteamAssets {
        app_id: app_id.to_string(),
        name: item["name"].as_str().unwrap_or_default().to_string(),
        cover: asset("library_capsule"),
        hero: asset("library_hero"),
        logo: asset("logo").or_else(|| {
            // Older entries do not list the logo; the client CDN still has it.
            Some(format!("{STEAM_CDN}/{app_id}/logo.png"))
        }),
        icon,
    }
}

fn steam_browse_item(app_id: &str) -> Result<Value, ProviderError> {
    let input = format!(
        r#"{{"ids":[{{"appid":{app_id}}}],"context":{{"language":"english","country_code":"US"}},"data_request":{{"include_assets":true}}}}"#
    );
    let url = format!("{STEAM_STORE_ITEMS}?input_json={}", url_escape(&input));
    let response = get(
        ProviderKind::Steam,
        "api.steampowered.com/IStoreBrowseService/GetItems",
        &url,
        &[],
    )?;
    response.ensure_success()?;
    response.json()
}

/// Store metadata and asset names for one app id.
fn steam_browse_assets(app_id: &str) -> Result<SteamAssets, ProviderError> {
    let data = steam_browse_item(app_id)?;
    let item = &data["response"]["store_items"][0];
    if item.is_null() {
        return Err(ProviderError::NotFound);
    }
    Ok(parse_steam_assets(app_id, item))
}

/// Artwork for one game, resolved through the Steam store search when needed.
pub fn steam_assets(game: &Game) -> Result<SteamAssets, ProviderError> {
    let app_id = steam_app_id(game)?.ok_or(ProviderError::NotFound)?;
    steam_browse_assets(&app_id)
}

/// Downloads an image returned by a provider. Shared with the artwork and
/// desktop icon code so limits and error mapping stay identical.
pub fn fetch_image(url: &str) -> Result<Vec<u8>, ProviderError> {
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return Err(ProviderError::ImageUrl(url.to_string()));
    }
    let mut response = crate::net::download_agent()
        .get(url)
        .header("Accept", "image/*")
        .call()
        .map_err(classify_ureq)?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(http_error(status, ""));
    }
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let bytes = response
        .body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_to_vec()
        .map_err(|error| ProviderError::Network(error.to_string()))?;
    if content_type.starts_with("text/") {
        return Err(ProviderError::Download(format!(
            "unexpected content type {content_type}"
        )));
    }
    Ok(bytes)
}

/// Steam covers every game, not just the ones from the Steam library: a Steam
/// import uses its app id directly, anything else is matched by title on the
/// public store search. Several matches are tried because the closest one can
/// have no portrait capsule (for example "Half-Life 2: Update").
fn fetch_steam(game: &Game) -> Result<CoverCandidate, ProviderError> {
    let mut matches: Vec<(String, String)> = Vec::new();
    if let Some(app_id) = steam_known_app_id(game) {
        matches.push((app_id, game.name.clone()));
    } else {
        for variant in search_variants(&game.name).into_iter().take(4) {
            let found = steam_search(&variant)?;
            if !found.is_empty() {
                matches = found;
                break;
            }
        }
    }

    for (app_id, mut title) in matches.into_iter().take(4) {
        let urls = steam_cover_urls(&app_id);
        let candidate = |url: String, title: String| CoverCandidate {
            url,
            kind: GridType::Static,
            provider: ProviderKind::Steam,
            resource_id: app_id.clone(),
            title,
            width: 600,
            height: 900,
        };
        if steam_image_exists(&urls[0]) {
            tracing::debug!(
                "Steam: selected appid={app_id} title={title:?} image={}",
                urls[0]
            );
            return Ok(candidate(urls[0].clone(), title));
        }
        // Newer apps often lack the predictable CDN capsule and only publish
        // a hashed store asset. Probe the 2x capsule and the store entry at
        // the same time so the two round trips overlap; use the 2x URL first
        // to preserve the original preference order.
        let (has_large, browse) = std::thread::scope(|scope| {
            let large = scope.spawn(|| steam_image_exists(&urls[1]));
            let browse = steam_browse_assets(&app_id).ok();
            (large.join().unwrap_or(false), browse)
        });
        if has_large {
            tracing::debug!(
                "Steam: selected appid={app_id} title={title:?} image={}",
                urls[1]
            );
            return Ok(candidate(urls[1].clone(), title));
        }
        // The store entry knows the real file name, which is what PEAK and
        // other recent releases need.
        if let Some((name, url)) =
            browse.and_then(|assets| assets.cover.map(|cover| (assets.name, cover)))
            && steam_image_exists(&url)
        {
            if !name.is_empty() {
                title = name;
            }
            tracing::debug!(
                "Steam: selected appid={app_id} title={title:?} image={url} (store asset)"
            );
            return Ok(candidate(url, title));
        }
    }
    if steam_known_app_id(game).is_some() {
        Err(ProviderError::NoCover)
    } else {
        Err(ProviderError::NotFound)
    }
}

// ---------------------------------------------------------------------------
// MobyGames
// ---------------------------------------------------------------------------

fn moby_title(item: &Value, requested: &str) -> (f64, String) {
    let mut best = item["title"]
        .as_str()
        .map(|title| (match_score(requested, title), title.to_string()))
        .unwrap_or((0.0, String::new()));
    if best.0 < MATCH_THRESHOLD
        && let Some(alternatives) = item["alternate_titles"].as_array()
    {
        for alternative in alternatives {
            if let Some(title) = alternative["title"].as_str() {
                let score = match_score(requested, title);
                if score > best.0 {
                    best = (score, title.to_string());
                }
            }
        }
    }
    best
}

fn moby_cover(item: &Value) -> Option<(String, u32, u32)> {
    let image = item["sample_cover"]["image"].as_str()?;
    (!image.is_empty()).then(|| {
        (
            image.replace("http://", "https://"),
            item["sample_cover"]["width"].as_u64().unwrap_or(0) as u32,
            item["sample_cover"]["height"].as_u64().unwrap_or(0) as u32,
        )
    })
}

fn moby_platform_cover(
    http: &ureq::Agent,
    game_id: u64,
    platform_id: u64,
    api_key: &str,
    queries: &mut usize,
) -> Result<Option<(String, u32, u32)>, ProviderError> {
    let url = format!(
        "https://api.mobygames.com/v1/games/{game_id}/platforms/{platform_id}/covers?api_key={}",
        url_escape(api_key)
    );
    *queries += 1;
    let mut response = http.get(&url).call().map_err(classify_ureq)?;
    let status = response.status().as_u16();
    let mut body = Vec::new();
    response
        .body_mut()
        .with_config()
        .limit(8 * 1024 * 1024)
        .reader()
        .read_to_end(&mut body)
        .map_err(|error| ProviderError::Network(error.to_string()))?;
    if !(200..300).contains(&status) {
        return Err(http_error(status, &body_snippet(&body)));
    }
    let data: Value = serde_json::from_slice(&body)
        .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
    let cover = data["cover_groups"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|group| group["covers"].as_array().into_iter().flatten())
        .find(|cover| cover["scan_of"].as_str() == Some("Front Cover"))
        .or_else(|| {
            data["cover_groups"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|group| group["covers"].as_array().into_iter().flatten())
                .next()
        });
    Ok(cover.and_then(|cover| {
        cover["image"].as_str().map(|image| {
            (
                image.replace("http://", "https://"),
                cover["width"].as_u64().unwrap_or(0) as u32,
                cover["height"].as_u64().unwrap_or(0) as u32,
            )
        })
    }))
}

fn fetch_mobygames(game: &Game, cfg: &ProviderConfig) -> Result<CoverCandidate, ProviderError> {
    let http = agent();
    let mut last_missing = ProviderError::NotFound;
    for variant in search_variants(&game.name).into_iter().take(4) {
        let url = format!(
            "https://api.mobygames.com/v1/games?api_key={}&title={}&limit=10&format=normal",
            url_escape(cfg.api_key.trim()),
            url_escape(&variant)
        );
        let mut response = http.get(&url).call().map_err(classify_ureq)?;
        let status = response.status().as_u16();
        let mut body = Vec::new();
        response
            .body_mut()
            .with_config()
            .limit(16 * 1024 * 1024)
            .reader()
            .read_to_end(&mut body)
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        if !(200..300).contains(&status) {
            return Err(http_error(status, &body_snippet(&body)));
        }
        let data: Value = serde_json::from_slice(&body)
            .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
        let games = data["games"]
            .as_array()
            .ok_or_else(|| ProviderError::InvalidResponse("missing games array".into()))?;
        tracing::info!(
            "MobyGames: search game={:?} query={:?} results={} status={}",
            game.name,
            variant,
            games.len(),
            status
        );
        let best = games
            .iter()
            .filter_map(|item| {
                let (score, title) = moby_title(item, &game.name);
                if score < MATCH_THRESHOLD {
                    return None;
                }
                Some((score, title, item))
            })
            .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let Some((_, title, item)) = best else {
            continue;
        };
        let id = item["game_id"].as_u64().unwrap_or(0);
        if let Some((image, width, height)) = moby_cover(item) {
            tracing::debug!("MobyGames: selected game_id={} title={:?}", id, title);
            return Ok(CoverCandidate {
                url: image,
                provider: ProviderKind::MobyGames,
                kind: GridType::Static,
                resource_id: id.to_string(),
                title,
                width,
                height,
            });
        }
        // `/games` only carries a sample cover. Ask the platform covers
        // endpoint when the sample is missing (for example for Windows-only
        // entries).
        let platform = item["platforms"]
            .as_array()
            .and_then(|platforms| {
                platforms
                    .iter()
                    .find(|platform| {
                        platform["platform_name"]
                            .as_str()
                            .is_some_and(|name| name.eq_ignore_ascii_case("Windows"))
                    })
                    .or_else(|| platforms.first())
            })
            .and_then(|platform| platform["platform_id"].as_u64());
        let mut queries = 1;
        if let Some(platform_id) = platform
            && let Some((image, width, height)) =
                moby_platform_cover(http, id, platform_id, cfg.api_key.trim(), &mut queries)?
        {
            tracing::debug!(
                "MobyGames: selected game_id={} platform={} title={:?}",
                id,
                platform_id,
                title
            );
            return Ok(CoverCandidate {
                url: image,
                provider: ProviderKind::MobyGames,
                kind: GridType::Static,
                resource_id: id.to_string(),
                title,
                width,
                height,
            });
        }
        last_missing = ProviderError::NoCover;
    }
    Err(last_missing)
}

// ---------------------------------------------------------------------------
// ScreenScraper
// ---------------------------------------------------------------------------

fn screenscraper_names(item: &Value) -> Vec<String> {
    let mut names = Vec::new();
    if let Some(name) = item["nom"].as_str() {
        names.push(name.to_string());
    }
    if let Some(noms) = item["noms"].as_object() {
        for key in ["nom_ss", "nom_wor", "nom_eu", "nom_us", "nom_jp"] {
            if let Some(name) = noms.get(key).and_then(Value::as_str) {
                names.push(name.to_string());
            }
        }
        names.extend(noms.values().filter_map(Value::as_str).map(str::to_string));
    }
    names.sort();
    names.dedup();
    names
}

fn screenscraper_cover(item: &Value) -> Option<(String, u32, u32)> {
    let medias = item["medias"].as_array()?;
    let media = medias.iter().find(|media| {
        media["type"]
            .as_str()
            .is_some_and(|kind| kind.starts_with("box-2D"))
    })?;
    let url = media["url"].as_str()?;
    let url = if url.starts_with("//") {
        format!("https:{url}")
    } else if url.starts_with('/') {
        format!("https://www.screenscraper.fr{url}")
    } else {
        url.to_string()
    };
    Some((
        url,
        media["width"].as_u64().unwrap_or(0) as u32,
        media["height"].as_u64().unwrap_or(0) as u32,
    ))
}

fn screenscraper_credentials(
    cfg: &ProviderConfig,
) -> Result<(String, String, String), ProviderError> {
    let devid = cfg.client_id.trim();
    let devpassword = cfg.client_secret.trim();
    if devid.is_empty() || devpassword.is_empty() {
        return Err(ProviderError::NotConfigured(ProviderKind::ScreenScraper));
    }
    let mut user = String::new();
    if !cfg.username.trim().is_empty() && !cfg.password.trim().is_empty() {
        user = format!(
            "&ssid={}&sspassword={}",
            url_escape(cfg.username.trim()),
            url_escape(cfg.password.trim())
        );
    }
    Ok((devid.to_string(), devpassword.to_string(), user))
}

fn fetch_screenscraper(game: &Game, cfg: &ProviderConfig) -> Result<CoverCandidate, ProviderError> {
    let (devid, devpassword, user) = screenscraper_credentials(cfg)?;
    let mut last_missing = ProviderError::NotFound;
    for variant in search_variants(&game.name).into_iter().take(3) {
        let url = format!(
            "https://api.screenscraper.fr/api2/jeuRecherche.php?devid={}&devpassword={}&softname=rogue-launcher&output=json&recherche={}&systemeid=138{}",
            url_escape(&devid),
            url_escape(&devpassword),
            url_escape(&variant),
            user
        );
        let response = get(
            ProviderKind::ScreenScraper,
            "api.screenscraper.fr/api2/jeuRecherche.php",
            &url,
            &[],
        )?;
        response.ensure_success()?;
        let data = response.json()?;
        let games = data
            .pointer("/response/jeux")
            .or_else(|| data.get("jeux"))
            .and_then(Value::as_array)
            .ok_or_else(|| ProviderError::InvalidResponse("missing jeux array".into()))?;
        tracing::info!(
            "ScreenScraper: search game={:?} query={:?} results={} status={} ms={}",
            game.name,
            variant,
            games.len(),
            response.status,
            response.elapsed.as_millis()
        );
        let best = games
            .iter()
            .filter_map(|item| {
                let id = item["id"].as_u64()?;
                let mut score = 0.0_f64;
                for name in screenscraper_names(item) {
                    score = score.max(match_score(&game.name, &name));
                }
                (score >= MATCH_THRESHOLD).then_some((score, id, item))
            })
            .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let Some((_, id, item)) = best else {
            continue;
        };
        let title = screenscraper_names(item)
            .into_iter()
            .next()
            .unwrap_or_else(|| game.name.clone());
        if let Some((image, width, height)) = screenscraper_cover(item) {
            tracing::debug!("ScreenScraper: selected id={} title={:?}", id, title);
            return Ok(CoverCandidate {
                url: image,
                provider: ProviderKind::ScreenScraper,
                kind: GridType::Static,
                resource_id: id.to_string(),
                title,
                width,
                height,
            });
        }
        let info_url = format!(
            "https://api.screenscraper.fr/api2/jeuInfos.php?devid={}&devpassword={}&softname=rogue-launcher&output=json&gameid={}&systemeid=138{}",
            url_escape(&devid),
            url_escape(&devpassword),
            id,
            user
        );
        let info_response = get(
            ProviderKind::ScreenScraper,
            "api.screenscraper.fr/api2/jeuInfos.php",
            &info_url,
            &[],
        )?;
        info_response.ensure_success()?;
        let info = info_response.json()?;
        let jeu = info
            .pointer("/response/jeu")
            .or_else(|| info.get("jeu"))
            .ok_or_else(|| ProviderError::InvalidResponse("missing jeu object".into()))?;
        let Some((image, width, height)) = screenscraper_cover(jeu) else {
            last_missing = ProviderError::NoCover;
            continue;
        };
        tracing::debug!("ScreenScraper: selected gameid={} title={:?}", id, title);
        return Ok(CoverCandidate {
            url: image,
            provider: ProviderKind::ScreenScraper,
            kind: GridType::Static,
            resource_id: id.to_string(),
            title,
            width,
            height,
        });
    }
    Err(last_missing)
}

// ---------------------------------------------------------------------------
// Fallback, diagnostics and downloads
// ---------------------------------------------------------------------------

/// Tries providers in configured order, stopping at the first usable cover.
///
/// The observer receives an event before and after every provider so the UI can
/// show the source currently being queried. Cancellation is checked before each
/// provider and before each download; in-flight HTTP requests finish normally.
pub fn fetch_with_fallback(
    game: &Game,
    configs: &[ProviderConfig],
    fallback: bool,
    cancel: &AtomicBool,
    observer: impl FnMut(ProviderEvent),
) -> CoverSearchResult {
    fetch_with_fallback_for_grid(game, configs, fallback, cancel, GridType::Static, observer)
}

/// Provider fallback loop with an explicit SteamGridDB grid type.
pub fn fetch_with_fallback_for_grid(
    game: &Game,
    configs: &[ProviderConfig],
    fallback: bool,
    cancel: &AtomicBool,
    grid_kind: GridType,
    observer: impl FnMut(ProviderEvent),
) -> CoverSearchResult {
    fetch_with_fallback_impl(game, configs, fallback, cancel, grid_kind, false, observer)
}

/// Like [`fetch_with_fallback_for_grid`], but requests exactly `grid_kind`
/// without the animated-to-static fallback. Used to fetch an animated cover
/// alongside the static one.
pub fn fetch_with_fallback_exact_for_grid(
    game: &Game,
    configs: &[ProviderConfig],
    fallback: bool,
    cancel: &AtomicBool,
    grid_kind: GridType,
    observer: impl FnMut(ProviderEvent),
) -> CoverSearchResult {
    fetch_with_fallback_impl(game, configs, fallback, cancel, grid_kind, true, observer)
}

fn fetch_with_fallback_impl(
    game: &Game,
    configs: &[ProviderConfig],
    fallback: bool,
    cancel: &AtomicBool,
    grid_kind: GridType,
    exact: bool,
    mut observer: impl FnMut(ProviderEvent),
) -> CoverSearchResult {
    let mut result = CoverSearchResult::default();
    for cfg in configs {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if !cfg.enabled || !cfg.has_credentials() {
            if cfg.enabled && !cfg.has_credentials() {
                tracing::debug!(
                    "cover provider={} game={:?} skipped: not configured",
                    cfg.kind,
                    game.name
                );
            }
            continue;
        }
        observer(ProviderEvent::Started(cfg.kind));
        let started = Instant::now();
        let fetched = if exact {
            fetch_exact_for_grid(cfg.kind, game, cfg, grid_kind)
        } else {
            fetch_for_grid(cfg.kind, game, cfg, grid_kind)
        };
        let elapsed_ms = started.elapsed().as_millis();
        let attempt = match &fetched {
            Ok(_) => ProviderAttempt {
                provider: cfg.kind,
                outcome: AttemptOutcome::Found,
                message: None,
                elapsed_ms,
                queries: 1,
            },
            Err(error) if error.is_missing() => ProviderAttempt {
                provider: cfg.kind,
                outcome: if matches!(error, ProviderError::NoCover) {
                    AttemptOutcome::NoCover
                } else {
                    AttemptOutcome::NotFound
                },
                message: Some(error.to_string()),
                elapsed_ms,
                queries: 1,
            },
            Err(error) => ProviderAttempt {
                provider: cfg.kind,
                outcome: AttemptOutcome::Failed,
                message: Some(error.to_string()),
                elapsed_ms,
                queries: 1,
            },
        };
        tracing::info!(
            "cover search game={:?} provider={} outcome={} elapsed_ms={}",
            game.name,
            cfg.kind,
            attempt.outcome.label(),
            elapsed_ms
        );
        result.attempts.push(attempt);
        observer(ProviderEvent::Finished(cfg.kind));
        match fetched {
            Ok(candidate) => {
                result.candidate = Some(candidate);
                return result;
            }
            Err(_) if !fallback => break,
            Err(_) => {}
        }
    }
    result
}

/// Performs a real query (not just a token check) on the configured provider.
pub fn test_connection(cfg: &ProviderConfig) -> Result<String, ProviderError> {
    if !cfg.has_credentials() {
        return Err(ProviderError::NotConfigured(cfg.kind));
    }
    let game = Game::new(
        "probe:cover",
        "Halo",
        crate::model::Source::Local,
        crate::model::LaunchMode::Native,
    );
    match fetch(cfg.kind, &game, cfg) {
        Ok(candidate) => Ok(format!(
            "OK: found {:?} ({} · {})",
            candidate.title, candidate.provider, candidate.resource_id
        )),
        Err(error) if error.is_missing() => Ok(format!(
            "OK: endpoint and credentials work, no cover for the probe title ({})",
            error.category()
        )),
        Err(error) => Err(error),
    }
}

fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    crate::covers::sniff_image_extension(bytes)
}

fn transient_download_error(error: &ProviderError) -> bool {
    matches!(
        error,
        ProviderError::Timeout
            | ProviderError::Network(_)
            | ProviderError::Download(_)
            | ProviderError::RateLimited { .. }
    ) || matches!(error, ProviderError::Http { status, .. } if *status >= 500)
}

fn download_candidate_once(
    candidate: &CoverCandidate,
    game: &Game,
    dirs: &crate::paths::AppDirs,
) -> Result<(std::path::PathBuf, usize, String), ProviderError> {
    let mut response = crate::net::download_agent()
        .get(&candidate.url)
        .header("Accept", "image/*")
        .call()
        .map_err(classify_ureq)?;
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let bytes = response
        .body_mut()
        .with_config()
        .limit(80 * 1024 * 1024)
        .read_to_vec()
        .map_err(|error| ProviderError::Download(error.to_string()))?;
    if !(200..300).contains(&status) {
        tracing::warn!(
            "cover download provider={} game={:?} status={} content_type={}",
            candidate.provider,
            game.name,
            status,
            content_type
        );
        return Err(http_error(status, &body_snippet(&bytes)));
    }
    if bytes.len() < 512 {
        return Err(ProviderError::InvalidResponse(format!(
            "image too small ({} bytes, content-type={content_type})",
            bytes.len()
        )));
    }
    let extension = sniff_image(&bytes).ok_or_else(|| {
        ProviderError::InvalidResponse(format!(
            "response is not an image (content-type={content_type}, {} bytes)",
            bytes.len()
        ))
    })?;
    let path = covers::save_cover(
        &dirs.covers_dir(),
        &game.id,
        candidate.kind,
        &candidate.url,
        &format!("image/{extension}"),
        &bytes,
    )
    .map_err(|error| ProviderError::Save(error.to_string()))?;
    Ok((path, bytes.len(), content_type))
}

/// Downloads a candidate to the local cover cache. Reuses `covers::save_cover`
/// so naming and atomic writes stay consistent with the rest of the app.
/// Transient network failures get one retry; large animated grids are common.
pub fn download_candidate(
    candidate: &CoverCandidate,
    game: &Game,
    dirs: &crate::paths::AppDirs,
) -> Result<std::path::PathBuf, ProviderError> {
    if !candidate.url.starts_with("https://") && !candidate.url.starts_with("http://") {
        return Err(ProviderError::ImageUrl(candidate.url.clone()));
    }
    let started = Instant::now();
    let mut attempt = 0usize;
    loop {
        match download_candidate_once(candidate, game, dirs) {
            Ok((path, bytes, content_type)) => {
                tracing::info!(
                    "cover downloaded provider={} game={:?} title={:?} resource={} bytes={} content_type={} path={} elapsed_ms={}",
                    candidate.provider,
                    game.name,
                    candidate.title,
                    candidate.resource_id,
                    bytes,
                    content_type,
                    path.display(),
                    started.elapsed().as_millis()
                );
                return Ok(path);
            }
            Err(error) if attempt == 0 && transient_download_error(&error) => {
                tracing::warn!(
                    "cover download retry game={:?} provider={} reason={}",
                    game.name,
                    candidate.provider,
                    error
                );
                attempt += 1;
                std::thread::sleep(Duration::from_millis(750));
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Source;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    static SGDB_API_LOCK: Mutex<()> = Mutex::new(());

    struct EnvVarRestore {
        key: &'static str,
        previous: Option<std::ffi::OsString>,
    }

    impl EnvVarRestore {
        fn set(key: &'static str, value: &str) -> Self {
            let previous = std::env::var_os(key);
            // SAFETY: tests touching ROGUE_LAUNCHER_SGDB_API hold SGDB_API_LOCK and
            // restore the previous value on drop.
            unsafe { std::env::set_var(key, value) };
            Self { key, previous }
        }
    }

    impl Drop for EnvVarRestore {
        fn drop(&mut self) {
            // SAFETY: see EnvVarRestore::set.
            unsafe {
                match self.previous.take() {
                    Some(value) => std::env::set_var(self.key, value),
                    None => std::env::remove_var(self.key),
                }
            }
        }
    }

    struct MockSgdb {
        base: String,
        requests: Arc<Mutex<Vec<String>>>,
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl MockSgdb {
        fn start(respond: impl Fn(&str) -> String + Send + 'static) -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let address = listener.local_addr().unwrap();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let log = requests.clone();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_thread = stop.clone();
            let thread = std::thread::spawn(move || {
                use std::io::{Read, Write};
                while !stop_thread.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let mut buffer = [0u8; 4096];
                            let read = stream.read(&mut buffer).unwrap_or(0);
                            let request = String::from_utf8_lossy(&buffer[..read]);
                            let path = request
                                .lines()
                                .next()
                                .and_then(|line| line.split_whitespace().nth(1))
                                .unwrap_or("")
                                .to_string();
                            log.lock()
                                .unwrap_or_else(|poison| poison.into_inner())
                                .push(path.clone());
                            let body = respond(&path);
                            let response = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = stream.write_all(response.as_bytes());
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                base: format!("http://{address}"),
                requests,
                stop,
                thread: Some(thread),
            }
        }

        fn requests(&self) -> Vec<String> {
            self.requests
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .clone()
        }
    }

    impl Drop for MockSgdb {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn sgdb_test_config() -> ProviderConfig {
        let mut cfg = ProviderConfig::new(ProviderKind::SteamGridDb);
        cfg.api_key = "test-key".into();
        cfg
    }

    fn steam_test_game() -> Game {
        let mut game = Game::new(
            "steam:570",
            "Dota 2",
            Source::Steam,
            crate::model::LaunchMode::Steam,
        );
        game.app_id = Some("570".into());
        game
    }

    #[test]
    fn animated_requests_fall_back_to_static_only_when_empty() {
        assert_eq!(
            resolved_grid_kind(GridType::Animated, false),
            GridType::Animated
        );
        assert_eq!(
            resolved_grid_kind(GridType::Animated, true),
            GridType::Static
        );
        assert_eq!(resolved_grid_kind(GridType::Static, true), GridType::Static);
    }

    #[test]
    fn exact_animated_lookup_never_falls_back_to_static() {
        let _lock = SGDB_API_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let server = MockSgdb::start(|path| {
            if path.contains("types=animated") || path.contains("/search/") {
                r#"{"success":true,"data":[]}"#.to_string()
            } else {
                r#"{"success":true,"data":[{"id":2,"url":"https://cdn.example/static.png","width":600,"height":900}]}"#.to_string()
            }
        });
        let _env = EnvVarRestore::set("ROGUE_LAUNCHER_SGDB_API", &server.base);
        let game = steam_test_game();
        let cfg = sgdb_test_config();

        let exact =
            fetch_exact_for_grid(ProviderKind::SteamGridDb, &game, &cfg, GridType::Animated);
        assert!(matches!(
            exact,
            Err(ProviderError::NotFound | ProviderError::NoCover)
        ));
        let exact_requests = server.requests();
        assert!(
            exact_requests
                .iter()
                .any(|path| path.contains("types=animated"))
        );
        assert!(
            exact_requests
                .iter()
                .all(|path| !path.contains("types=static"))
        );

        let fallback =
            fetch_for_grid(ProviderKind::SteamGridDb, &game, &cfg, GridType::Animated).unwrap();
        assert_eq!(fallback.kind, GridType::Static);
        assert_eq!(fallback.url, "https://cdn.example/static.png");
        let requests = server.requests();
        assert_eq!(
            requests
                .iter()
                .filter(|path| path.contains("types=static"))
                .count(),
            1
        );
    }

    #[test]
    fn exact_animated_lookup_returns_animated_candidate() {
        let _lock = SGDB_API_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let server = MockSgdb::start(|path| {
            assert!(
                path.contains("types=animated"),
                "unexpected SGDB request: {path}"
            );
            r#"{"success":true,"data":[{"id":1,"url":"https://cdn.example/animated.webp","width":600,"height":900}]}"#.to_string()
        });
        let _env = EnvVarRestore::set("ROGUE_LAUNCHER_SGDB_API", &server.base);
        let game = steam_test_game();
        let cfg = sgdb_test_config();

        let candidate =
            fetch_exact_for_grid(ProviderKind::SteamGridDb, &game, &cfg, GridType::Animated)
                .unwrap();
        assert_eq!(candidate.kind, GridType::Animated);
        assert_eq!(candidate.url, "https://cdn.example/animated.webp");
        assert_eq!(
            server.requests(),
            vec!["/api/v2/grids/steam/570?types=animated".to_string()]
        );
    }

    #[test]
    fn non_sgdb_candidates_are_always_static() {
        let cfg = ProviderConfig::new(ProviderKind::Igdb);
        assert!(!cfg.has_credentials());
        let game = Game::new(
            "probe",
            "probe",
            Source::Local,
            crate::model::LaunchMode::Umu,
        );
        let error =
            fetch_for_grid(ProviderKind::Igdb, &game, &cfg, GridType::Animated).unwrap_err();
        assert!(matches!(error, ProviderError::NotConfigured(_)));
    }

    #[test]
    fn default_order_ends_with_keyless_steam() {
        let configs = default_configs();
        assert_eq!(configs.len(), 2);
        assert_eq!(configs[0].kind, ProviderKind::SteamGridDb);
        assert_eq!(configs[1].kind, ProviderKind::Steam);
        assert!(configs.iter().all(|config| config.enabled));
        // Steam must work for a user who configured nothing.
        assert!(configs[1].has_credentials());
        assert!(!ProviderKind::Steam.needs_key());
        assert!(ProviderKind::SteamGridDb.needs_key());
    }

    #[test]
    fn steam_urls_and_app_ids() {
        assert_eq!(
            steam_cover_urls("570"),
            [
                "https://cdn.cloudflare.steamstatic.com/steam/apps/570/library_600x900.jpg"
                    .to_string(),
                "https://cdn.cloudflare.steamstatic.com/steam/apps/570/library_600x900_2x.jpg"
                    .to_string(),
            ]
        );

        let mut game = Game::new(
            "steam:570",
            "Dota 2",
            crate::model::Source::Steam,
            crate::model::LaunchMode::Steam,
        );
        game.app_id = Some("570".into());
        assert_eq!(steam_known_app_id(&game).as_deref(), Some("570"));

        // A local game has no app id: it must be searched by title.
        let local = Game::new(
            "local:1",
            "Dota 2",
            crate::model::Source::Local,
            crate::model::LaunchMode::Native,
        );
        assert_eq!(steam_known_app_id(&local), None);

        // Local online-fix games store the real app id; Epic online-fix games
        // keep it in metadata while `app_id` is the Epic app name.
        let mut fixed = local.clone();
        fixed.app_id = Some("730".into());
        assert_eq!(steam_known_app_id(&fixed).as_deref(), Some("730"));
        let mut epic = Game::new(
            "epic:1",
            "Dota 2",
            crate::model::Source::Epic,
            crate::model::LaunchMode::Umu,
        );
        epic.app_id = Some("dota2".into());
        epic.meta
            .insert("onlinefix_app_id".into(), serde_json::json!("570"));
        assert_eq!(steam_known_app_id(&epic).as_deref(), Some("570"));

        // Non-numeric ids from a broken manifest are ignored.
        let mut broken = game.clone();
        broken.app_id = Some("dota".into());
        assert_eq!(steam_known_app_id(&broken), None);
    }

    #[test]
    fn parses_steam_store_assets() {
        let item = serde_json::json!({
            "name": "Hades",
            "assets": {
                "asset_url_format": "steam/apps/1145360/${FILENAME}?t=1",
                "library_capsule": "library_600x900.jpg",
                "library_hero": "library_hero.jpg",
                "community_icon": "8a3fca36a00883e8066263ad35dd15d77a1f9abc"
            }
        });
        let assets = parse_steam_assets("1145360", &item);
        assert_eq!(assets.name, "Hades");
        assert_eq!(
            assets.cover.as_deref(),
            Some(
                "https://shared.steamstatic.com/store_item_assets/steam/apps/1145360/library_600x900.jpg?t=1"
            )
        );
        assert_eq!(
            assets.hero.as_deref(),
            Some(
                "https://shared.steamstatic.com/store_item_assets/steam/apps/1145360/library_hero.jpg?t=1"
            )
        );
        assert_eq!(
            assets.icon.as_deref(),
            Some(
                "https://shared.steamstatic.com/community_assets/images/apps/1145360/8a3fca36a00883e8066263ad35dd15d77a1f9abc.jpg"
            )
        );
        // The logo is not part of the asset map, so the client CDN is used.
        assert_eq!(
            assets.logo.as_deref(),
            Some("https://cdn.cloudflare.steamstatic.com/steam/apps/1145360/logo.png")
        );
    }

    #[test]
    fn steam_search_prefers_the_exact_title() {
        let data = serde_json::json!({
            "items": [
                {"type": "app", "name": "Balatro Soundtrack", "id": 2834460u64},
                {"type": "app", "name": "Balatro", "id": 2379780u64}
            ]
        });
        assert_eq!(
            steam_matches("Balatro", &data).first().cloned(),
            Some(("2379780".to_string(), "Balatro".to_string()))
        );
        // A completely different title is not accepted by mistake.
        assert!(steam_matches("Doom Eternal", &data).is_empty());
    }

    #[test]
    fn cover_search_uses_independent_title() {
        let mut game = Game::new(
            "local:1",
            "Display Name",
            crate::model::Source::Local,
            crate::model::LaunchMode::Native,
        );
        assert_eq!(cover_search_game(&game).name, "Display Name");
        game.meta.insert(
            crate::model::meta::SEARCH_TITLE.into(),
            serde_json::Value::String("Alternate Search".into()),
        );
        assert_eq!(cover_search_game(&game).name, "Alternate Search");
        assert_eq!(game.name, "Display Name");
    }

    #[test]
    fn reordering_never_duplicates_providers() {
        let mut configs = default_configs();
        assert!(reorder_provider(
            &mut configs,
            ProviderKind::Steam,
            ProviderKind::SteamGridDb
        ));
        assert_eq!(configs.len(), 2);
        assert_eq!(configs[0].kind, ProviderKind::Steam);
        assert_eq!(configs[1].kind, ProviderKind::SteamGridDb);

        assert!(reorder_provider(
            &mut configs,
            ProviderKind::Steam,
            ProviderKind::SteamGridDb
        ));
        assert_eq!(configs.len(), 2);
        assert_eq!(configs.first().unwrap().kind, ProviderKind::SteamGridDb);

        for _ in 0..10 {
            assert!(reorder_provider(
                &mut configs,
                ProviderKind::Steam,
                ProviderKind::SteamGridDb
            ));
            assert!(reorder_provider(
                &mut configs,
                ProviderKind::SteamGridDb,
                ProviderKind::Steam
            ));
        }
        let mut kinds: Vec<_> = configs.iter().map(|config| config.kind).collect();
        kinds.sort_by_key(|kind| format!("{kind:?}"));
        kinds.dedup();
        assert_eq!(kinds.len(), 2);
        assert_eq!(configs.len(), 2);
    }

    #[test]
    fn igdb_prefers_original_over_remaster_with_alt_name() {
        let results = serde_json::json!([
            {
                "name": "Assassin's Creed Black Flag Resynced",
                "alternative_names": [{"name": "Assassin's Creed Black Flag"}],
                "cover": {"image_id": "new", "width": 600, "height": 800},
                "first_release_date": 1783555200_i64,
                "platforms": [{"name": "PC (Microsoft Windows)"}]
            },
            {
                "name": "Assassin's Creed IV Black Flag",
                "cover": {"image_id": "old", "width": 1320, "height": 1760},
                "first_release_date": 1383004800_i64,
                "platforms": [{"name": "PC (Microsoft Windows)"}]
            }
        ]);
        let results = results.as_array().unwrap();
        let found = igdb_best(results, "Assassin's Creed Black Flag").unwrap();
        assert_eq!(found.title, "Assassin's Creed IV Black Flag");
        assert_eq!(found.image_id, "old");
    }

    #[test]
    fn name_matching_avoids_wrong_games() {
        assert!(name_score("Rocket League", "Rocket League") > 0.9);
        assert!(name_score("Rocket League", "Rocket League 2") < 0.9);
        assert!(name_score("Assassin's Creed", "Assassin's Creed Odyssey") < 0.9);
    }

    #[test]
    fn parses_thegamesdb_image_object() {
        let images = serde_json::json!({
            "65101": [
                {"type": "screenshot", "side": null, "filename": "screenshot/65101-1.jpg"},
                {"type": "boxart", "side": "front", "filename": "boxart/front/65101-1.jpg"}
            ]
        });
        let flat = tgdb_images(&images);
        assert_eq!(flat.len(), 2);
        assert_eq!(flat[1]["filename"], "boxart/front/65101-1.jpg");
    }

    #[test]
    fn parses_launchbox_front_cover() {
        let detail = serde_json::json!({
            "gameImages": [
                {"imageTypeKey": 11, "imageTypeName": "Box - Front Thumb", "regionName": "North America", "imageFileName": "thumb.jpg", "fullGameImageFileName": "front.jpg", "fullGameImageWidth": 1000, "fullGameImageHeight": 1400},
                {"imageTypeKey": 14, "imageTypeName": "Fanart - Background Thumb", "regionName": null, "imageFileName": "fanart.jpg"}
            ]
        });
        assert_eq!(
            launchbox_front(&detail),
            Some(("front.jpg".into(), 1000, 1400))
        );
    }

    #[test]
    fn parses_mobygames_sample_cover() {
        let game = serde_json::json!({
            "title": "Elden Ring",
            "sample_cover": {"image": "http://cdn.example/cover.jpg", "width": 800, "height": 1000}
        });
        assert_eq!(
            moby_cover(&game),
            Some(("https://cdn.example/cover.jpg".into(), 800, 1000))
        );
    }

    #[test]
    fn parses_screenscraper_boxart() {
        let game = serde_json::json!({
            "medias": [
                {"type": "screenshot", "url": "https://example/shot.jpg"},
                {"type": "box-2D", "url": "https://example/box.jpg", "width": 500, "height": 700}
            ]
        });
        assert_eq!(
            screenscraper_cover(&game),
            Some(("https://example/box.jpg".into(), 500, 700))
        );
    }

    #[test]
    fn sniffs_common_image_signatures() {
        assert_eq!(sniff_image(&[0xFF, 0xD8, 0xFF, 0x00]), Some("jpg"));
        assert_eq!(sniff_image(b"\x89PNG\r\n\x1a\nxxxx"), Some("png"));
        assert_eq!(sniff_image(b"GIF89axxxx"), Some("gif"));
        let mut webp = b"RIFF".to_vec();
        webp.extend_from_slice(&[0, 0, 0, 0]);
        webp.extend_from_slice(b"WEBP");
        assert_eq!(sniff_image(&webp), Some("webp"));
        assert_eq!(sniff_image(b"<html>error</html>"), None);
    }
}
