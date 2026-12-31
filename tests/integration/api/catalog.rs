//! Asteroid catalog endpoint integration tests: exercises pagination and
//! filtering over real HTTP requests, not just the repository layer.

use crate::common::database::TestDatabase;
use anyhow::Result;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use chrono::NaiveDate;
use rustroid_sentinel::database::repository::AsteroidRepository;
use rustroid_sentinel::{
    api::routes::{api_router, dashboard_router},
    server::AppState,
    settings::ServerConfig,
};
use tower::ServiceExt;

fn test_app_state(db: &TestDatabase) -> AppState {
    AppState::new(
        db.pool().clone(),
        ServerConfig {
            request_timeout_seconds: 30,
            rate_limit_requests: 100,
            rate_limit_period_seconds: 60,
            max_hazard_subscribers: 100,
            internal_event_rate_limit_requests: 30,
            client_ip_header_name: None,
            allowed_cors_origins: Vec::new(),
            cache: Default::default(),
        },
        env!("CARGO_PKG_VERSION").to_string(),
        None,
        None,
        rustroid_sentinel::events::channel(),
        "test-token".into(),
        tokio::sync::watch::channel(false).1,
    )
}

async fn seed_asteroid(
    db: &TestDatabase,
    neo_reference_id: &str,
    name: &str,
) -> Result<uuid::Uuid> {
    let id = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO asteroids (id, neo_reference_id, name, absolute_magnitude,
         estimated_diameter_min_km, estimated_diameter_max_km, is_potentially_hazardous,
         is_sentry_object, nasa_jpl_url, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, NOW(), NOW())",
    )
    .bind(id)
    .bind(neo_reference_id)
    .bind(name)
    .bind(22.5)
    .bind(0.1)
    .bind(0.5)
    .bind(false)
    .bind(false)
    .bind("https://example.com")
    .execute(db.pool())
    .await?;
    Ok(id)
}

async fn seed_approach(db: &TestDatabase, asteroid_id: uuid::Uuid, date: NaiveDate) -> Result<()> {
    sqlx::query(
        "INSERT INTO approaches (id, asteroid_id, close_approach_date, epoch_date_close_approach,
         velocity_km_per_s, velocity_km_per_h, miss_distance_km, miss_distance_astronomical,
         miss_distance_lunar, orbiting_body, hazard_classification, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, NOW())",
    )
    .bind(uuid::Uuid::new_v4())
    .bind(asteroid_id)
    .bind(date)
    .bind(
        date.and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis(),
    )
    .bind(20.0)
    .bind(72000.0)
    .bind(500000.0)
    .bind(3.34)
    .bind(1300.0)
    .bind("Earth")
    .bind("Low")
    .execute(db.pool())
    .await?;
    AsteroidRepository::update_latest_approach_dates_and_count_rows(db.pool()).await?;
    Ok(())
}

/// A filter form with only `name` filled in still submits every other
/// input's value, which for a blank `<input type="date">` is `""` — this
/// must not 400 (the bug `hx-params="not empty"` was mistakenly relied on
/// to prevent, but that's not a real htmx feature).
#[tokio::test]
async fn test_asteroids_endpoint_tolerates_empty_filter_fields() -> Result<()> {
    let db = TestDatabase::new().await?;
    db.run_migrations().await?;
    seed_asteroid(&db, "40240101", "Apophis").await?;

    let app = api_router().with_state(test_app_state(&db));

    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/asteroids?name=apophis&start_date=&end_date=&orbit_class=&spectral_class=&min_diameter_km=&max_diameter_km=&min_torino_scale=&min_palermo_scale=")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
    let body: serde_json::Value = serde_json::from_slice(&body_bytes)?;
    assert_eq!(body["data"]["data"].as_array().unwrap().len(), 1);
    assert_eq!(body["data"]["data"][0]["name"], "Apophis");

    Ok(())
}

/// More rows than one catalog page holds, so every walk follows a cursor.
const PAGINATION_ASTEROID_COUNT: i32 = 60;
/// Consecutive asteroids sharing one sort value. A group straddles the page
/// boundary in both directions, so the `id` tie-breaker is exercised.
const PAGINATION_TIE_GROUP_SIZE: i32 = 3;
/// Fewer non-null values than one page: page 1 ends inside the `NULL` tail.
const TORINO_VALUE_COUNT: i32 = 45;
/// More non-null values than one page: page 2 must still reach the `NULL` tail.
const PALERMO_AND_APPROACH_VALUE_COUNT: i32 = 55;

/// Seeds the pagination fixture and returns the sorted asteroid ids.
async fn seed_asteroids_and_get_sorted_ids(database: &TestDatabase) -> Result<Vec<String>> {
    let first_approach_date = NaiveDate::from_ymd_opt(2026, 2, 1).unwrap();
    let mut asteroid_ids = Vec::new();
    for asteroid_index in 0..PAGINATION_ASTEROID_COUNT {
        let tie_group_index = asteroid_index / PAGINATION_TIE_GROUP_SIZE;
        let asteroid_id = seed_asteroid(
            database,
            &format!("402501{asteroid_index:02}"),
            &format!("Test {tie_group_index:02}"),
        )
        .await?;
        let torino_scale = (asteroid_index < TORINO_VALUE_COUNT).then_some(tie_group_index / 2);
        let has_palermo_and_approach = asteroid_index < PALERMO_AND_APPROACH_VALUE_COUNT;
        let palermo_scale =
            has_palermo_and_approach.then_some(-6.0 + f64::from(tie_group_index) * 0.137);
        sqlx::query(
            "UPDATE asteroids SET estimated_diameter_min_km = $2, torino_scale = $3,
             palermo_scale = $4 WHERE id = $1",
        )
        .bind(asteroid_id)
        .bind(0.1 + f64::from(tie_group_index) * 0.0137)
        .bind(torino_scale)
        .bind(palermo_scale)
        .execute(database.pool())
        .await?;
        if has_palermo_and_approach {
            let approach_date =
                first_approach_date + chrono::Duration::days(i64::from(tie_group_index));
            seed_approach(database, asteroid_id, approach_date).await?;
        }
        asteroid_ids.push(asteroid_id.to_string());
    }
    asteroid_ids.sort();
    Ok(asteroid_ids)
}

/// Follows `next_cursor` to the last page and returns the sorted ids seen.
async fn walk_catalog_pages_and_get_sorted_ids(
    router: &axum::Router,
    first_page_uri: &str,
) -> Result<Vec<String>> {
    let mut seen_ids = Vec::new();
    let mut page_uri = first_page_uri.to_string();
    loop {
        let response = router
            .clone()
            .oneshot(Request::builder().uri(&page_uri).body(Body::empty())?)
            .await?;
        assert_eq!(response.status(), StatusCode::OK, "{page_uri}");

        let body_bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        let body: serde_json::Value = serde_json::from_slice(&body_bytes)?;
        for row in body["data"]["data"].as_array().unwrap() {
            seen_ids.push(row["id"].as_str().unwrap().to_string());
        }
        // A cursor that stops advancing would otherwise loop forever.
        assert!(
            seen_ids.len() <= PAGINATION_ASTEROID_COUNT as usize,
            "{page_uri} repeats rows"
        );

        let Some(next_cursor) = body["data"]["next_cursor"].as_str() else {
            break;
        };
        page_uri = format!("{first_page_uri}&cursor={next_cursor}");
    }
    seen_ids.sort();
    Ok(seen_ids)
}

#[tokio::test]
async fn test_asteroids_endpoint_paginates_every_sort_in_both_directions() -> Result<()> {
    let database = TestDatabase::new().await?;
    database.run_migrations().await?;
    let seeded_ids = seed_asteroids_and_get_sorted_ids(&database).await?;
    let router = api_router().with_state(test_app_state(&database));

    for sort_key in ["approach_activity", "name", "diameter", "torino", "palermo"] {
        for sort_direction in ["asc", "desc"] {
            let first_page_uri = format!("/asteroids?sort={sort_key}&sort_dir={sort_direction}");
            let seen_ids = walk_catalog_pages_and_get_sorted_ids(&router, &first_page_uri).await?;
            assert_eq!(seen_ids, seeded_ids, "{first_page_uri}");
        }
    }

    Ok(())
}

#[tokio::test]
async fn test_asteroids_endpoint_rejects_malformed_cursor() -> Result<()> {
    let db = TestDatabase::new().await?;
    db.run_migrations().await?;

    let app = api_router().with_state(test_app_state(&db));

    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/asteroids?cursor=not-valid-base64!!")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    Ok(())
}

async fn seed_embedding(
    db: &TestDatabase,
    asteroid_id: uuid::Uuid,
    values: [f32; 16],
) -> Result<()> {
    sqlx::query(
        "INSERT INTO asteroid_embeddings (asteroid_id, embedding, computed_at)
         VALUES ($1, $2, NOW())",
    )
    .bind(asteroid_id)
    .bind(pgvector::Vector::from(values.to_vec()))
    .execute(db.pool())
    .await?;
    Ok(())
}

#[tokio::test]
async fn test_similar_endpoint_returns_nearest_neighbors() -> Result<()> {
    let db = TestDatabase::new().await?;
    db.run_migrations().await?;

    let origin = seed_asteroid(&db, "40250701", "Origin").await?;
    seed_embedding(&db, origin, [0.0; 16]).await?;

    let near = seed_asteroid(&db, "40250702", "Near").await?;
    seed_embedding(&db, near, [0.1; 16]).await?;

    let far = seed_asteroid(&db, "40250703", "Far").await?;
    seed_embedding(&db, far, [0.9; 16]).await?;

    let app = api_router().with_state(test_app_state(&db));

    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/asteroids/40250701/similar")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body_bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
    let body: serde_json::Value = serde_json::from_slice(&body_bytes)?;
    let rows = body["data"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["name"], "Near");
    assert_eq!(rows[1]["name"], "Far");

    Ok(())
}

#[tokio::test]
async fn test_similar_endpoint_404s_for_unvectorized_asteroid() -> Result<()> {
    let db = TestDatabase::new().await?;
    db.run_migrations().await?;
    seed_asteroid(&db, "40250801", "Unvectorized").await?;

    let app = api_router().with_state(test_app_state(&db));

    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/asteroids/40250801/similar")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    Ok(())
}

async fn fetch_catalog_page_body(db: &TestDatabase, uri: &str) -> Result<(StatusCode, String)> {
    let app = dashboard_router().with_state(test_app_state(db));
    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(uri)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body_bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
    Ok((status, String::from_utf8(body_bytes.to_vec())?))
}

/// The weekly report links to the catalog with a date range. The page must
/// preselect it and list only the approaches inside it.
#[tokio::test]
async fn test_catalog_page_preselects_date_range_from_query() -> Result<()> {
    let db = TestDatabase::new().await?;
    db.run_migrations().await?;
    let inside_range_id = seed_asteroid(&db, "50000001", "Inside Range").await?;
    let outside_range_id = seed_asteroid(&db, "50000002", "Outside Range").await?;
    seed_approach(
        &db,
        inside_range_id,
        NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(),
    )
    .await?;
    seed_approach(
        &db,
        outside_range_id,
        NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(),
    )
    .await?;

    let (status, body) =
        fetch_catalog_page_body(&db, "/catalog?start_date=2026-12-14&end_date=2026-12-20").await?;

    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("value=\"2026-12-14\""));
    assert!(body.contains("value=\"2026-12-20\""));
    assert!(body.contains("Inside Range"));
    assert!(!body.contains("Outside Range"));
    Ok(())
}

/// A mistyped link must still open the page, unfiltered.
#[tokio::test]
async fn test_catalog_page_ignores_malformed_date_in_query() -> Result<()> {
    let db = TestDatabase::new().await?;
    db.run_migrations().await?;
    let asteroid_id = seed_asteroid(&db, "50000003", "Any Asteroid").await?;
    seed_approach(
        &db,
        asteroid_id,
        NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(),
    )
    .await?;

    let (status, body) =
        fetch_catalog_page_body(&db, "/catalog?start_date=not-a-date&end_date=").await?;

    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Any Asteroid"));
    Ok(())
}
