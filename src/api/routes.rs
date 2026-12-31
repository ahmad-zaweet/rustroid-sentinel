//! # API Routes
//!
//! This module defines the router configuration for the REST API endpoints.
//! It uses [`axum`]'s router composition to organize endpoints by resource.

use super::handlers;
use crate::server::{AppState, middleware::add_data_cache_control};
use axum::{Router, middleware, routing::get};

/// Creates the API router with all REST endpoints.
///
/// This router includes health checks, statistics, velocity time-series,
/// paginated approaches, and ETL run history. All routes are relative to
/// the `/api` prefix when mounted in the main application.
///
/// # Routes
///
/// | Method | Endpoint        | Handler      | Description                        |
/// |--------|-----------------|--------------|------------------------------------|
/// | GET    | `/health`       | [`handlers::health`](fn@handlers::health)     | Service health check with DB status  |
/// | GET    | `/stats`        | [`handlers::stats`](fn@handlers::stats)      | Dashboard statistics summary         |
/// | GET    | `/velocity`     | [`handlers::velocity`](fn@handlers::velocity)   | Velocity time-series with filtering  |
/// | GET    | `/approaches`   | [`handlers::approaches`](fn@handlers::approaches) | Paginated approach records           |
/// | GET    | `/etl-runs`     | [`handlers::etl_runs`](fn@handlers::etl_runs)   | Recent ETL job history               |
/// | GET    | `/events/hazards` | [`handlers::hazard_events_stream`] | SSE stream of new hazardous approaches |
///
/// # Type Parameters
///
/// * `AppState` - The shared application state containing database pool, config, etc.
///
/// # Examples
///
/// ```rust,no_run
/// use rustroid_sentinel::api::routes::api_router;
/// use rustroid_sentinel::server::AppState;
/// use axum::Router;
///
/// # async fn example(state: AppState) {
/// let api = api_router();
/// let app: Router<AppState> = Router::new()
///     .nest("/api", api)
///     .with_state(state);
/// # }
/// ```
pub fn api_router() -> Router<AppState> {
    let data_routes = Router::new()
        .route("/stats", get(handlers::stats))
        .route("/velocity", get(handlers::velocity))
        .route("/approaches", get(handlers::approaches))
        .route("/asteroids", get(handlers::catalog_list))
        .route(
            "/asteroids/{neo_reference_id}",
            get(handlers::catalog_detail),
        )
        .route(
            "/asteroids/{neo_reference_id}/similar",
            get(handlers::catalog_similar),
        )
        .route_layer(middleware::from_fn(add_data_cache_control));

    Router::new()
        .route("/health", get(handlers::health))
        .route("/etl-runs", get(handlers::etl_runs))
        .route("/events/hazards", get(handlers::hazard_events_stream))
        .merge(data_routes)
}

/// Creates the dashboard router with HTMX partial endpoints.
///
/// This router includes SSR endpoints for htmx-powered partial page updates.
/// Routes are relative to the `/dashboard` prefix.
///
/// # Routes
///
/// | Method | Endpoint       | Handler              | Description                        |
/// |--------|----------------|----------------------|------------------------------------|
/// | GET    | `/table`       | [`handlers::dashboard_table`] | HTMX partial for approaches table |
/// | GET    | `/etl-runs`    | [`handlers::dashboard_etl_runs`] | HTMX partial for ETL runs with pagination |
/// | GET    | `/velocity`    | [`handlers::refresh_velocity_chart`] | HTMX partial for velocity chart refresh |
/// | GET    | `/metrics`     | [`handlers::refresh_metrics`] | HTMX partial for system metrics refresh |
/// | GET    | `/report`      | [`handlers::refresh_weekly_report`] | HTMX partial for the trailing-7-day weekly report |
pub fn dashboard_router() -> Router<AppState> {
    Router::new()
        .route("/table", get(handlers::dashboard_table))
        .route("/etl-runs", get(handlers::dashboard_etl_runs))
        .route("/velocity", get(handlers::refresh_velocity_chart))
        .route("/metrics", get(handlers::refresh_metrics))
        .route("/report", get(handlers::refresh_weekly_report))
        .route("/catalog", get(handlers::render_catalog_page))
        .route("/catalog/rows", get(handlers::catalog_rows))
        .route(
            "/catalog/{neo_reference_id}",
            get(handlers::render_catalog_detail_page),
        )
}
