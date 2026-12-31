//! # Server Router Configuration
//!
//! This module handles router setup and configuration.

use axum::{
    Router,
    extract::State,
    http::{HeaderName, StatusCode, request::Parts},
    middleware,
    routing::{get, post},
};
use axum_governor::{
    ExtractionError, GovernorConfigBuilder, GovernorLayer, KeyExtractor, KeyOutcome, Quota,
    extractor::PeerIp,
};
use axum_helmet::Helmet;
use std::net::{IpAddr, Ipv6Addr};
use std::num::NonZeroU32;
use std::time::Duration;
use tower_http::{
    compression::{
        CompressionLayer,
        predicate::{DefaultPredicate, NotForContentType, Predicate},
    },
    limit::RequestBodyLimitLayer,
    services::ServeDir,
    timeout::TimeoutLayer,
    trace::TraceLayer,
};

use crate::api::handlers::internal_events::MAX_BODY_BYTES as INTERNAL_EVENTS_MAX_BODY_BYTES;

use crate::api;
use crate::settings::ServerConfig;

use super::middleware::{
    add_default_cache_control, cors_middleware, health_check_handler, metrics_middleware_wrapper,
    static_cache_control,
};
use super::state::AppState;

/// Keeps the /56 network of an IPv6 address, as `PeerIp` does, so that one
/// client cannot get a new quota by changing its host bits.
const CLIENT_IPV6_NETWORK_MASK: u128 = u128::MAX << (128 - 56);

/// Keys the rate limiter on the address in the trusted proxy header. Uses the
/// peer address when no header is configured or the request has no valid one.
#[derive(Clone)]
struct TrustedHeaderOrPeerIp {
    client_ip_header_name: Option<HeaderName>,
}

impl KeyExtractor for TrustedHeaderOrPeerIp {
    type Key = IpAddr;

    fn requires_connect_info(&self) -> bool {
        true
    }

    fn extract(&self, parts: &Parts) -> Result<KeyOutcome<Self::Key>, ExtractionError> {
        let header_address = self
            .client_ip_header_name
            .as_ref()
            .and_then(|header_name| parts.headers.get(header_name))
            .and_then(|header_value| header_value.to_str().ok())
            .and_then(|header_text| header_text.parse::<IpAddr>().ok());
        match header_address {
            Some(IpAddr::V6(address)) => Ok(KeyOutcome::new(IpAddr::V6(Ipv6Addr::from(
                u128::from(address) & CLIENT_IPV6_NETWORK_MASK,
            )))),
            Some(address) => Ok(KeyOutcome::new(address)),
            None => PeerIp::default().extract(parts),
        }
    }
}

/// Builds the main application router with all middleware and routes.
#[allow(clippy::too_many_lines)]
pub fn build_router(state: AppState, timeout: Duration, server_config: ServerConfig) -> Router {
    let api_router = api::routes::api_router().with_state(state.clone());

    // Static file service
    let static_service = tower::ServiceBuilder::new()
        .layer(middleware::from_fn(static_cache_control))
        .service(
            ServeDir::new("static")
                .append_index_html_on_directories(true)
                .precompressed_gzip(),
        );

    // Build CSP policy
    let csp = helmet_core::ContentSecurityPolicy::new()
        .default_src(vec!["'self'"])
        .object_src(vec!["'none'"])
        .base_uri(vec!["'self'"])
        .frame_ancestors(vec!["'none'"])
        .script_src(vec![
            "'self'",
            "'unsafe-inline'",
            "https://cdn.jsdelivr.net",
            "https://unpkg.com/htmx.org@2.0.10/dist/htmx.min.js",
            "https://unpkg.com/htmx-ext-sse@2.2.2/sse.js",
        ])
        .style_src(vec![
            "'self'",
            "'unsafe-inline'",
            "https://fonts.googleapis.com",
            "https://cdn.jsdelivr.net/npm/flatpickr@4.6.13/dist/flatpickr.min.css",
        ])
        .font_src(vec![
            "'self'",
            "https://fonts.googleapis.com",
            "https://fonts.gstatic.com",
        ])
        .img_src(vec!["'self'", "data:", "https:"])
        .connect_src(vec!["'self'", "ws:", "wss:"]);

    let helmet = Helmet::new()
        .add(csp)
        .add(helmet_core::StrictTransportSecurity::new())
        .add(helmet_core::XContentTypeOptions::nosniff())
        .add(helmet_core::XFrameOptions::deny())
        .add(helmet_core::ReferrerPolicy::strict_origin_when_cross_origin());

    let client_key_extractor = TrustedHeaderOrPeerIp {
        client_ip_header_name: server_config.client_ip_header_name.as_deref().map(|name| {
            name.parse()
                .expect("client_ip_header_name must be a valid header name")
        }),
    };

    let cfg = GovernorConfigBuilder::default()
        .with_extractor(client_key_extractor.clone())
        .expect_connect_info()
        // The Docker health check must not be refused.
        .whitelist_paths(["/api/health"])
        .quota_default(Quota::requests_per_minute(
            NonZeroU32::new(server_config.rate_limit_requests)
                .expect("rate_limit_requests must be non-zero"),
        ))
        .finish()
        .unwrap();

    // Tighter quota for the internal ingest webhook: it has a single trusted
    // caller (the ETL job), not public traffic.
    let internal_events_cfg = GovernorConfigBuilder::default()
        .with_extractor(client_key_extractor)
        .expect_connect_info()
        .quota_default(Quota::requests_per_minute(
            NonZeroU32::new(server_config.internal_event_rate_limit_requests)
                .expect("internal_event_rate_limit_requests must be non-zero"),
        ))
        .finish()
        .unwrap();

    // Registered outside the `/api` cache-control layer and not linked from
    // the dashboard: this is a webhook, not a public endpoint.
    let internal_events_router = Router::new()
        .route(
            "/internal/events",
            post(crate::api::handlers::ingest_events),
        )
        .route_layer(RequestBodyLimitLayer::new(INTERNAL_EVENTS_MAX_BODY_BYTES))
        .route_layer(GovernorLayer::new(internal_events_cfg))
        .with_state(state.clone());

    Router::new()
        .route("/", get(crate::api::handlers::render_dashboard))
        .nest("/api", api_router)
        .nest("/dashboard", crate::api::routes::dashboard_router())
        .route("/metrics", get(crate::metrics::get_metrics))
        .route(
            "/api/metrics/summary",
            get(move |state: State<AppState>| async move {
                crate::metrics::get_metrics_summary(
                    &state.prometheus_config,
                    &state.grafana_cloud_prometheus_config,
                    &state.db_pool,
                )
                .await
            }),
        )
        // `route_layer` covers only the routes above it. What follows is not
        // counted: the health check, the webhook with its own quota and the
        // static files.
        .route_layer(GovernorLayer::new(cfg))
        .route("/health", get(health_check_handler))
        .merge(internal_events_router)
        .fallback_service(static_service)
        // Security: Limit request body size to 1MB to prevent DoS
        .layer(RequestBodyLimitLayer::new(1024 * 1024))
        .layer(TraceLayer::new_for_http())
        // `text/event-stream` is excluded: gzip buffers output until a block
        // is full, which stalls the hazard SSE stream instead of flushing
        // events as they're published (breaks badly behind Render's proxy).
        .layer(CompressionLayer::new().gzip(true).compress_when(
            DefaultPredicate::new().and(NotForContentType::new("text/event-stream")),
        ))
        .layer(middleware::from_fn(metrics_middleware_wrapper))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            cors_middleware,
        ))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::GATEWAY_TIMEOUT,
            timeout,
        ))
        .layer(
            helmet
                .into_layer()
                .map_err(|e| {
                    std::io::Error::other(format!("Failed to initialize Axum-Helmet layer: {}", e))
                })
                .expect("Failed to initialize Helmet layer"),
        )
        .layer(middleware::from_fn(add_default_cache_control))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::ConnectInfo;
    use axum::http::Request;
    use std::net::SocketAddr;

    #[test]
    fn keys_on_the_header_only_when_one_is_configured() {
        let peer_address = SocketAddr::from(([10, 0, 0, 1], 0));
        let (mut parts, ()) = Request::builder()
            .header("cf-connecting-ip", "2001:db8:1234:5678::1")
            .body(())
            .unwrap()
            .into_parts();
        parts.extensions.insert(ConnectInfo(peer_address));

        let expected_address_by_header_name = [
            (Some("cf-connecting-ip"), "2001:db8:1234:5600::"),
            (None, "10.0.0.1"),
        ];
        for (header_name, expected_address) in expected_address_by_header_name {
            let extractor = TrustedHeaderOrPeerIp {
                client_ip_header_name: header_name.map(HeaderName::from_static),
            };
            let key = extractor.extract(&parts).unwrap().key;
            assert_eq!(key, expected_address.parse::<IpAddr>().unwrap());
        }
    }
}
