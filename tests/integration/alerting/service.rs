//! Alert service integration tests.
//!
//! The Discord webhook URL is empty, so `send_alert` returns `Ok` without a
//! network call and the service still records the alert row. That exercises the
//! real query (including the `asteroid_orbits` join) and the row decoding.

use crate::common::database::TestDatabase;
use anyhow::Result;
use chrono::{Duration, NaiveDate, Utc};
use rustroid_sentinel::alert::discord::DiscordClient;
use rustroid_sentinel::alert::service::AlertService;
use rustroid_sentinel::database::DatabasePool;
use rustroid_sentinel::settings::{DEFAULT_SENTINEL_BASE_URL, DiscordConfig, EtlConfig};
use uuid::Uuid;

const ALERT_BATCH_SIZE: u32 = 100;

fn build_alert_service(db: &TestDatabase) -> AlertService {
    let discord_config = DiscordConfig {
        webhook_url: String::new(),
        timeout_seconds: 10,
        max_retries: 0,
        sentinel_base_url: DEFAULT_SENTINEL_BASE_URL.to_string(),
    };
    let etl_config = EtlConfig {
        fetch_interval_hours: 24,
        lookback_days: 7,
        lookahead_days: 7,
        alert_cooldown_hours: 24,
        batch_size: ALERT_BATCH_SIZE,
        retention: Default::default(),
        internal_events_url: None,
    };
    AlertService::new(
        DatabasePool::from_pool(db.pool().clone()),
        DiscordClient::new(discord_config),
        etl_config,
    )
}

/// Inserts a potentially hazardous asteroid and returns its id.
async fn seed_hazardous_asteroid(
    db: &TestDatabase,
    neo_reference_id: &str,
    impact_probability: Option<f64>,
) -> Result<Uuid> {
    let asteroid_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO asteroids (id, neo_reference_id, name, absolute_magnitude,
         estimated_diameter_min_km, estimated_diameter_max_km, is_potentially_hazardous,
         is_sentry_object, nasa_jpl_url, torino_scale, palermo_scale, impact_probability,
         created_at, updated_at)
         VALUES ($1, $2, $3, 22.5, 0.2, 0.4, true, true, 'https://example.com', 1, -3.32, $4,
         NOW(), NOW())",
    )
    .bind(asteroid_id)
    .bind(neo_reference_id)
    .bind(format!("Test {neo_reference_id}"))
    .bind(impact_probability)
    .execute(db.pool())
    .await?;
    Ok(asteroid_id)
}

async fn seed_future_critical_approach(db: &TestDatabase, asteroid_id: Uuid) -> Result<()> {
    let approach_date: NaiveDate = (Utc::now() + Duration::days(10)).date_naive();
    sqlx::query(
        "INSERT INTO approaches (id, asteroid_id, close_approach_date, epoch_date_close_approach,
         velocity_km_per_s, velocity_km_per_h, miss_distance_km, miss_distance_astronomical,
         miss_distance_lunar, orbiting_body, hazard_classification, created_at)
         VALUES ($1, $2, $3, $4, 20.0, 72000.0, 3770000.0, 0.025, 9.8, 'Earth', 'Critical', NOW())",
    )
    .bind(Uuid::new_v4())
    .bind(asteroid_id)
    .bind(approach_date)
    .bind(
        approach_date
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis(),
    )
    .execute(db.pool())
    .await?;
    Ok(())
}

async fn seed_orbit(db: &TestDatabase, asteroid_id: Uuid) -> Result<()> {
    sqlx::query(
        "INSERT INTO asteroid_orbits (asteroid_id, eccentricity, inclination_deg,
         orbital_period_days, orbit_class, spectral_class, albedo, orbit_checked_at)
         VALUES ($1, 0.191, 3.34, 325.0, 'Aten', NULL, 0.3, NOW())",
    )
    .bind(asteroid_id)
    .execute(db.pool())
    .await?;
    Ok(())
}

async fn count_discord_alert_rows(db: &TestDatabase) -> Result<i64> {
    let alert_count =
        sqlx::query_scalar("SELECT COUNT(*) FROM alerts WHERE alert_type = 'discord'")
            .fetch_one(db.pool())
            .await?;
    Ok(alert_count)
}

#[tokio::test]
async fn test_alerts_cover_asteroids_with_and_without_orbit_rows() -> Result<()> {
    let db = TestDatabase::new().await?;
    db.run_migrations().await?;

    let enriched_id = seed_hazardous_asteroid(&db, "20290101", Some(1.6e-5)).await?;
    seed_orbit(&db, enriched_id).await?;
    seed_future_critical_approach(&db, enriched_id).await?;

    // No `asteroid_orbits` row and no impact probability: every joined column is NULL.
    let bare_id = seed_hazardous_asteroid(&db, "20290102", None).await?;
    seed_future_critical_approach(&db, bare_id).await?;

    build_alert_service(&db).check_and_send_alerts().await?;

    assert_eq!(count_discord_alert_rows(&db).await?, 2);

    Ok(())
}

#[tokio::test]
async fn test_second_alert_run_does_not_alert_the_same_approach_again() -> Result<()> {
    let db = TestDatabase::new().await?;
    db.run_migrations().await?;

    let asteroid_id = seed_hazardous_asteroid(&db, "20290103", Some(1.6e-5)).await?;
    seed_future_critical_approach(&db, asteroid_id).await?;

    let service = build_alert_service(&db);
    service.check_and_send_alerts().await?;
    service.check_and_send_alerts().await?;

    assert_eq!(count_discord_alert_rows(&db).await?, 1);

    Ok(())
}
