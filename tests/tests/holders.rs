//! Which mints get a holder lookup, and what a lookup leaves behind, against a real database.

use chrono::{DateTime, Duration, Utc};
use integration::{USDC, require_database, sample_pool};
use rust_decimal::Decimal;
use sqlx::PgPool;
use storage::queries::holders_to_refresh;
use storage::types::tier;
use storage::write::{NewMint, record_holder_check, upsert_lb_pool, upsert_mint};

async fn add_pool(pool: &PgPool, address: &str, mint: &str, watched: bool) {
    integration::reset_pool_fixture(pool, address).await;
    let (mut shared, params) = sample_pool(address);
    shared.token_x = mint.to_string();
    shared.token_y = USDC.to_string();
    upsert_lb_pool(pool, &shared, &params).await.unwrap();
    let tier = if watched {
        tier::WATCHED
    } else {
        tier::UNIVERSE
    };
    sqlx::query("UPDATE pools SET tier = $2 WHERE pool_address = $1")
        .bind(address)
        .bind(tier)
        .execute(pool)
        .await
        .unwrap();
    for m in [mint, USDC] {
        read_mint(pool, m).await;
    }
    sqlx::query("UPDATE tokens SET holders_checked_at = NULL, top1_share = NULL, top10_share = NULL WHERE mint = $1")
        .bind(mint)
        .execute(pool)
        .await
        .unwrap();
}

async fn read_mint(pool: &PgPool, mint: &str) {
    upsert_mint(
        pool,
        &NewMint {
            mint: mint.to_string(),
            decimals: 6,
            mint_authority: None,
            freeze_authority: None,
            token_program: "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA".to_string(),
            extensions: serde_json::json!({}),
            supply: Decimal::from(1_000_000),
            updated_at: Utc::now(),
        },
    )
    .await
    .unwrap();
}

async fn is_due(pool: &PgPool, mint: &str, stale_before: DateTime<Utc>) -> bool {
    holders_to_refresh(pool, stale_before, &[USDC.to_string()], 10_000)
        .await
        .unwrap()
        .iter()
        .any(|m| m == mint)
}

async fn shares(pool: &PgPool, mint: &str) -> (Option<f64>, Option<f64>) {
    sqlx::query_as("SELECT top1_share, top10_share FROM tokens WHERE mint = $1")
        .bind(mint)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn test_only_watched_non_quote_mints_are_due() {
    let pool = require_database!();
    add_pool(&pool, "HoldersWatched", "holders_mint_watched", true).await;
    add_pool(&pool, "HoldersUniverse", "holders_mint_universe", false).await;
    let stale_before = Utc::now() - Duration::hours(6);

    assert!(is_due(&pool, "holders_mint_watched", stale_before).await);
    assert!(!is_due(&pool, "holders_mint_universe", stale_before).await);
    assert!(!is_due(&pool, USDC, stale_before).await);
}

#[tokio::test]
async fn test_a_failed_lookup_waits_its_turn_and_keeps_the_last_shares() {
    let pool = require_database!();
    let mint = "holders_mint_lookup";
    add_pool(&pool, "HoldersLookup", mint, true).await;
    let now = Utc::now();
    let stale_before = now - Duration::hours(6);

    record_holder_check(&pool, mint, None, now).await.unwrap();
    assert_eq!(shares(&pool, mint).await, (None, None), "not measured");
    assert!(!is_due(&pool, mint, stale_before).await);

    record_holder_check(&pool, mint, Some((0.2, 0.4)), now)
        .await
        .unwrap();
    record_holder_check(&pool, mint, None, now + Duration::hours(1))
        .await
        .unwrap();
    // Re-reading the mint account must not wipe them either.
    read_mint(&pool, mint).await;
    assert_eq!(shares(&pool, mint).await, (Some(0.2), Some(0.4)));
    assert!(is_due(&pool, mint, now + Duration::hours(2)).await);
}
