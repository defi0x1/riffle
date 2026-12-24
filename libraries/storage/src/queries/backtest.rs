use chrono::{DateTime, Utc};
use eyre::WrapErr;
use sqlx::PgPool;

/// One hourly ranking a position could have been opened on.
#[derive(Clone, Debug)]
pub struct BacktestEntry {
    pub pool_address: String,
    pub bucket_start: DateTime<Utc>,
    pub regime: String,
    pub r_org: f64,
    pub sigma_d: f64,
    pub bin_step: i16,
    pub protocol_share_bps: i32,
}

// Quality A only, like the live paper positions: a screening estimate never opens one.
pub async fn backtest_entries(
    pool: &PgPool,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> eyre::Result<Vec<BacktestEntry>> {
    let rows = sqlx::query_as!(
        BacktestEntry,
        r#"
        SELECT i.pool_address, i.bucket_start, i.regime AS "regime!", i.r_org AS "r_org!",
               i.sigma_d AS "sigma_d!", d.bin_step, p.protocol_share_bps
        FROM indicators_1h i
        JOIN pools p ON p.pool_address = i.pool_address
        JOIN lb_pool_params d ON d.pool_address = i.pool_address
        WHERE i.bucket_start >= $1 AND i.bucket_start < $2
          AND i.quality = 'A' AND i.regime IS NOT NULL AND i.r_org IS NOT NULL
          AND i.sigma_d > 0
        ORDER BY i.pool_address, i.bucket_start
        "#,
        from,
        to,
    )
    .fetch_all(pool)
    .await
    .wrap_err_with(|| "Querying backtest entries")?;

    Ok(rows)
}

/// What one 5-minute bucket did to a position. Liquidity is its trailing
/// 60-minute median.
#[derive(Clone, Debug)]
pub struct BacktestBucket {
    pub bucket_start: DateTime<Utc>,
    pub price: f64,
    pub active_bin: i32,
    pub trade_fee_usd: f64,
    pub active_bin_liquidity: f64,
}

// Buckets with no price, bin or measured liquidity are left out, so the caller sees them as
// gaps. No trades in a bucket means no fees, which is a real zero.
pub async fn backtest_buckets(
    pool: &PgPool,
    pool_address: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> eyre::Result<Vec<BacktestBucket>> {
    let rows = sqlx::query_as!(
        BacktestBucket,
        r#"
        SELECT bucket_start, price_close AS "price!", active_bin_close AS "active_bin!",
               coalesce(trade_fee_usd, 0)::double precision AS "trade_fee_usd!",
               active_tvl_median::double precision AS "active_bin_liquidity!"
        FROM pool_metrics_5m
        WHERE pool_address = $1 AND bucket_start >= $2 AND bucket_start < $3
          AND price_close > 0 AND active_bin_close IS NOT NULL AND active_tvl_median > 0
        ORDER BY bucket_start
        "#,
        pool_address,
        from,
        to,
    )
    .fetch_all(pool)
    .await
    .wrap_err_with(|| format!("Querying backtest buckets for {pool_address}"))?;

    Ok(rows)
}
