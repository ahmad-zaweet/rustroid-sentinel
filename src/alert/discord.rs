//! # Discord Alert Integration
//!
//! A Discord webhook client. Approach alerts are Components V2 messages that
//! [`build_approach_message`] builds and this client posts with `reqwest`.
//! The weekly report is a Components V2 message too, built by
//! [`build_weekly_report_message`].
//!
//! ## Features
//!
//! - **Message id:** `send_alert` returns the id of the posted message, so a
//!   later run can edit it.
//! - **Skips quietly:** an empty webhook URL sends nothing and returns `Ok(None)`.
//! - **No secrets in errors:** errors never include the webhook URL, which
//!   contains the webhook token.
//!
//! ## Example
//!
//! ```rust,no_run
//! use rustroid_sentinel::alert::discord::{AlertOrbitDetails, AsteroidApproachAlert, DiscordClient};
//! use rustroid_sentinel::alert::error::AlertError;
//! use rustroid_sentinel::settings::DiscordConfig;
//!
//! # async fn example() -> Result<(), AlertError> {
//! let config = DiscordConfig {
//!     webhook_url: "https://discord.com/api/webhooks/...".to_string(),
//!     timeout_seconds: 30,
//!     max_retries: 3,
//!     sentinel_base_url: "https://rustroid-sentinel.onrender.com".to_string(),
//! };
//!
//! let client = DiscordClient::new(config);
//!
//! let message_id = client.send_alert(AsteroidApproachAlert {
//!     asteroid_name: "2024 AB12",
//!     neo_reference_id: "3542519",
//!     asteroid_url: "https://ssd.jpl.nasa.gov/tools/sbdb_lookup.html#/?sstr=2024%20AB12",
//!     hazard: "High",
//!     approach_epoch_ms: 1_798_641_991_000,
//!     miss_distance_km: 150_000.0,
//!     miss_distance_lunar: 0.39,
//!     velocity_km_h: 72_000.0,
//!     diameter_min_km: 0.5,
//!     diameter_max_km: 1.0,
//!     is_sentry_object: false,
//!     torino_scale: None,
//!     palermo_scale: None,
//!     impact_probability: None,
//!     sentry_checked_at: None,
//!     orbit: AlertOrbitDetails::default(),
//! }).await?;
//! # let _ = message_id;
//! # Ok(())
//! # }
//! ```

use crate::alert::approach_message::build_approach_message;
use crate::alert::components::is_usable_button_url;
use crate::alert::error::AlertError;
use crate::alert::storage_warning_message::build_storage_warning_message;
use crate::alert::weekly_report_message::build_weekly_report_message;
use crate::database::report::WeeklyReportSummary;
use crate::metrics::prometheus::storage_used_percent;
use crate::metrics::types::{DEFAULT_STORAGE_BUDGET_BYTES, STORAGE_WARNING_THRESHOLD_PERCENT};
use crate::settings::{DEFAULT_SENTINEL_BASE_URL, DiscordConfig};
use tracing::{error, info, warn};

/// Formats a number with thousands separators (e.g. `144832.0` -> `144,832`).
pub(crate) fn format_commas(num: f64) -> String {
    let rounded = num.round() as i64;
    let digits = rounded.abs().to_string();
    let mut grouped = String::new();
    for (i, c) in digits.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    let grouped: String = grouped.chars().rev().collect();
    if rounded < 0 {
        format!("-{grouped}")
    } else {
        grouped
    }
}

/// Client for interacting with Discord webhooks.
///
/// This client posts Components V2 messages to a configured Discord webhook URL.
#[derive(Clone)]
pub struct DiscordClient {
    /// Posts every message.
    http_client: reqwest::Client,
    config: DiscordConfig,
    /// The configured dashboard address without a trailing slash, or the
    /// production address when the configured value is not a usable URL.
    sentinel_base_url: String,
}

/// Removes trailing slashes, so builders can append `/dashboard/...`. A value
/// that is not a usable `http(s)` URL would make Discord reject every
/// message, so it is logged and replaced by the production address.
fn normalize_sentinel_base_url(configured_base_url: &str) -> String {
    let trimmed_base_url = configured_base_url.trim().trim_end_matches('/');
    if is_usable_button_url(trimmed_base_url) {
        return trimmed_base_url.to_string();
    }
    error!(
        sentinel_base_url = trimmed_base_url,
        "discord.sentinel_base_url is not a usable http(s) URL, using the default"
    );
    DEFAULT_SENTINEL_BASE_URL.to_string()
}

/// Orbital details shown in an alert.
///
/// Every field is optional: an asteroid can have no `asteroid_orbits` row yet,
/// and JPL does not list every value (spectral class and albedo are often
/// missing).
#[derive(Debug, Clone, Copy, Default)]
pub struct AlertOrbitDetails<'a> {
    /// JPL orbit class, e.g. "Aten" or "Apollo".
    pub orbit_class: Option<&'a str>,
    /// Spectral (taxonomic) class, e.g. "Sq".
    pub spectral_class: Option<&'a str>,
    /// Geometric albedo (0-1).
    pub albedo: Option<f64>,
    /// Orbital eccentricity.
    pub eccentricity: Option<f64>,
    /// Orbital inclination in degrees.
    pub inclination_deg: Option<f64>,
    /// Orbital period in days.
    pub orbital_period_days: Option<f64>,
}

/// Data describing a single asteroid close-approach alert.
pub struct AsteroidApproachAlert<'a> {
    /// The name of the asteroid.
    pub asteroid_name: &'a str,
    /// NASA's reference id for the asteroid, used to link to its dashboard page.
    pub neo_reference_id: &'a str,
    /// JPL page for the asteroid. The "View in JPL database" button is left
    /// out unless this is an `http(s)` URL of at most 512 characters.
    pub asteroid_url: &'a str,
    /// The hazard classification string. It picks the accent colour of the
    /// message and is not related to the Torino scale.
    pub hazard: &'a str,
    /// Time of closest approach, in milliseconds since the Unix epoch.
    pub approach_epoch_ms: i64,
    /// The miss distance in kilometers.
    pub miss_distance_km: f64,
    /// The miss distance in lunar distances (1 LD is the mean Earth-Moon distance).
    pub miss_distance_lunar: f64,
    /// The relative velocity in km/h.
    pub velocity_km_h: f64,
    /// Lower bound of the estimated diameter in kilometers.
    pub diameter_min_km: f64,
    /// Upper bound of the estimated diameter in kilometers.
    pub diameter_max_km: f64,
    /// Whether NeoWs lists this asteroid on the Sentry impact-risk list.
    pub is_sentry_object: bool,
    /// JPL Sentry Torino Scale (0-10), if this asteroid is a currently
    /// tracked virtual impactor.
    pub torino_scale: Option<i16>,
    /// JPL Sentry cumulative Palermo Scale, if this asteroid is a currently
    /// tracked virtual impactor.
    pub palermo_scale: Option<f64>,
    /// JPL Sentry cumulative impact probability over all future impacts
    /// Sentry has found, if this asteroid is a currently tracked virtual
    /// impactor.
    pub impact_probability: Option<f64>,
    /// When the Sentry data above was last fetched.
    pub sentry_checked_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Orbital elements and classification.
    pub orbit: AlertOrbitDetails<'a>,
}

/// Longest part of a Discord error body that is kept in an error message.
const ERROR_BODY_MAX_CHARACTERS: usize = 300;

/// Maps a non-success webhook response to an [`AlertError`].
async fn build_error_for_failed_response(
    status: reqwest::StatusCode,
    response: reqwest::Response,
) -> AlertError {
    let retry_after_header = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<f64>().ok());
    let body = response.text().await.unwrap_or_default();

    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        let retry_after_body = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|parsed| parsed["retry_after"].as_f64());
        let retry_after_seconds = retry_after_header.or(retry_after_body).unwrap_or(1.0);
        return AlertError::RateLimited {
            retry_after: std::time::Duration::from_secs_f64(retry_after_seconds.max(0.0)),
        };
    }
    if status.is_server_error() {
        return AlertError::ServiceUnavailable(format!("Discord returned HTTP {status}"));
    }
    AlertError::DiscordRejected {
        status: status.as_u16(),
        body: body.chars().take(ERROR_BODY_MAX_CHARACTERS).collect(),
    }
}

impl DiscordClient {
    /// Creates a new `DiscordClient` from the provided configuration.
    pub fn new(config: DiscordConfig) -> Self {
        let http_client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(
                config.timeout_seconds.into(),
            ))
            .build()
            .unwrap_or_default();
        let sentinel_base_url = normalize_sentinel_base_url(&config.sentinel_base_url);
        Self {
            http_client,
            config,
            sentinel_base_url,
        }
    }

    /// Sends one approach alert to the configured Discord webhook as a
    /// Components V2 message (see [`build_approach_message`]).
    ///
    /// Returns the id of the posted message, so a later run can edit it.
    /// Returns `Ok(None)` when the webhook URL is empty (nothing is sent), or
    /// when Discord accepted the message but did not report an id.
    ///
    /// # Errors
    ///
    /// - [`AlertError::RateLimited`] when Discord answers HTTP 429.
    /// - [`AlertError::ServiceUnavailable`] on a network failure or HTTP 5xx.
    /// - [`AlertError::DiscordRejected`] on any other non-success status.
    pub async fn send_alert(
        &self,
        alert: AsteroidApproachAlert<'_>,
    ) -> Result<Option<String>, AlertError> {
        if self.config.webhook_url.is_empty() {
            warn!("Discord webhook URL is empty, skipping alert.");
            return Ok(None);
        }

        let message = build_approach_message(&alert, &self.sentinel_base_url);
        let message_id = self.post_webhook_message(&message).await?;

        info!(
            asteroid = alert.asteroid_name,
            message_id = message_id.as_deref().unwrap_or("unknown"),
            "Sent Discord alert"
        );

        Ok(message_id)
    }

    /// Posts a Components V2 body and returns the new message id.
    ///
    /// Errors never include the webhook URL, because it contains the webhook
    /// token and would end up in the logs.
    async fn post_webhook_message(
        &self,
        message: &serde_json::Value,
    ) -> Result<Option<String>, AlertError> {
        let mut url = reqwest::Url::parse(&self.config.webhook_url).map_err(|_| {
            AlertError::ServiceUnavailable("the Discord webhook URL is not a valid URL".to_string())
        })?;
        url.query_pairs_mut()
            .append_pair("wait", "true")
            .append_pair("with_components", "true");

        let response = self
            .http_client
            .post(url)
            .json(message)
            .send()
            .await
            .map_err(|error| {
                AlertError::ServiceUnavailable(format!(
                    "request to Discord failed: {}",
                    error.without_url()
                ))
            })?;

        let status = response.status();
        if status.is_success() {
            let body: serde_json::Value = response.json().await.unwrap_or_default();
            return Ok(body["id"].as_str().map(str::to_string));
        }
        Err(build_error_for_failed_response(status, response).await)
    }

    /// Sends the weekly summary report to the configured Discord webhook as a
    /// Components V2 message (see [`build_weekly_report_message`]).
    ///
    /// Sends nothing when the webhook URL is empty.
    ///
    /// # Errors
    ///
    /// - [`AlertError::RateLimited`] when Discord answers HTTP 429.
    /// - [`AlertError::ServiceUnavailable`] on a network failure or HTTP 5xx.
    /// - [`AlertError::DiscordRejected`] on any other non-success status.
    pub async fn send_weekly_report(
        &self,
        summary: &WeeklyReportSummary,
    ) -> Result<(), AlertError> {
        if self.config.webhook_url.is_empty() {
            warn!("Discord webhook URL is empty, skipping weekly report.");
            return Ok(());
        }

        let message = build_weekly_report_message(summary, &self.sentinel_base_url);
        self.post_webhook_message(&message).await?;

        info!(
            total = summary.total_approaches,
            "Sent weekly Discord report"
        );

        Ok(())
    }

    /// Sends a storage warning when the database has reached
    /// [`STORAGE_WARNING_THRESHOLD_PERCENT`] of its budget.
    ///
    /// Sends nothing below that, or when the webhook URL is empty.
    ///
    /// # Errors
    ///
    /// - [`AlertError::RateLimited`] when Discord answers HTTP 429.
    /// - [`AlertError::ServiceUnavailable`] on a network failure or HTTP 5xx.
    /// - [`AlertError::DiscordRejected`] on any other non-success status.
    pub async fn send_storage_warning_when_nearly_full(
        &self,
        database_size_bytes: i64,
    ) -> Result<(), AlertError> {
        let used_percent = storage_used_percent(database_size_bytes, DEFAULT_STORAGE_BUDGET_BYTES);
        if used_percent < STORAGE_WARNING_THRESHOLD_PERCENT || self.config.webhook_url.is_empty() {
            return Ok(());
        }

        let message = build_storage_warning_message(database_size_bytes, &self.sentinel_base_url);
        self.post_webhook_message(&message).await?;
        warn!(used_percent, "Sent Discord storage warning");

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_test_alert() -> AsteroidApproachAlert<'static> {
        AsteroidApproachAlert {
            asteroid_name: "2024 AB12",
            neo_reference_id: "3542519",
            asteroid_url: "https://ssd.jpl.nasa.gov/tools/sbdb_lookup.html#/?sstr=2024AB12",
            hazard: "High",
            approach_epoch_ms: 1_798_641_991_000,
            miss_distance_km: 3_770_000.0,
            miss_distance_lunar: 9.8,
            velocity_km_h: 28_400.0,
            diameter_min_km: 0.147,
            diameter_max_km: 0.337,
            is_sentry_object: false,
            torino_scale: None,
            palermo_scale: None,
            impact_probability: None,
            sentry_checked_at: None,
            orbit: AlertOrbitDetails::default(),
        }
    }

    #[test]
    fn test_normalize_sentinel_base_url_trims_trailing_slashes() {
        assert_eq!(
            normalize_sentinel_base_url(" http://localhost:8000// "),
            "http://localhost:8000"
        );
    }

    #[test]
    fn test_normalize_sentinel_base_url_falls_back_when_unusable() {
        for unusable_base_url in ["", "not a url", "javascript:alert(1)"] {
            assert_eq!(
                normalize_sentinel_base_url(unusable_base_url),
                DEFAULT_SENTINEL_BASE_URL
            );
        }
    }

    #[tokio::test]
    async fn test_storage_warning_is_sent_only_from_the_threshold() {
        let webhook_server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(wiremock::ResponseTemplate::new(204))
            .mount(&webhook_server)
            .await;
        let client = DiscordClient::new(DiscordConfig {
            webhook_url: webhook_server.uri(),
            timeout_seconds: 30,
            max_retries: 3,
            sentinel_base_url: DEFAULT_SENTINEL_BASE_URL.to_string(),
        });

        for used_percent in [79, 81] {
            client
                .send_storage_warning_when_nearly_full(
                    DEFAULT_STORAGE_BUDGET_BYTES / 100 * used_percent,
                )
                .await
                .unwrap();
        }

        let requests = webhook_server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        assert!(String::from_utf8_lossy(&requests[0].body).contains("81% full"));
    }

    #[tokio::test]
    async fn test_discord_client_skip_empty_webhook() {
        let config = DiscordConfig {
            webhook_url: "".to_string(),
            timeout_seconds: 30,
            max_retries: 3,
            sentinel_base_url: DEFAULT_SENTINEL_BASE_URL.to_string(),
        };

        let client = DiscordClient::new(config);

        let result = client.send_alert(build_test_alert()).await;

        assert!(
            matches!(result, Ok(None)),
            "Should return Ok(None) without sending if webhook is empty"
        );
    }

    #[tokio::test]
    async fn test_invalid_webhook_url_error_does_not_echo_the_url() {
        let config = DiscordConfig {
            webhook_url: "not-a-url-with-secret-token".to_string(),
            timeout_seconds: 30,
            max_retries: 3,
            sentinel_base_url: DEFAULT_SENTINEL_BASE_URL.to_string(),
        };

        let client = DiscordClient::new(config);

        let error = client
            .send_alert(build_test_alert())
            .await
            .expect_err("an invalid URL must fail");

        assert!(!error.to_string().contains("secret-token"));
    }
}
