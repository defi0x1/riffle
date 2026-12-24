//! The backtest over stored history, against a real database.

use chrono::{DateTime, Duration, Utc};
use clap::Parser;
use engine::ranking::RankingConfig;
use integration::require_database;
use sqlx::PgPool;

/// `days` of hourly quality `quality` rankings at `r_org`, over a flat price that earns fees.
async fn seed(pool: &PgPool, address: &str, quality: &str, from: DateTime<Utc>, days: i32) {
    integration::reset_pool_fixture(pool, address).await;
    integration::ensure_pool(pool, address).await;
    sqlx::query(
        "INSERT INTO indicators_1h (pool_address, venue, bucket_start, quality, regime, r_org, sigma_d)
         SELECT $1, 0, t, $2, 'V1', 2.0, 0.02
         FROM generate_series($3, $3 + make_interval(days => $4) - interval '1 hour', interval '1 hour') t",
    )
    .bind(address)
    .bind(quality)
    .bind(from)
    .bind(days)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO pool_metrics_5m (pool_address, bucket_start, price_close, active_bin_close,
                                      trade_fee_usd, active_tvl_median)
         SELECT $1, t, 100, 0, 10, 1000
         FROM generate_series($2, $2 + make_interval(days => $3) - interval '5 minutes', interval '5 minutes') t",
    )
    .bind(address)
    .bind(from)
    .bind(days)
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn test_replays_measured_pools_in_both_periods() {
    let pool = require_database!();
    // A year no other fixture uses: the backtest reads every pool in its window.
    let from: DateTime<Utc> = "2024-03-01T00:00:00Z".parse().unwrap();
    let (measured, estimated) = ("BacktestMeasured", "BacktestEstimated");
    seed(&pool, measured, "A", from, 20).await;
    seed(&pool, estimated, "B", from, 20).await;

    let cfg = RankingConfig::parse_from(["test"]);
    let (split, to) = (from + Duration::days(14), from + Duration::days(20));
    let rows = scorer::backtest::run(&pool, &cfg, from, split, to)
        .await
        .unwrap();

    // r_min for V1 is 2.0. Three-day positions back to back, the first opening an hour in:
    // four end within 14 days. The later period opens on its first hour and fits two.
    let at = |scale: f64| rows.iter().find(|r| r.scale == scale).unwrap();
    assert_eq!(
        at(1.0).chosen_on.positions,
        4,
        "the estimated pool is left out"
    );
    assert_eq!(at(1.0).checked_on.positions, 2);
    assert_eq!(at(1.0).chosen_on.skipped, 0);
    assert_eq!(at(1.0).chosen_on.loss_usd, 0.0);
    assert!(at(1.0).chosen_on.fees_usd > 0.0);
    assert_eq!(at(1.25).chosen_on.positions, 0, "2.0 is under 2.5");

    integration::reset_pool_fixture(&pool, measured).await;
    integration::reset_pool_fixture(&pool, estimated).await;
}
