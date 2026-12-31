//! Rate limit integration tests.

use super::headers::{RATE_LIMIT_REQUESTS, build_test_app, fetch_response_head};
use crate::common::database::TestDatabase;
use anyhow::Result;
use axum::http::StatusCode;

#[tokio::test]
async fn test_rate_limit_covers_routes_but_not_static_files_and_health_checks() -> Result<()> {
    let database = TestDatabase::new().await?;
    database.run_migrations().await?;
    let router = build_test_app(&database);

    // The quota refills while the loop runs, so allow more than the limit.
    let mut is_limited = false;
    for _ in 0..RATE_LIMIT_REQUESTS * 2 {
        let (status, _) = fetch_response_head(&router, "/api/stats", None).await?;
        if status == StatusCode::TOO_MANY_REQUESTS {
            is_limited = true;
            break;
        }
    }

    assert!(is_limited, "no 429 after twice the limit");
    for uri in ["/health", "/api/health", "/favicon.ico"] {
        let (status, _) = fetch_response_head(&router, uri, None).await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
    }

    Ok(())
}
