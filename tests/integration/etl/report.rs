//! `report` command integration tests: run the real binary against a test
//! database and a mock Discord webhook.

use crate::common::database::TestDatabase;
use anyhow::Result;
use sqlx::ConnectOptions;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn test_report_is_posted_once_per_period_after_a_failed_attempt() -> Result<()> {
    let database = TestDatabase::new().await?;
    let webhook_server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .mount(&webhook_server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&webhook_server)
        .await;

    let mut is_successful_by_attempt = Vec::new();
    for _attempt in 0..3 {
        let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_rustroid-sentinel"))
            .arg("report")
            .env("RUN_ENV", "development")
            .env(
                "SERVICE__DATABASE__URL",
                database.pool().connect_options().to_url_lossy().as_str(),
            )
            .env("SERVICE__DISCORD__WEBHOOK_URL", webhook_server.uri())
            .output()
            .await?;
        is_successful_by_attempt.push(output.status.success());
    }

    assert_eq!(is_successful_by_attempt, [false, true, true]);
    assert_eq!(webhook_server.received_requests().await.unwrap().len(), 2);

    Ok(())
}
