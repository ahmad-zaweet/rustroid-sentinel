//! Weekly report query integration tests.

use crate::common::database::TestDatabase;
use anyhow::Result;
use chrono::NaiveDate;
use rustroid_sentinel::database::report::ReportRepository;

const TEST_EPOCH_MS_PER_DAY: i64 = 86_400_000;

async fn insert_asteroid_with_diameter(
    db: &TestDatabase,
    neo_reference_id: &str,
    name: &str,
    diameter_avg_km: f64,
) -> Result<uuid::Uuid> {
    let asteroid_id = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO asteroids (id, neo_reference_id, name, absolute_magnitude,
         estimated_diameter_min_km, estimated_diameter_max_km,
         is_potentially_hazardous, is_sentry_object, nasa_jpl_url, created_at, updated_at)
         VALUES ($1, $2, $3, 22.0, $4, $4, false, false, 'https://example.com', NOW(), NOW())",
    )
    .bind(asteroid_id)
    .bind(neo_reference_id)
    .bind(name)
    .bind(diameter_avg_km)
    .execute(db.pool())
    .await?;
    Ok(asteroid_id)
}

async fn insert_approach(
    db: &TestDatabase,
    asteroid_id: uuid::Uuid,
    approach_date: NaiveDate,
    miss_distance_km: f64,
    velocity_km_per_h: f64,
    hazard_class: &str,
) -> Result<()> {
    let epoch_ms = approach_date
        .and_hms_opt(0, 0, 0)
        .expect("midnight is valid")
        .and_utc()
        .timestamp_millis()
        / TEST_EPOCH_MS_PER_DAY
        * TEST_EPOCH_MS_PER_DAY;
    sqlx::query(
        "INSERT INTO approaches (id, asteroid_id, close_approach_date, epoch_date_close_approach,
         velocity_km_per_s, velocity_km_per_h, miss_distance_km, miss_distance_astronomical,
         miss_distance_lunar, hazard_classification)
         VALUES ($1, $2, $3, $4, 1.0, $5, $6, 0.01, 1.0, $7)",
    )
    .bind(uuid::Uuid::new_v4())
    .bind(asteroid_id)
    .bind(approach_date)
    .bind(epoch_ms)
    .bind(velocity_km_per_h)
    .bind(miss_distance_km)
    .bind(hazard_class)
    .execute(db.pool())
    .await?;
    Ok(())
}

fn build_date(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, day).expect("valid test date")
}

#[tokio::test]
async fn test_weekly_summary_picks_notable_approaches_and_counts_previous_period() -> Result<()> {
    let db = TestDatabase::new().await?;
    db.run_migrations().await?;

    let near_id = insert_asteroid_with_diameter(&db, "1001", "Near", 0.1).await?;
    let fast_id = insert_asteroid_with_diameter(&db, "1002", "Fast", 0.2).await?;
    let big_id = insert_asteroid_with_diameter(&db, "1003", "Big", 0.9).await?;

    // Inside the window 14..=20.
    insert_approach(&db, near_id, build_date(15), 1_000_000.0, 20_000.0, "High").await?;
    insert_approach(
        &db,
        fast_id,
        build_date(16),
        5_000_000.0,
        90_000.0,
        "Medium",
    )
    .await?;
    insert_approach(&db, big_id, build_date(17), 9_000_000.0, 30_000.0, "Low").await?;
    // Previous period 7..=13: two approaches. After the window: ignored.
    insert_approach(&db, near_id, build_date(8), 2_000_000.0, 10_000.0, "Low").await?;
    insert_approach(&db, fast_id, build_date(13), 2_000_000.0, 10_000.0, "Low").await?;
    insert_approach(&db, big_id, build_date(21), 1.0, 999_999.0, "Critical").await?;

    let summary =
        ReportRepository::get_weekly_summary(db.pool(), build_date(14), build_date(20)).await?;

    assert_eq!(summary.total_approaches, 3);
    // Only the one High approach inside the window is a severe approach.
    assert_eq!(summary.severe_approaches.len(), 1);
    assert_eq!(summary.severe_approaches[0].neo_reference_id, "1001");
    assert_eq!(summary.previous_period_total_approaches, 2);
    assert_eq!(
        (summary.high_count, summary.medium_count, summary.low_count),
        (1, 1, 1)
    );

    let closest = summary.closest_approach.expect("closest approach");
    assert_eq!(
        (
            closest.neo_reference_id.as_str(),
            closest.asteroid_name.as_str()
        ),
        ("1001", "Near")
    );
    let fastest = summary.fastest_approach.expect("fastest approach");
    assert_eq!(fastest.neo_reference_id, "1002");
    let largest = summary.largest_asteroid.expect("largest asteroid");
    assert_eq!(largest.neo_reference_id, "1003");

    Ok(())
}

#[tokio::test]
async fn test_weekly_summary_for_an_empty_window_has_no_notable_approaches() -> Result<()> {
    let db = TestDatabase::new().await?;
    db.run_migrations().await?;

    let summary =
        ReportRepository::get_weekly_summary(db.pool(), build_date(14), build_date(20)).await?;

    assert_eq!(summary.total_approaches, 0);
    assert_eq!(summary.previous_period_total_approaches, 0);
    assert!(summary.severe_approaches.is_empty());
    assert!(summary.closest_approach.is_none());
    assert!(summary.fastest_approach.is_none());
    assert!(summary.largest_asteroid.is_none());

    Ok(())
}
