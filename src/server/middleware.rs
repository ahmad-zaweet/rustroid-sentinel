//! # Server Middleware
//!
//! This module provides HTTP middleware components for the server.

use axum::{
    extract::{Request, State},
    http::{
        StatusCode,
        header::{CACHE_CONTROL, CONTENT_TYPE, HeaderValue},
    },
    middleware::Next,
    response::{IntoResponse, Response},
};

use super::state::AppState;
use crate::api::templates::is_current_asset_url;

/// For responses that a browser must never keep.
pub(crate) const NO_STORE_CACHE_CONTROL: &str = "no-store";
/// For API data that the pipeline replaces once a day. The short age limit
/// makes a manual rerun visible within minutes.
const API_DATA_CACHE_CONTROL: &str = "public, max-age=300";
/// For pages, which a browser may keep but must check before each use.
const REVALIDATE_CACHE_CONTROL: &str = "no-cache";
/// For a static file requested by a URL that does not name its content.
const UNVERSIONED_ASSET_CACHE_CONTROL: &str = "public, max-age=3600";
/// For a static file requested by its content hash: the URL changes with the file.
const VERSIONED_ASSET_CACHE_CONTROL: &str = "public, max-age=31536000, immutable";

/// Lets a client reuse a successful data response for a few minutes. A handler
/// that sets its own policy keeps it.
pub async fn add_data_cache_control(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    if response.status().is_success() {
        response
            .headers_mut()
            .entry(CACHE_CONTROL)
            .or_insert(HeaderValue::from_static(API_DATA_CACHE_CONTROL));
    }
    response
}

/// Middleware to add cache control headers for static assets.
///
/// Errors are never stored, so a file that a deploy adds is not hidden behind
/// an earlier 404.
pub async fn static_cache_control(request: Request, next: Next) -> Response {
    let is_versioned = is_current_asset_url(request.uri().path(), request.uri().query());
    let mut response = next.run(request).await;
    let status = response.status();
    let cache_control = if !status.is_success() && status != StatusCode::NOT_MODIFIED {
        NO_STORE_CACHE_CONTROL
    } else if is_versioned {
        VERSIONED_ASSET_CACHE_CONTROL
    } else {
        UNVERSIONED_ASSET_CACHE_CONTROL
    };
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static(cache_control));
    response
}

/// Gives a cache policy to every response that has none: HTML is checked
/// before reuse, and everything else is not stored.
pub async fn add_default_cache_control(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    if !response.headers().contains_key(CACHE_CONTROL) {
        let is_html = response
            .headers()
            .get(CONTENT_TYPE)
            .is_some_and(|value| value.as_bytes().starts_with(b"text/html"));
        let cache_control = if is_html {
            REVALIDATE_CACHE_CONTROL
        } else {
            NO_STORE_CACHE_CONTROL
        };
        response
            .headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static(cache_control));
    }
    response
}

/// CORS middleware for restricting cross-origin requests.
pub async fn cors_middleware(
    State(state): axum::extract::State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let origin = req.headers().get("origin").cloned();

    // Restrictive CORS check
    let is_allowed = match &origin {
        Some(val) => state
            .config
            .allowed_cors_origins
            .iter()
            .any(|allowed_origin| val.as_bytes() == allowed_origin.as_bytes()),
        None => true,
    };

    if !is_allowed {
        return (StatusCode::FORBIDDEN, "CORS origin not allowed").into_response();
    }

    let mut response = next.run(req).await;
    if let Some(origin_val) = origin {
        response
            .headers_mut()
            .insert("access-control-allow-origin", origin_val);
        response.headers_mut().insert(
            "access-control-allow-methods",
            HeaderValue::from_static("GET"),
        );
    }
    response
}

/// Wrapper for metrics middleware.
pub async fn metrics_middleware_wrapper(req: Request, next: Next) -> Response {
    crate::metrics::metrics_middleware(req, next).await
}

/// Health check handler.
pub async fn health_check_handler(
    State(state): axum::extract::State<AppState>,
) -> impl IntoResponse {
    let db_status = if sqlx::query("SELECT 1")
        .execute(&state.db_pool)
        .await
        .is_ok()
    {
        "up"
    } else {
        "down"
    };

    let status_code = if db_status == "up" {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };

    let body = serde_json::json!({
        "status": "ok",
        "version": state.version,
        "database": db_status
    });

    (status_code, axum::Json(body))
}
