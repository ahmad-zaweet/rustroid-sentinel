//! Checks that migration 010 and `classify_hazard` give the same class.

use crate::common::database::TestDatabase;
use anyhow::Result;
use rustroid_sentinel::transform::classify_hazard;
use sqlx::Row;

const RECOMPUTE_MIGRATION_SQL: &str =
    include_str!("../../../migrations/010_recompute_hazard_classification.sql");
const STALE_HAZARD_CLASSIFICATION: &str = "Stale";

struct ApproachCase {
    diameter_min_km: f64,
    diameter_max_km: f64,
    velocity_km_per_s: f64,
    miss_distance_astronomical: f64,
    is_potentially_hazardous: bool,
}

const APPROACH_CASES: [ApproachCase; 10] = [
    // Critical: PHA inside 0.05 AU.
    ApproachCase {
        diameter_min_km: 0.2,
        diameter_max_km: 0.4,
        velocity_km_per_s: 15.0,
        miss_distance_astronomical: 0.04,
        is_potentially_hazardous: true,
    },
    // PHA exactly at the limit is not Critical.
    ApproachCase {
        diameter_min_km: 0.2,
        diameter_max_km: 0.4,
        velocity_km_per_s: 15.0,
        miss_distance_astronomical: 0.05,
        is_potentially_hazardous: true,
    },
    // High: close and about 187 Mt.
    ApproachCase {
        diameter_min_km: 0.1,
        diameter_max_km: 0.2,
        velocity_km_per_s: 15.0,
        miss_distance_astronomical: 0.04,
        is_potentially_hazardous: false,
    },
    // Medium: close and about 7 Mt.
    ApproachCase {
        diameter_min_km: 0.04,
        diameter_max_km: 0.06,
        velocity_km_per_s: 15.0,
        miss_distance_astronomical: 0.04,
        is_potentially_hazardous: false,
    },
    // Medium at any distance: about 187 Mt.
    ApproachCase {
        diameter_min_km: 0.1,
        diameter_max_km: 0.2,
        velocity_km_per_s: 15.0,
        miss_distance_astronomical: 0.5,
        is_potentially_hazardous: false,
    },
    // Low: close but about 0.4 Mt.
    ApproachCase {
        diameter_min_km: 0.015,
        diameter_max_km: 0.025,
        velocity_km_per_s: 15.0,
        miss_distance_astronomical: 0.04,
        is_potentially_hazardous: false,
    },
    // Low: far and about 3 Mt.
    ApproachCase {
        diameter_min_km: 0.04,
        diameter_max_km: 0.06,
        velocity_km_per_s: 5.0,
        miss_distance_astronomical: 0.5,
        is_potentially_hazardous: false,
    },
    // Low: small and fast.
    ApproachCase {
        diameter_min_km: 0.005,
        diameter_max_km: 0.015,
        velocity_km_per_s: 30.0,
        miss_distance_astronomical: 0.04,
        is_potentially_hazardous: false,
    },
    // Just under the any-distance cut-off at 100 Mt.
    ApproachCase {
        diameter_min_km: 0.09,
        diameter_max_km: 0.1,
        velocity_km_per_s: 15.0,
        miss_distance_astronomical: 0.3,
        is_potentially_hazardous: false,
    },
    // Large and slow, far away.
    ApproachCase {
        diameter_min_km: 0.5,
        diameter_max_km: 1.0,
        velocity_km_per_s: 5.0,
        miss_distance_astronomical: 0.3,
        is_potentially_hazardous: false,
    },
];

async fn insert_case(db: &TestDatabase, case_index: usize, case: &ApproachCase) -> Result<()> {
    let asteroid_id = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO asteroids (id, neo_reference_id, name, absolute_magnitude,
         estimated_diameter_min_km, estimated_diameter_max_km, is_potentially_hazardous,
         is_sentry_object, nasa_jpl_url, created_at, updated_at)
         VALUES ($1, $2, $3, 22.0, $4, $5, $6, false, 'https://example.com', NOW(), NOW())",
    )
    .bind(asteroid_id)
    .bind(format!("case-{case_index}"))
    .bind(format!("Case {case_index}"))
    .bind(case.diameter_min_km)
    .bind(case.diameter_max_km)
    .bind(case.is_potentially_hazardous)
    .execute(db.pool())
    .await?;

    sqlx::query(
        "INSERT INTO approaches (id, asteroid_id, close_approach_date, epoch_date_close_approach,
         velocity_km_per_s, velocity_km_per_h, miss_distance_km, miss_distance_astronomical,
         miss_distance_lunar, orbiting_body, hazard_classification, created_at)
         VALUES ($1, $2, CURRENT_DATE, $3, $4, $5, 1000000, $6, 100, 'Earth', $7, NOW())",
    )
    .bind(uuid::Uuid::new_v4())
    .bind(asteroid_id)
    .bind(i64::try_from(case_index)?)
    .bind(case.velocity_km_per_s)
    .bind(case.velocity_km_per_s * 3600.0)
    .bind(case.miss_distance_astronomical)
    .bind(STALE_HAZARD_CLASSIFICATION)
    .execute(db.pool())
    .await?;
    Ok(())
}

#[tokio::test]
async fn recompute_migration_matches_classify_hazard_and_is_idempotent() -> Result<()> {
    let db = TestDatabase::new().await?;
    db.run_migrations().await?;

    for (case_index, case) in APPROACH_CASES.iter().enumerate() {
        insert_case(&db, case_index, case).await?;
    }

    let first_run = sqlx::raw_sql(RECOMPUTE_MIGRATION_SQL)
        .execute(db.pool())
        .await?;
    assert_eq!(first_run.rows_affected(), APPROACH_CASES.len() as u64);

    let stored_rows = sqlx::query(
        "SELECT ast.neo_reference_id, ap.hazard_classification
         FROM approaches ap JOIN asteroids ast ON ast.id = ap.asteroid_id",
    )
    .fetch_all(db.pool())
    .await?;
    assert_eq!(stored_rows.len(), APPROACH_CASES.len());

    for stored_row in stored_rows {
        let neo_reference_id: String = stored_row.get("neo_reference_id");
        let stored_class: String = stored_row.get("hazard_classification");
        let case_index: usize = neo_reference_id.trim_start_matches("case-").parse()?;
        let case = &APPROACH_CASES[case_index];
        let expected_class = classify_hazard(
            (case.diameter_min_km + case.diameter_max_km) / 2.0,
            case.velocity_km_per_s,
            case.miss_distance_astronomical,
            case.is_potentially_hazardous,
        );
        assert_eq!(
            stored_class,
            expected_class.to_string(),
            "case {case_index} differs between SQL and Rust"
        );
    }

    let second_run = sqlx::raw_sql(RECOMPUTE_MIGRATION_SQL)
        .execute(db.pool())
        .await?;
    assert_eq!(
        second_run.rows_affected(),
        0,
        "a second run must change nothing"
    );
    Ok(())
}
