//! # Database Test Utilities
//!
//! Provides utilities for setting up isolated test databases
//! using Docker containers via bollard (secure alternative to testcontainers).

use anyhow::{Context, Result};
use bollard::{
    Docker,
    models::{ContainerCreateBody, HostConfig},
    query_parameters::{
        CreateContainerOptionsBuilder, CreateImageOptionsBuilder, InspectImageOptions,
        RemoveContainerOptionsBuilder, StartContainerOptions,
    },
};
use futures_util::TryStreamExt;
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::OnceCell;

/// Image repository and tag of the Postgres container the tests start.
const POSTGRES_IMAGE_REPOSITORY: &str = "pgvector/pgvector";
const POSTGRES_IMAGE_TAG: &str = "pg17";

/// Makes concurrent tests share one image pull.
static POSTGRES_IMAGE_PULL: OnceCell<()> = OnceCell::const_new();

/// How long to wait for a fresh Postgres container to accept connections.
const POSTGRES_READY_TIMEOUT: Duration = Duration::from_secs(120);
/// Per-attempt connection timeout while waiting for Postgres.
const POSTGRES_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);
/// Pause between connection attempts while waiting for Postgres.
const POSTGRES_RETRY_INTERVAL: Duration = Duration::from_millis(500);

/// Pulls the Postgres image when the Docker daemon does not have it.
///
/// A fresh daemon, such as the Docker-in-Docker service in CI, starts empty,
/// and creating a container from a missing image fails with a 404.
async fn pull_postgres_image_if_missing(docker: &Docker) -> Result<()> {
    let image_reference = format!("{POSTGRES_IMAGE_REPOSITORY}:{POSTGRES_IMAGE_TAG}");
    if docker
        .inspect_image(&image_reference, None::<InspectImageOptions>)
        .await
        .is_ok()
    {
        return Ok(());
    }

    let options = CreateImageOptionsBuilder::new()
        .from_image(POSTGRES_IMAGE_REPOSITORY)
        .tag(POSTGRES_IMAGE_TAG)
        .build();
    docker
        .create_image(Some(options), None, None)
        .try_collect::<Vec<_>>()
        .await
        .with_context(|| format!("failed to pull {image_reference}"))?;
    Ok(())
}

/// Force-removes a container and its volumes, ignoring errors so cleanup never
/// masks the test's own failure.
async fn remove_container_forcefully(docker: &Docker, container_id: &str) {
    let options = RemoveContainerOptionsBuilder::new()
        .force(true)
        .v(true)
        .build();
    let _ = docker.remove_container(container_id, Some(options)).await;
}

/// Test database wrapper that manages lifecycle.
pub struct TestDatabase {
    container_id: String,
    docker: Docker,
    pool: PgPool,
}

impl TestDatabase {
    /// Creates a new test database instance.
    pub async fn new() -> Result<Self> {
        let docker = Docker::connect_with_defaults()?;
        POSTGRES_IMAGE_PULL
            .get_or_try_init(|| pull_postgres_image_if_missing(&docker))
            .await?;

        // Generate unique container name
        let container_name = format!("test-db-{}", uuid::Uuid::new_v4());

        // Create container config
        let mut env = HashMap::new();
        env.insert("POSTGRES_DB".to_string(), "test_db".to_string());
        env.insert("POSTGRES_USER".to_string(), "test_user".to_string());
        env.insert("POSTGRES_PASSWORD".to_string(), "test_pass".to_string());

        let env_pairs: Vec<String> = env
            .into_iter()
            .map(|(k, v)| format!("{}={}", k, v))
            .collect();

        let config = ContainerCreateBody {
            image: Some(format!("{POSTGRES_IMAGE_REPOSITORY}:{POSTGRES_IMAGE_TAG}")),
            env: Some(env_pairs),
            host_config: Some(HostConfig {
                publish_all_ports: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        };

        let container = docker
            .create_container(
                Some(
                    CreateContainerOptionsBuilder::new()
                        .name(&container_name)
                        .build(),
                ),
                config,
            )
            .await?;

        // Start container
        // `Drop` only runs for a built `TestDatabase`, so a failure between
        // here and the `Ok` below must remove the container itself.
        match Self::start_container_and_connect_pool(&docker, &container.id).await {
            Ok(pool) => Ok(Self {
                container_id: container.id,
                docker,
                pool,
            }),
            Err(error) => {
                remove_container_forcefully(&docker, &container.id).await;
                Err(error)
            }
        }
    }

    /// Starts the container and returns a pool once Postgres accepts connections.
    async fn start_container_and_connect_pool(
        docker: &Docker,
        container_id: &str,
    ) -> Result<PgPool> {
        docker
            .start_container(container_id, None::<StartContainerOptions>)
            .await?;

        // Ports are published as soon as the container starts; no need to
        // wait for that.
        let container_info = docker.inspect_container(container_id, None).await?;
        let host_port = container_info
            .network_settings
            .and_then(|network_settings| network_settings.ports)
            .and_then(|ports| ports.get("5432/tcp").cloned())
            .flatten()
            .and_then(|bindings| bindings.into_iter().next())
            .and_then(|binding| binding.host_port)
            .context("Failed to get container port")?;

        let connection_string = format!(
            "postgres://test_user:test_pass@localhost:{}/test_db",
            host_port
        );

        // Postgres restarts once internally after `initdb` on first boot, so
        // the port can accept (and then drop) connections before it's truly
        // ready. Many tests start containers in parallel, which slows that
        // boot, so wait against a deadline instead of a fixed attempt count.
        let deadline = tokio::time::Instant::now() + POSTGRES_READY_TIMEOUT;
        loop {
            match PgPoolOptions::new()
                .max_connections(5)
                .acquire_timeout(POSTGRES_ACQUIRE_TIMEOUT)
                .connect(&connection_string)
                .await
            {
                Ok(pool) => return Ok(pool),
                Err(error) if tokio::time::Instant::now() >= deadline => {
                    return Err(anyhow::anyhow!(
                        "Postgres container never became ready within {:?}: {:?}",
                        POSTGRES_READY_TIMEOUT,
                        error
                    ));
                }
                Err(_) => tokio::time::sleep(POSTGRES_RETRY_INTERVAL).await,
            }
        }
    }

    /// Returns the database connection pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Runs database migrations.
    pub async fn run_migrations(&self) -> Result<(), sqlx::Error> {
        let migration_001 = include_str!("../../migrations/001_create_tables.sql");
        let migration_002 = include_str!("../../migrations/002_create_alerts_table.sql");
        let migration_003 = include_str!("../../migrations/003_add_diameter_avg_column.sql");
        let migration_004 =
            include_str!("../../migrations/004_add_etl_events_started_at_index.sql");
        let migration_005 = include_str!("../../migrations/005_add_sentry_hazard_scales.sql");
        let migration_006 = include_str!("../../migrations/006_add_asteroid_orbits.sql");
        let migration_007 = include_str!("../../migrations/007_pg_trgm_name_index.sql");
        let migration_008 = include_str!("../../migrations/008_add_asteroid_embeddings.sql");
        let migration_009 = include_str!("../../migrations/009_add_sentry_impact_probability.sql");
        let migration_010 =
            include_str!("../../migrations/010_recompute_hazard_classification.sql");

        sqlx::raw_sql(migration_001).execute(&self.pool).await?;
        sqlx::raw_sql(migration_002).execute(&self.pool).await?;
        sqlx::raw_sql(migration_003).execute(&self.pool).await?;
        sqlx::raw_sql(migration_004).execute(&self.pool).await?;
        sqlx::raw_sql(migration_005).execute(&self.pool).await?;
        sqlx::raw_sql(migration_006).execute(&self.pool).await?;
        sqlx::raw_sql(migration_007).execute(&self.pool).await?;
        sqlx::raw_sql(migration_008).execute(&self.pool).await?;
        sqlx::raw_sql(migration_009).execute(&self.pool).await?;
        sqlx::raw_sql(migration_010).execute(&self.pool).await?;

        Ok(())
    }
}

impl Drop for TestDatabase {
    fn drop(&mut self) {
        // A `tokio::spawn`ed cleanup is cancelled when the test's runtime shuts
        // down, which leaks the container. Run it on its own thread and runtime
        // and block until the container is gone.
        let docker = self.docker.clone();
        let container_id = self.container_id.clone();

        let _ = std::thread::spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            rt.block_on(remove_container_forcefully(&docker, &container_id));
        })
        .join();
    }
}
