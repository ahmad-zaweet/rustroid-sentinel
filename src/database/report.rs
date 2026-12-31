//! Queries for the weekly Discord report ([`crate::cli::report`]): the
//! aggregations it shows and the record of the periods already sent.

use chrono::NaiveDate;
use sqlx::PgPool;

/// How many Critical and High approaches to fetch. One more than the report
/// names, so it can tell that the list was cut.
pub const SEVERE_APPROACH_QUERY_LIMIT: i64 = 4;

/// Which notable approach to pick from the window.
#[derive(Clone, Copy)]
enum NotableOrdering {
    Closest,
    Fastest,
    Largest,
}

/// Builds one complete query as a string literal, because sqlx accepts only
/// static SQL. Only the `ORDER BY` differs between the three queries.
macro_rules! notable_approach_statement {
    ($order_by:literal) => {
        concat!(
            "SELECT ast.neo_reference_id, ast.name AS asteroid_name, a.close_approach_date, ",
            "a.miss_distance_km, a.velocity_km_per_h, ast.estimated_diameter_avg_km ",
            "FROM approaches a JOIN asteroids ast ON a.asteroid_id = ast.id ",
            "WHERE a.close_approach_date BETWEEN $1 AND $2 ",
            "ORDER BY ",
            $order_by,
            " LIMIT 1"
        )
    };
}

impl NotableOrdering {
    fn statement(self) -> &'static str {
        match self {
            Self::Closest => notable_approach_statement!("a.miss_distance_km ASC"),
            Self::Fastest => notable_approach_statement!("a.velocity_km_per_h DESC"),
            Self::Largest => notable_approach_statement!("ast.estimated_diameter_avg_km DESC"),
        }
    }
}

/// Repository for the weekly report's queries.
pub struct ReportRepository;

/// A single notable approach (closest, fastest, or largest) called out in the
/// weekly report, alongside its asteroid's name.
#[derive(Debug, sqlx::FromRow)]
pub struct NotableApproach {
    /// NASA NeoWs reference id of the asteroid, used to link to its catalog page.
    pub neo_reference_id: String,
    /// Name of the asteroid that made this approach.
    pub asteroid_name: String,
    /// Date the approach occurred.
    pub close_approach_date: NaiveDate,
    /// Miss distance in kilometers.
    pub miss_distance_km: f64,
    /// Relative velocity in km/h.
    pub velocity_km_per_h: f64,
    /// Average estimated diameter of the asteroid, in kilometers.
    pub estimated_diameter_avg_km: f64,
}

/// Aggregated stats over a date range, used to render the weekly Discord report.
#[derive(Debug, Default)]
pub struct WeeklyReportSummary {
    /// Start of the reporting window (inclusive).
    pub start_date: NaiveDate,
    /// End of the reporting window (inclusive).
    pub end_date: NaiveDate,
    /// Total approaches recorded in the window.
    pub total_approaches: i64,
    /// Total approaches in the period of equal length that ends the day
    /// before `start_date`. Zero can mean "no data yet", so callers should not
    /// read it as proof that nothing happened.
    pub previous_period_total_approaches: i64,
    /// Count of `Critical`-classified approaches.
    pub critical_count: i64,
    /// Count of `High`-classified approaches.
    pub high_count: i64,
    /// Count of `Medium`-classified approaches.
    pub medium_count: i64,
    /// Count of `Low`-classified approaches.
    pub low_count: i64,
    /// Critical and High approaches in the window, Critical first and then
    /// closest first, at most [`SEVERE_APPROACH_QUERY_LIMIT`] of them. The
    /// report names them only when all of them fit.
    pub severe_approaches: Vec<NotableApproach>,
    /// Approach with the smallest `miss_distance_km` in the window.
    pub closest_approach: Option<NotableApproach>,
    /// Approach with the largest `velocity_km_per_h` in the window.
    pub fastest_approach: Option<NotableApproach>,
    /// Approach whose asteroid has the largest `estimated_diameter_avg_km`.
    pub largest_asteroid: Option<NotableApproach>,
}

impl ReportRepository {
    /// Records that a report for this period is being sent. Returns `false`
    /// when the period already has a record.
    pub async fn record_report_period_and_return_is_new(
        pool: &PgPool,
        period_start_date: NaiveDate,
        period_end_date: NaiveDate,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "INSERT INTO sent_reports (period_start_date, period_end_date) VALUES ($1, $2) \
             ON CONFLICT DO NOTHING",
        )
        .bind(period_start_date)
        .bind(period_end_date)
        .execute(pool)
        .await?;

        Ok(result.rows_affected() == 1)
    }

    /// Removes the record of a period, so a later run sends its report again.
    pub async fn delete_report_period_record(
        pool: &PgPool,
        period_start_date: NaiveDate,
        period_end_date: NaiveDate,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "DELETE FROM sent_reports WHERE period_start_date = $1 AND period_end_date = $2",
        )
        .bind(period_start_date)
        .bind(period_end_date)
        .execute(pool)
        .await?;

        Ok(())
    }

    /// Aggregates approach counts and notable approaches for `[start_date, end_date]`.
    ///
    /// # Errors
    ///
    /// Returns an error if any of the underlying queries fail.
    pub async fn get_weekly_summary(
        pool: &PgPool,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> Result<WeeklyReportSummary, sqlx::Error> {
        let (total_approaches, critical_count, high_count, medium_count, low_count): (
            i64,
            i64,
            i64,
            i64,
            i64,
        ) = sqlx::query_as(
            r#"
            SELECT
                COUNT(*),
                COUNT(*) FILTER (WHERE hazard_classification = 'Critical'),
                COUNT(*) FILTER (WHERE hazard_classification = 'High'),
                COUNT(*) FILTER (WHERE hazard_classification = 'Medium'),
                COUNT(*) FILTER (WHERE hazard_classification = 'Low')
            FROM approaches
            WHERE close_approach_date BETWEEN $1 AND $2
            "#,
        )
        .bind(start_date)
        .bind(end_date)
        .fetch_one(pool)
        .await?;

        let period_length = end_date - start_date + chrono::Duration::days(1);
        let previous_period_total_approaches: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)
            FROM approaches
            WHERE close_approach_date BETWEEN $1 AND $2
            "#,
        )
        .bind(start_date - period_length)
        .bind(start_date - chrono::Duration::days(1))
        .fetch_one(pool)
        .await?;

        let severe_approaches = Self::find_severe_approaches(pool, start_date, end_date).await?;
        let closest_approach =
            Self::find_notable_approach(pool, start_date, end_date, NotableOrdering::Closest)
                .await?;
        let fastest_approach =
            Self::find_notable_approach(pool, start_date, end_date, NotableOrdering::Fastest)
                .await?;
        let largest_asteroid =
            Self::find_notable_approach(pool, start_date, end_date, NotableOrdering::Largest)
                .await?;

        Ok(WeeklyReportSummary {
            start_date,
            end_date,
            total_approaches,
            previous_period_total_approaches,
            critical_count,
            high_count,
            medium_count,
            low_count,
            severe_approaches,
            closest_approach,
            fastest_approach,
            largest_asteroid,
        })
    }

    /// Finds the Critical and High approaches in `[start_date, end_date]`.
    async fn find_severe_approaches(
        pool: &PgPool,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> Result<Vec<NotableApproach>, sqlx::Error> {
        sqlx::query_as::<_, NotableApproach>(
            r#"
            SELECT
                ast.neo_reference_id,
                ast.name AS asteroid_name,
                a.close_approach_date,
                a.miss_distance_km,
                a.velocity_km_per_h,
                ast.estimated_diameter_avg_km
            FROM approaches a
            JOIN asteroids ast ON a.asteroid_id = ast.id
            WHERE a.close_approach_date BETWEEN $1 AND $2
              AND a.hazard_classification IN ('Critical', 'High')
            ORDER BY (a.hazard_classification = 'Critical') DESC, a.miss_distance_km ASC
            LIMIT $3
            "#,
        )
        .bind(start_date)
        .bind(end_date)
        .bind(SEVERE_APPROACH_QUERY_LIMIT)
        .fetch_all(pool)
        .await
    }

    /// Finds the single approach in `[start_date, end_date]` that comes first
    /// in the given ordering.
    async fn find_notable_approach(
        pool: &PgPool,
        start_date: NaiveDate,
        end_date: NaiveDate,
        ordering: NotableOrdering,
    ) -> Result<Option<NotableApproach>, sqlx::Error> {
        sqlx::query_as::<_, NotableApproach>(ordering.statement())
            .bind(start_date)
            .bind(end_date)
            .fetch_optional(pool)
            .await
    }
}
