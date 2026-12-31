//! `load` command integration tests: run the real binary against a test
//! database and a mock `/internal/events` server.

use crate::common::database::TestDatabase;
use anyhow::Result;
use chrono::{NaiveDate, Utc};
use rustroid_sentinel::events::HazardEvent;
use rustroid_sentinel::metrics::get_metrics_summary;
use rustroid_sentinel::models::{HazardClassification, approach::Approach, asteroid::Asteroid};
use sqlx::ConnectOptions;
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const INTERNAL_EVENTS_PATH: &str = "/internal/events";

/// One line of a transformed file: an asteroid with one `High` approach.
fn build_high_hazard_record_line() -> Result<String> {
    let neo_reference_id = "60000001";
    let asteroid = Asteroid {
        id: Asteroid::generate_id(neo_reference_id),
        neo_reference_id: neo_reference_id.to_string(),
        name: "High Hazard".to_string(),
        absolute_magnitude: 22.0,
        estimated_diameter_min_km: 0.5,
        estimated_diameter_max_km: 1.0,
        is_potentially_hazardous: false,
        is_sentry_object: false,
        nasa_jpl_url: "https://example.com".to_string(),
        torino_scale: None,
        palermo_scale: None,
        sentry_checked_at: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    let approach = Approach {
        id: Uuid::new_v4(),
        asteroid_id: asteroid.id,
        close_approach_date: NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(),
        epoch_date_close_approach: 1_797_292_800_000,
        velocity_km_per_s: 25.0,
        velocity_km_per_h: 90_000.0,
        miss_distance_km: 500_000.0,
        miss_distance_astronomical: 0.0033,
        miss_distance_lunar: 1.3,
        orbiting_body: "Earth".to_string(),
        hazard_classification: HazardClassification::High,
        created_at: Utc::now(),
    };
    Ok(serde_json::to_string(&(asteroid, vec![approach]))?)
}

#[tokio::test]
async fn test_load_publishes_one_event_for_one_high_approach() -> Result<()> {
    let database = TestDatabase::new().await?;
    let events_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(INTERNAL_EVENTS_PATH))
        .respond_with(ResponseTemplate::new(202))
        .mount(&events_server)
        .await;
    let input_directory = std::env::temp_dir().join(format!("sentinel-load-{}", Uuid::new_v4()));
    std::fs::create_dir(&input_directory)?;
    std::fs::write(
        input_directory.join("one_transformed.json"),
        build_high_hazard_record_line()?,
    )?;

    // A child process, because the command reads its token from the
    // environment and a test cannot safely set that for itself.
    let build_load_command = || {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_rustroid-sentinel"));
        command
            .arg("load")
            .arg("--input")
            .arg(&input_directory)
            .env("RUN_ENV", "development")
            .env("INTERNAL_EVENT_TOKEN", "test-token")
            .env(
                "SERVICE__DATABASE__URL",
                database.pool().connect_options().to_url_lossy().as_str(),
            )
            .env(
                "SERVICE__ETL__INTERNAL_EVENTS_URL",
                format!("{}{INTERNAL_EVENTS_PATH}", events_server.uri()),
            );
        command
    };
    let output = build_load_command().output().await?;
    let command_log = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{command_log}");
    let requests = events_server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1, "{command_log}");
    let events: Vec<HazardEvent> = requests[0].body_json()?;
    assert_eq!(events.len(), 1, "{command_log}");
    assert_eq!(events[0].asteroid_name, "High Hazard");
    let (latest_approach_date,): (Option<NaiveDate>,) =
        sqlx::query_as("SELECT latest_approach_date FROM asteroids")
            .fetch_one(database.pool())
            .await?;
    assert_eq!(latest_approach_date, NaiveDate::from_ymd_opt(2026, 12, 15));

    let reload_output = build_load_command().arg("--force").output().await?;
    std::fs::remove_dir_all(&input_directory)?;

    let reload_log = String::from_utf8_lossy(&reload_output.stdout);
    assert!(reload_output.status.success(), "{reload_log}");
    let event_statuses: Vec<String> = sqlx::query_scalar("SELECT status FROM etl_events")
        .fetch_all(database.pool())
        .await?;
    assert_eq!(event_statuses, ["completed"], "{reload_log}");
    let summary = get_metrics_summary(&None, &None, database.pool()).await;
    assert!(summary.last_etl_run.is_some());

    Ok(())
}
