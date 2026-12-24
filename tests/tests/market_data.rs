// The question the product answers is "which pools are worth providing liquidity to", and it is
// answered from data no swap stream supplies: prices, volume and TVL from the market-data API.
// This drives four days of that data through the production rollup and scorer for unwatched
// pools, and checks what comes out of the ranking query users see.

use chrono::{DateTime, Duration, DurationRound, Utc};
use clap::Parser;
use integration::{USDC, database_url, fresh_scratch_database, sample_pool};
use rust_decimal::Decimal;
use scorer::config::Args;
use scorer::indicators::IndicatorsWorker;
use scorer::rollup::fetch_and_build;
use sqlx::PgPool;
use storage::queries::{scoring_universe, top_pools};
use storage::types::{Timeframe, venue};
use storage::write::{
    NewMint, NewPoolFlowSnapshot, NewPoolMetrics10mBucket, NewPoolSnapshot,
    insert_pool_flow_snapshots, insert_pool_state, upsert_lb_pool, upsert_mint,
    upsert_pool_metrics_10m,
};

const DAYS: i64 = 4;
const CLEAN: &str = "pool_market_clean";
const MINTABLE: &str = "pool_market_mintable";
const UNREAD: &str = "pool_market_unread";

async fn create_pool(pool: &PgPool, address: &str, base_mint: &str, created_at: DateTime<Utc>) {
    let (mut shared, params) = sample_pool(address);
    shared.token_x = base_mint.to_string();
    shared.token_y = USDC.to_string();
    shared.created_at = created_at;
    shared.first_liquidity_at = Some(created_at);
    upsert_lb_pool(pool, &shared, &params).await.unwrap();
}

async fn read_mint(pool: &PgPool, mint: &str, mint_authority: Option<&str>) {
    let row = NewMint {
        mint: mint.to_string(),
        decimals: 6,
        mint_authority: mint_authority.map(str::to_string),
        freeze_authority: None,
        token_program: "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA".to_string(),
        extensions: serde_json::json!({
            "permanent_delegate": false, "transfer_hook": false, "transfer_fee_bps": 0,
        }),
        supply: Decimal::from(1_000_000),
        updated_at: Utc::now(),
    };
    upsert_mint(pool, &row).await.unwrap();
}

#[tokio::test]
async fn test_market_data_ranks_a_clean_pool_and_never_one_with_an_unsafe_or_unread_mint() {
    let Some(url) = database_url() else {
        eprintln!("skipping: DATABASE_URL is not set");
        return;
    };
    let pool = fresh_scratch_database(&url, "integration_market_data_scratch").await;
    storage::run_migrations(&pool).await.unwrap();

    let end = Utc::now().duration_trunc(Duration::minutes(10)).unwrap();
    let start = end - Duration::days(DAYS);
    let addresses = [CLEAN, MINTABLE, UNREAD].map(str::to_string);
    for (address, mint) in [
        (CLEAN, "mint_clean"),
        (MINTABLE, "mint_mintable"),
        (UNREAD, "mint_unread"),
    ] {
        create_pool(&pool, address, mint, start - Duration::days(60)).await;
    }
    read_mint(&pool, "mint_clean", None).await;
    read_mint(&pool, "mint_mintable", Some("someone")).await;

    // One discovery sweep per 10-minute bucket. Each pool trades 25k USD per half hour on 1M
    // of TVL, and its price wanders by about half a percent per sample.
    let buckets: Vec<DateTime<Utc>> = (0..DAYS * 144)
        .map(|i| start + Duration::minutes(10 * i))
        .collect();
    let mut flows = Vec::new();
    let mut snapshots = Vec::new();
    for (i, bucket) in buckets.iter().enumerate() {
        let ts = *bucket + Duration::minutes(4);
        let price = 1.0 + 0.005 * (i as f64 * 1.7).sin();
        for address in &addresses {
            flows.push(NewPoolFlowSnapshot {
                pool_address: address.clone(),
                ts,
                tvl_usd: Some(Decimal::from(1_000_000)),
                volume_30m_usd: Some(Decimal::from(25_000)),
                fees_30m_usd: Some(Decimal::from(75)),
                protocol_fees_30m_usd: Some(Decimal::from(4)),
            });
            snapshots.push(NewPoolSnapshot {
                pool_address: address.clone(),
                ts,
                slot: i as i64,
                price,
                reserve_x_raw: None,
                reserve_y_raw: None,
                tvl_usd: Some(Decimal::from(1_000_000)),
                active_tvl_usd: None,
                total_fee_bps: Decimal::from(30),
            });
        }
    }
    insert_pool_flow_snapshots(&pool, &flows).await.unwrap();
    insert_pool_state(&pool, &snapshots, &[]).await.unwrap();

    for bucket in &buckets {
        let rows = fetch_and_build(&pool, &addresses, *bucket, *bucket + Duration::minutes(10))
            .await
            .unwrap();
        assert_eq!(rows.len(), addresses.len());
        let rows: Vec<NewPoolMetrics10mBucket> = rows
            .into_iter()
            .map(|bucket| NewPoolMetrics10mBucket {
                bucket,
                native_resolution: true,
            })
            .collect();
        upsert_pool_metrics_10m(&pool, &rows).await.unwrap();
    }

    // 48 half-hour windows of 25k: scaled buckets must add back up to the real daily volume.
    let daily: Decimal = sqlx::query_scalar(
        "SELECT sum(volume_usd) FROM pool_metrics_10m WHERE pool_address = $1 AND bucket_start >= $2",
    )
    .bind(CLEAN)
    .bind(end - Duration::days(1))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(daily.round(), Decimal::from(1_200_000));

    let args = Args::parse_from(["scorer", "--database-url", &url]);
    let worker = IndicatorsWorker::new(
        pool.clone(),
        std::time::Duration::from_secs(60),
        args.engine,
        args.pipeline_defaults,
    );
    let universe = scoring_universe(&pool, venue::BIN_AMM).await.unwrap();
    for hour in (0..=DAYS * 24).step_by(4) {
        let now = start + Duration::hours(hour) + Duration::minutes(1);
        for pool_meta in &universe {
            worker
                .evaluate_pool(pool_meta, Timeframe::M10, now)
                .await
                .unwrap();
        }
    }

    let ranked = top_pools(&pool, venue::BIN_AMM, Timeframe::M10, 10)
        .await
        .unwrap();
    let score = |address: &str| {
        ranked
            .iter()
            .find(|r| r.pool_address == address)
            .and_then(|r| r.r_org)
    };
    assert_eq!(ranked[0].pool_address, CLEAN);
    let clean = score(CLEAN).expect("the clean pool must get a score");
    assert!(clean.is_finite() && clean > 0.0, "r_org = {clean}");
    assert_eq!(
        score(MINTABLE),
        None,
        "a live mint authority is never scored"
    );
    assert_eq!(score(UNREAD), None, "an unread mint is never scored");
    pool.close().await;
}
