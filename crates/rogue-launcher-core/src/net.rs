// SPDX-License-Identifier: GPL-3.0-or-later

//! Process-wide HTTP agents.
//!
//! Building a new `ureq::Agent` for every request opens a fresh connection
//! (and a fresh TLS handshake) each time. A cover update performs several
//! requests per game, so the agents are created once and reused, which keeps
//! keep-alive connections and cuts the latency of provider queries.

use std::sync::OnceLock;
use std::time::Duration;

/// Agent for JSON API calls and cover downloads. Timeout is per request so a
/// slow provider cannot block the next one.
pub fn api_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .user_agent(format!("RogueLauncher/{}", crate::VERSION))
            .timeout_per_call(Some(Duration::from_secs(20)))
            // Status codes are handled explicitly so their error bodies can be
            // logged and classified (401, 429, 5xx, ...).
            .http_status_as_error(false)
            .build()
            .new_agent()
    })
}

/// Agent for cover and artwork downloads. Large animated grids can take over a
/// minute on slow CDNs, especially while several covers download at once, so
/// the whole request gets a generous but finite deadline.
pub fn download_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .user_agent(format!("RogueLauncher/{}", crate::VERSION))
            .timeout_global(Some(Duration::from_secs(300)))
            .http_status_as_error(false)
            .build()
            .new_agent()
    })
}
