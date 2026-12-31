//! Cache and security header integration tests.

use crate::common::database::TestDatabase;
use anyhow::Result;
use axum::{
    Extension, Router,
    body::Body,
    extract::ConnectInfo,
    http::{HeaderMap, Request, StatusCode, header},
};
use rustroid_sentinel::{
    api::templates::build_asset_url,
    server::{AppState, router::build_router},
    settings::ServerConfig,
};
use std::{net::SocketAddr, time::Duration};
use tower::ServiceExt;

const REQUEST_TIMEOUT_SECONDS: u32 = 30;
pub(super) const RATE_LIMIT_REQUESTS: u32 = 100;
const ALLOWED_ORIGIN: &str = "https://sentinel.example";

pub(super) fn build_test_app(database: &TestDatabase) -> Router {
    let server_config = ServerConfig {
        request_timeout_seconds: REQUEST_TIMEOUT_SECONDS,
        rate_limit_requests: RATE_LIMIT_REQUESTS,
        rate_limit_period_seconds: 60,
        max_hazard_subscribers: 100,
        internal_event_rate_limit_requests: 30,
        client_ip_header_name: None,
        allowed_cors_origins: vec![ALLOWED_ORIGIN.to_string()],
        cache: Default::default(),
    };
    let app_state = AppState::new(
        database.pool().clone(),
        server_config.clone(),
        env!("CARGO_PKG_VERSION").to_string(),
        None,
        None,
        rustroid_sentinel::events::channel(),
        "test-token".into(),
        tokio::sync::watch::channel(false).1,
    );
    build_router(
        app_state,
        Duration::from_secs(REQUEST_TIMEOUT_SECONDS.into()),
        server_config,
    )
    // The rate limiter keys on the peer address, which `oneshot` does not set.
    .layer(Extension(ConnectInfo(SocketAddr::from((
        [127, 0, 0, 1],
        0,
    )))))
}

pub(super) async fn fetch_response_head(
    app: &Router,
    uri: &str,
    origin: Option<&str>,
) -> Result<(StatusCode, HeaderMap)> {
    let mut request = Request::builder().uri(uri);
    if let Some(origin_value) = origin {
        request = request.header(header::ORIGIN, origin_value);
    }
    let response = app.clone().oneshot(request.body(Body::empty())?).await?;
    Ok((response.status(), response.headers().clone()))
}

#[tokio::test]
async fn responses_carry_the_cache_policy_for_their_kind() -> Result<()> {
    let database = TestDatabase::new().await?;
    database.run_migrations().await?;
    let app = build_test_app(&database);
    let versioned_script_url = build_asset_url("/js/dashboard.js");
    assert!(versioned_script_url.contains("?v="));

    let expected_policy_by_uri = [
        (
            versioned_script_url.as_str(),
            "public, max-age=31536000, immutable",
        ),
        ("/js/dashboard.js?v=stale", "public, max-age=3600"),
        ("/js/missing.js", "no-store"),
        ("/", "no-cache"),
        ("/health", "no-store"),
        ("/api/stats", "public, max-age=300"),
        ("/api/asteroids", "public, max-age=300"),
        ("/api/asteroids/unknown", "no-store"),
        ("/api/health", "no-store"),
        ("/api/etl-runs", "no-store"),
    ];
    for (uri, expected_policy) in expected_policy_by_uri {
        let (_, headers) = fetch_response_head(&app, uri, None).await?;
        assert_eq!(headers[header::CACHE_CONTROL], expected_policy, "{uri}");
    }

    Ok(())
}

#[tokio::test]
async fn cross_origin_requests_are_allowed_only_from_configured_origins() -> Result<()> {
    let database = TestDatabase::new().await?;
    let app = build_test_app(&database);

    let (status, headers) = fetch_response_head(&app, "/api/health", Some(ALLOWED_ORIGIN)).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], ALLOWED_ORIGIN);

    let (status, _) =
        fetch_response_head(&app, "/api/health", Some("https://other.example")).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);

    Ok(())
}

#[tokio::test]
async fn failed_queries_hide_the_cause_and_are_not_stored() -> Result<()> {
    let database = TestDatabase::new().await?;
    let app = build_test_app(&database);
    database.pool().close().await;

    for uri in ["/api/stats", "/api/etl-runs"] {
        let request = Request::builder().uri(uri).body(Body::empty())?;
        let response = app.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");

        let body_bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        let body: serde_json::Value = serde_json::from_slice(&body_bytes)?;
        assert_eq!(
            body,
            serde_json::json!({ "success": false, "error": "Database error" }),
            "{uri}"
        );
    }

    Ok(())
}

#[tokio::test]
async fn pages_and_rejections_carry_security_headers() -> Result<()> {
    let database = TestDatabase::new().await?;
    let app = build_test_app(&database);

    for (origin, expected_status) in [
        (None, StatusCode::OK),
        (Some("https://elsewhere.example"), StatusCode::FORBIDDEN),
    ] {
        let (status, headers) = fetch_response_head(&app, "/", origin).await?;

        assert_eq!(status, expected_status);
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(
            headers[header::REFERRER_POLICY],
            "strict-origin-when-cross-origin"
        );
        assert_eq!(
            headers[header::STRICT_TRANSPORT_SECURITY],
            "max-age=31536000"
        );
        let policy = headers[header::CONTENT_SECURITY_POLICY].to_str()?;
        assert!(policy.contains("default-src 'self'"), "{policy}");
        assert!(policy.contains("frame-ancestors 'none'"), "{policy}");
    }

    Ok(())
}
