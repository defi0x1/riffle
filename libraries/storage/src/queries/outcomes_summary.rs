use chrono::{DateTime, Utc};
use eyre::WrapErr;
use rust_decimal::Decimal;
use sqlx::PgPool;

#[derive(Clone, Debug)]
pub struct OutcomeSummary {
    pub horizon: String,
    /// Every finalised outcome, including ones with nothing to score.
    pub count: i64,
    /// Outcomes with a verdict; `hits` of these covered their loss.
    pub scored: i64,
    pub hits: i64,
    pub hit_rate: Option<f64>,
    pub avg_r_real: Option<f64>,
    pub avg_r_predicted: Option<f64>,
    pub avg_time_in_range: Option<f64>,
    pub size_usd: Option<Decimal>,
    pub fees_usd: Option<Decimal>,
    pub fees_predicted_usd: Option<Decimal>,
    pub loss_usd: Option<Decimal>,
}

// One row per horizon (24h / 72h / 14d) over the finalisations in [since, until) -- the
// evidence-base scorecard, and the only table this crate never lets expire. Results from before
// accounting version 2 are excluded; see migration 0036.
pub async fn outcomes_summary(
    pool: &PgPool,
    since: DateTime<Utc>,
    until: DateTime<Utc>,
) -> eyre::Result<Vec<OutcomeSummary>> {
    let rows = sqlx::query_as!(
        OutcomeSummary,
        r#"
        SELECT
            horizon,
            count(*) AS "count!",
            count(hit) AS "scored!",
            count(*) FILTER (WHERE hit) AS "hits!",
            avg(hit::int)::float8 AS hit_rate,
            avg(r_real) AS avg_r_real,
            avg(r_predicted) AS avg_r_predicted,
            avg(time_in_range) AS avg_time_in_range,
            sum(pp.size_usd) AS size_usd,
            sum(fees_real) AS fees_usd,
            sum(fees_predicted) AS fees_predicted_usd,
            sum(lvr_real) AS loss_usd
        FROM outcomes o
        JOIN paper_positions pp ON pp.id = o.position_id
        WHERE finalized_at >= $1 AND finalized_at < $2 AND pp.accounting_version >= 2
        GROUP BY horizon
        ORDER BY horizon
        "#,
        since,
        until,
    )
    .fetch_all(pool)
    .await
    .wrap_err_with(|| "Summarising outcomes")?;

    Ok(rows)
}
