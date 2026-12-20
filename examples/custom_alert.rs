//! Example demonstrating how to dispatch a custom Discord Alert directly.
//!
//! `cargo run --example custom_alert`

use rustroid_sentinel::alert::discord::{AlertOrbitDetails, AsteroidApproachAlert, DiscordClient};
use rustroid_sentinel::settings::RustroidSentinelConfig;

#[tokio::main]
async fn main() {
    let config = RustroidSentinelConfig::new().expect("Failed to load config");

    // Fallback if no webhook is configured locally
    if config.discord.webhook_url.is_empty() {
        println!("No Discord WEBHOOK_URL configured. Exiting.");
        return;
    }

    let discord_client = DiscordClient::new(config.discord);

    let asteroid_name = "Mock-Asteroid-9000";
    // Midnight UTC on 2024-12-01, in milliseconds since the Unix epoch.
    let approach_epoch_ms = 1_733_011_200_000;

    println!("Attempting to send an alert for {}...", asteroid_name);

    match discord_client
        .send_alert(AsteroidApproachAlert {
            asteroid_name,
            neo_reference_id: "9000",
            asteroid_url: "https://ssd.jpl.nasa.gov/tools/sbdb_lookup.html",
            hazard: "High",
            approach_epoch_ms,
            miss_distance_km: 1_200_000.0,
            miss_distance_lunar: 3.1,
            velocity_km_h: 88_000.0,
            diameter_min_km: 0.5,
            diameter_max_km: 1.0,
            is_sentry_object: false,
            torino_scale: None,
            palermo_scale: None,
            impact_probability: None,
            sentry_checked_at: None,
            orbit: AlertOrbitDetails::default(),
        })
        .await
    {
        Ok(message_id) => println!("Discord alert sent (message id: {message_id:?})"),
        Err(e) => println!("Failed to send alert: {}", e),
    }
}
