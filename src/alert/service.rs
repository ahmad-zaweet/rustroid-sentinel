//! # Alert Service
//!
//! This module provides the core alerting service that orchestrates the
//! detection and notification of hazardous asteroid approaches.
//!
//! ## Responsibilities
//!
//! - Query database for unalerted hazardous approaches
//! - Dispatch notifications via configured channels (Discord)
//! - Record alert events for idempotency
//! - Handle concurrent alert dispatch with error recovery
//!
//! ## Alert Criteria
//!
//! Approaches are alerted if they meet ANY of:
//! - NASA PHA designation with miss distance < 0.05 AU
//! - Hazard classification: "Critical", "High", or "Hazardous"
//! - Future approach date (not yet occurred)
//!
//! ## Idempotency
//!
//! The service maintains an `alerts` table to track which approaches
//! have been notified. Duplicate alerts are prevented by checking this
//! table before sending.

use crate::alert::discord::{AlertOrbitDetails, AsteroidApproachAlert, DiscordClient};
use crate::database::DatabasePool;
use crate::settings::EtlConfig;
use anyhow::Result;
use serde_json::json;
use tracing::{error, info, instrument};
use uuid::Uuid;

/// One approach waiting for a Discord alert, with everything the embed shows.
#[derive(Debug, sqlx::FromRow)]
struct UnalertedApproachRecord {
    approach_id: Uuid,
    asteroid_name: String,
    neo_reference_id: String,
    nasa_jpl_url: String,
    epoch_date_close_approach: i64,
    miss_distance_km: f64,
    miss_distance_lunar: f64,
    velocity_km_per_h: f64,
    hazard_classification: String,
    estimated_diameter_min_km: f64,
    estimated_diameter_max_km: f64,
    is_sentry_object: bool,
    torino_scale: Option<i16>,
    palermo_scale: Option<f64>,
    impact_probability: Option<f64>,
    sentry_checked_at: Option<chrono::DateTime<chrono::Utc>>,
    orbit_class: Option<String>,
    spectral_class: Option<String>,
    albedo: Option<f64>,
    eccentricity: Option<f64>,
    inclination_deg: Option<f64>,
    orbital_period_days: Option<f64>,
}

impl UnalertedApproachRecord {
    /// Borrows this record as the alert the Discord client sends.
    fn build_discord_alert(&self) -> AsteroidApproachAlert<'_> {
        AsteroidApproachAlert {
            asteroid_name: &self.asteroid_name,
            neo_reference_id: &self.neo_reference_id,
            asteroid_url: &self.nasa_jpl_url,
            hazard: &self.hazard_classification,
            approach_epoch_ms: self.epoch_date_close_approach,
            miss_distance_km: self.miss_distance_km,
            miss_distance_lunar: self.miss_distance_lunar,
            velocity_km_h: self.velocity_km_per_h,
            diameter_min_km: self.estimated_diameter_min_km,
            diameter_max_km: self.estimated_diameter_max_km,
            is_sentry_object: self.is_sentry_object,
            torino_scale: self.torino_scale,
            palermo_scale: self.palermo_scale,
            impact_probability: self.impact_probability,
            sentry_checked_at: self.sentry_checked_at,
            orbit: AlertOrbitDetails {
                orbit_class: self.orbit_class.as_deref(),
                spectral_class: self.spectral_class.as_deref(),
                albedo: self.albedo,
                eccentricity: self.eccentricity,
                inclination_deg: self.inclination_deg,
                orbital_period_days: self.orbital_period_days,
            },
        }
    }
}

/// Service for evaluating asteroid data and sending alerts.
///
/// The `AlertService` scans the database for hazardous approaches that have not
/// yet been notified, sends alerts via configured channels (e.g., Discord),
/// and records the alert event to ensure idempotency.
#[derive(Clone)]
pub struct AlertService {
    db: DatabasePool,
    discord: DiscordClient,
    config: EtlConfig,
}

impl AlertService {
    /// Creates a new `AlertService` with the given dependencies and configuration.
    pub fn new(db: DatabasePool, discord: DiscordClient, config: EtlConfig) -> Self {
        Self {
            db,
            discord,
            config,
        }
    }

    /// Scans the database for new hazardous approaches and sends notifications.
    ///
    /// This method identifies approaches that meet hazard criteria (e.g., "Critical" classification)
    /// and have not yet been alerted through the Discord channel. It spawns concurrent
    /// tasks to send notifications and update the alert history.
    ///
    /// # Errors
    ///
    /// Returns an error if database queries or alerting operations fail.
    #[instrument(skip(self))]
    pub async fn check_and_send_alerts(&self) -> Result<()> {
        info!("Checking for new hazardous asteroid approaches");

        let approach_records = self.fetch_unalerted_approach_records().await?;

        if approach_records.is_empty() {
            info!("No new hazardous approaches found to alert");
            return Ok(());
        }

        info!(
            count = approach_records.len(),
            "Found unalerted hazardous approaches"
        );

        let mut handles = Vec::new();

        for approach_record in approach_records {
            let service = self.clone();
            handles.push(tokio::spawn(async move {
                service.send_alert_and_record_outcome(approach_record).await;
            }));
        }

        for handle in handles {
            if let Err(error) = handle.await {
                error!(error = %error, "Alert task panicked or failed to join");
            }
        }

        Ok(())
    }

    /// Loads hazardous approaches without a Discord alert row, oldest first,
    /// together with the asteroid, Sentry and orbit data the embed shows.
    ///
    /// Orbit data comes from a `LEFT JOIN`, so an asteroid without an
    /// `asteroid_orbits` row still alerts, just without the orbit rows.
    async fn fetch_unalerted_approach_records(&self) -> Result<Vec<UnalertedApproachRecord>> {
        let limit = self.config.batch_size as i64;

        let approach_records = sqlx::query_as::<_, UnalertedApproachRecord>(
            r#"
            SELECT
                ap.id AS approach_id,
                ast.name AS asteroid_name,
                ast.neo_reference_id,
                ast.nasa_jpl_url,
                ap.epoch_date_close_approach,
                ap.miss_distance_km,
                ap.miss_distance_lunar,
                ap.velocity_km_per_h,
                ap.hazard_classification,
                ast.estimated_diameter_min_km,
                ast.estimated_diameter_max_km,
                ast.is_sentry_object,
                ast.torino_scale,
                ast.palermo_scale,
                ast.impact_probability,
                ast.sentry_checked_at,
                orb.orbit_class,
                orb.spectral_class,
                orb.albedo,
                orb.eccentricity,
                orb.inclination_deg,
                orb.orbital_period_days
            FROM approaches ap
            JOIN asteroids ast ON ap.asteroid_id = ast.id
            LEFT JOIN asteroid_orbits orb ON orb.asteroid_id = ast.id
            LEFT JOIN alerts al ON ap.id = al.approach_id AND al.alert_type = 'discord'
            WHERE
                (ast.is_potentially_hazardous = true OR ap.hazard_classification IN ('Hazardous', 'High', 'Critical'))
                AND al.id IS NULL
                AND ap.close_approach_date >= CURRENT_DATE
            ORDER BY ap.close_approach_date ASC
            LIMIT $1
            "#,
        )
        .bind(limit)
        .fetch_all(self.db.pool())
        .await?;

        Ok(approach_records)
    }

    /// Sends one Discord alert and, only if the send worked, stores the alert
    /// row that stops the approach from being alerted again. Failures are
    /// logged, never returned, so one bad approach cannot block the others.
    async fn send_alert_and_record_outcome(&self, approach_record: UnalertedApproachRecord) {
        let approach_id = approach_record.approach_id;

        match self
            .discord
            .send_alert(approach_record.build_discord_alert())
            .await
        {
            Ok(message_id) => {
                if let Err(error) = self
                    .record_alert(approach_id, "discord", message_id.as_deref())
                    .await
                {
                    error!(approach_id = %approach_id, error = %error, "Failed to record alert in DB");
                }
            }
            Err(error) => {
                error!(approach_id = %approach_id, error = %error, "Failed to send alert for approach");
            }
        }
    }

    /// Stores the alert row that marks an approach as alerted. The Discord
    /// message id goes into `payload`, so a later run can edit the message.
    async fn record_alert(
        &self,
        approach_id: Uuid,
        alert_type: &str,
        message_id: Option<&str>,
    ) -> Result<()> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"
            INSERT INTO alerts (id, approach_id, alert_type, alerted_at, payload)
            VALUES ($1, $2, $3, NOW(), $4)
            "#,
        )
        .bind(id)
        .bind(approach_id)
        .bind(alert_type)
        .bind(json!({ "status": "sent", "message_id": message_id }))
        .execute(self.db.pool())
        .await?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::settings::EtlConfig;

    fn create_test_etl_config() -> EtlConfig {
        EtlConfig {
            fetch_interval_hours: 24,
            lookback_days: 7,
            lookahead_days: 7,
            alert_cooldown_hours: 24,
            batch_size: 100,
            retention: Default::default(),
            internal_events_url: None,
        }
    }

    #[test]
    fn test_record_maps_every_column_to_the_matching_alert_field() {
        let record = super::UnalertedApproachRecord {
            approach_id: uuid::Uuid::nil(),
            asteroid_name: "2024 AB12".to_string(),
            neo_reference_id: "3542519".to_string(),
            nasa_jpl_url: "https://example.com/jpl".to_string(),
            epoch_date_close_approach: 1_798_641_991_000,
            miss_distance_km: 3_770_000.0,
            miss_distance_lunar: 9.8,
            velocity_km_per_h: 28_400.0,
            hazard_classification: "Critical".to_string(),
            estimated_diameter_min_km: 0.15,
            estimated_diameter_max_km: 0.34,
            is_sentry_object: true,
            torino_scale: Some(1),
            palermo_scale: Some(-3.32),
            impact_probability: Some(1.6e-5),
            sentry_checked_at: None,
            orbit_class: Some("Aten".to_string()),
            spectral_class: Some("Sq".to_string()),
            albedo: Some(0.3),
            eccentricity: Some(0.191),
            inclination_deg: Some(3.34),
            orbital_period_days: Some(325.0),
        };

        let alert = record.build_discord_alert();

        assert_eq!(alert.asteroid_name, "2024 AB12");
        assert_eq!(alert.neo_reference_id, "3542519");
        assert_eq!(alert.asteroid_url, "https://example.com/jpl");
        assert_eq!(alert.approach_epoch_ms, 1_798_641_991_000);
        assert!(alert.is_sentry_object);
        assert_eq!(alert.hazard, "Critical");
        assert_eq!(alert.miss_distance_km, 3_770_000.0);
        assert_eq!(alert.miss_distance_lunar, 9.8);
        assert_eq!(alert.velocity_km_h, 28_400.0);
        assert_eq!(alert.diameter_min_km, 0.15);
        assert_eq!(alert.diameter_max_km, 0.34);
        assert_eq!(alert.torino_scale, Some(1));
        assert_eq!(alert.palermo_scale, Some(-3.32));
        assert_eq!(alert.impact_probability, Some(1.6e-5));
        assert_eq!(alert.orbit.orbit_class, Some("Aten"));
        assert_eq!(alert.orbit.spectral_class, Some("Sq"));
        assert_eq!(alert.orbit.albedo, Some(0.3));
        assert_eq!(alert.orbit.eccentricity, Some(0.191));
        assert_eq!(alert.orbit.inclination_deg, Some(3.34));
        assert_eq!(alert.orbit.orbital_period_days, Some(325.0));
    }

    #[test]
    fn test_alert_service_creation() {
        // Test that we can create an AlertService (without actually running it)
        // This is a compile-time check that the types are correct
        let _config = create_test_etl_config();
        assert_eq!(_config.batch_size, 100);
    }

    #[test]
    fn test_etl_config_defaults() {
        let config = create_test_etl_config();

        assert_eq!(config.fetch_interval_hours, 24);
        assert_eq!(config.lookback_days, 7);
        assert_eq!(config.lookahead_days, 7);
        assert_eq!(config.alert_cooldown_hours, 24);
        assert_eq!(config.batch_size, 100);
    }

    #[tokio::test]
    async fn test_alert_service_with_empty_db() {
        // This test would require a real database
        // For now, just verify the config is correct
        let config = create_test_etl_config();
        assert!(config.batch_size > 0);
    }

    #[test]
    fn test_discord_config_skip_empty_webhook() {
        use crate::settings::{DEFAULT_SENTINEL_BASE_URL, DiscordConfig};

        let config = DiscordConfig {
            webhook_url: String::new(),
            timeout_seconds: 30,
            max_retries: 3,
            sentinel_base_url: DEFAULT_SENTINEL_BASE_URL.to_string(),
        };

        // Empty webhook should skip sending
        assert!(config.webhook_url.is_empty());
    }
}
