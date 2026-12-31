//! Stats endpoint handler.

use axum::{Json, extract::State, response::Response};
use tracing::{error, info};

use super::build_uncacheable_database_error_response;
use crate::api::types::{ApiResponse, StatsResponse};
use crate::server::AppState;

/// GET /api/stats
///
/// Returns a high-level summary of asteroid statistics and recent approaches.
#[allow(clippy::cognitive_complexity)]
pub async fn stats(
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<StatsResponse>>, Response> {
    info!("Stats requested");
    let start = std::time::Instant::now();

    // Get dashboard statistics
    let stats = match state.dashboard_cache.get_stats(&state.db_pool).await {
        Ok(s) => s,
        Err(error) => {
            error!("Failed to fetch dashboard stats: {}", error);
            return Err(build_uncacheable_database_error_response());
        }
    };

    // Get recent approaches
    let recent_approaches = match state
        .dashboard_cache
        .get_recent_approaches(&state.db_pool)
        .await
    {
        Ok(a) => a,
        Err(error) => {
            error!("Failed to fetch recent approaches: {}", error);
            return Err(build_uncacheable_database_error_response());
        }
    };

    // Get velocity data
    let velocity_data = match state
        .dashboard_cache
        .get_velocity_data(&state.db_pool)
        .await
    {
        Ok(v) => v,
        Err(error) => {
            error!("Failed to fetch velocity data: {}", error);
            return Err(build_uncacheable_database_error_response());
        }
    };

    let duration = start.elapsed().as_secs_f64();
    crate::metrics::record_database_query("get_stats", duration, true);

    let response = StatsResponse {
        total_asteroids: stats.total_asteroids,
        total_approaches: stats.total_approaches,
        hazardous_count: stats.hazardous_count,
        recent_approaches: recent_approaches.as_ref().clone(),
        velocity_data: velocity_data.as_ref().clone(),
    };

    Ok(Json(ApiResponse::success(response)))
}
