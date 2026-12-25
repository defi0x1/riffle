use chrono::{DateTime, Utc};
use eyre::WrapErr;
use rust_decimal::Decimal;
use sqlx::PgPool;

use crate::types::tier;

/// Mints of known pools whose account has never been read, or was last read before
/// `stale_before`. Watched pools come first, then mints never read at all.
pub async fn mints_to_refresh(
    pool: &PgPool,
    stale_before: DateTime<Utc>,
    limit: i64,
) -> eyre::Result<Vec<String>> {
    sqlx::query_scalar!(
        r#"
        SELECT m.mint AS "mint!"
        FROM (
            SELECT token_x AS mint, tier FROM pools
            UNION ALL
            SELECT token_y AS mint, tier FROM pools
        ) m
        LEFT JOIN tokens t ON t.mint = m.mint
        WHERE t.mint IS NULL OR t.updated_at < $1
        GROUP BY m.mint, t.updated_at
        ORDER BY bool_or(m.tier = $2) DESC, t.updated_at ASC NULLS FIRST
        LIMIT $3
        "#,
        stale_before,
        tier::WATCHED,
        limit,
    )
    .fetch_all(pool)
    .await
    .wrap_err_with(|| "Selecting mints to refresh")
}

/// Mints of watched pools whose largest holders were never looked up, or not since
/// `stale_before`. `skip` leaves out quote tokens, whose holders the risk gate never judges.
pub async fn holders_to_refresh(
    pool: &PgPool,
    stale_before: DateTime<Utc>,
    skip: &[String],
    limit: i64,
) -> eyre::Result<Vec<String>> {
    sqlx::query_scalar!(
        r#"
        SELECT t.mint
        FROM tokens t
        WHERE (t.holders_checked_at IS NULL OR t.holders_checked_at < $1)
          AND t.mint <> ALL($2)
          AND EXISTS (
              SELECT 1 FROM pools p
              WHERE p.tier = $3 AND (p.token_x = t.mint OR p.token_y = t.mint)
          )
        ORDER BY t.holders_checked_at ASC NULLS FIRST
        LIMIT $4
        "#,
        stale_before,
        skip,
        tier::WATCHED,
        limit,
    )
    .fetch_all(pool)
    .await
    .wrap_err_with(|| "Selecting mints whose holders to refresh")
}

#[derive(Clone, Copy, Debug)]
pub struct PairPrice {
    pub x_decimals: i16,
    pub y_decimals: i16,
    pub x_price_usd: f64,
    pub y_price_usd: f64,
}

/// Decimals and USD prices for both sides of every watched pool. A pool with either price
/// missing or older than `fresh_after` is left out: no valuation beats a stale one.
pub async fn watched_pair_prices(
    pool: &PgPool,
    fresh_after: DateTime<Utc>,
) -> eyre::Result<Vec<(String, PairPrice)>> {
    let rows = sqlx::query!(
        r#"
        SELECT
            p.pool_address,
            tx.decimals AS x_decimals, ty.decimals AS y_decimals,
            tx.price_usd AS "x_price_usd!", ty.price_usd AS "y_price_usd!"
        FROM pools p
        JOIN tokens tx ON tx.mint = p.token_x
        JOIN tokens ty ON ty.mint = p.token_y
        WHERE p.tier = $1
          AND tx.price_usd IS NOT NULL AND tx.price_updated_at >= $2
          AND ty.price_usd IS NOT NULL AND ty.price_updated_at >= $2
        "#,
        tier::WATCHED,
        fresh_after,
    )
    .fetch_all(pool)
    .await
    .wrap_err_with(|| "Querying watched pair prices")?;

    Ok(rows
        .into_iter()
        .map(|r| {
            (
                r.pool_address,
                PairPrice {
                    x_decimals: r.x_decimals,
                    y_decimals: r.y_decimals,
                    x_price_usd: r.x_price_usd,
                    y_price_usd: r.y_price_usd,
                },
            )
        })
        .collect())
}

#[derive(Clone, Debug)]
pub struct PoolFlow {
    pub pool_address: String,
    pub tvl_usd: Option<Decimal>,
    pub volume_30m_usd: Option<Decimal>,
    pub fees_30m_usd: Option<Decimal>,
    pub protocol_fees_30m_usd: Option<Decimal>,
}

/// The newest flow snapshot per pool in `[since, until)`.
pub async fn latest_pool_flow(
    pool: &PgPool,
    pool_addresses: &[String],
    since: DateTime<Utc>,
    until: DateTime<Utc>,
) -> eyre::Result<Vec<PoolFlow>> {
    sqlx::query_as!(
        PoolFlow,
        r#"
        SELECT DISTINCT ON (pool_address)
            pool_address, tvl_usd, volume_30m_usd, fees_30m_usd, protocol_fees_30m_usd
        FROM pool_flow_snapshots
        WHERE pool_address = ANY($1) AND ts >= $2 AND ts < $3
        ORDER BY pool_address, ts DESC
        "#,
        pool_addresses,
        since,
        until,
    )
    .fetch_all(pool)
    .await
    .wrap_err_with(|| "Querying latest pool flow")
}
