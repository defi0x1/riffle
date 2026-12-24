//! Which alerts are due, against a real database.

use chrono::{DateTime, Duration, Utc};
use integration::require_database;
use sqlx::PgPool;
use storage::queries::{pending_signal_alerts, position_ranges};
use storage::types::{tier, venue};
use storage::write::{
    NewSignal, demote_pools, insert_signal, mute_pool, promote_pools, rearm_alerts,
    record_sent_alerts,
};
use uuid::Uuid;

async fn fresh_pool(pool: &PgPool, address: &str) {
    sqlx::query("DELETE FROM positions WHERE pool_address = $1")
        .bind(address)
        .execute(pool)
        .await
        .unwrap();
    integration::reset_pool_fixture(pool, address).await;
    integration::ensure_pool(pool, address).await;
}

async fn signal(pool: &PgPool, address: &str, timeframe: &str, kind: &str, ts: DateTime<Utc>) {
    insert_signal(
        pool,
        &NewSignal {
            id: Uuid::new_v4(),
            ts,
            pool_address: address.to_string(),
            venue: venue::BIN_AMM,
            timeframe: timeframe.to_string(),
            kind: kind.to_string(),
            regime: Some("V1".to_string()),
            numbers: Some(serde_json::json!({ "r_org": 1.5 })),
            config_hash: "test".to_string(),
            expires_at: None,
        },
    )
    .await
    .unwrap();
}

/// (kind, key) of every alert due for `address`.
async fn due(pool: &PgPool, chat: i64, address: &str) -> Vec<(String, String)> {
    pending_signal_alerts(pool, chat, Utc::now() - Duration::hours(1), 1_000)
        .await
        .unwrap()
        .into_iter()
        .filter(|a| a.pool_address == address)
        .map(|a| {
            assert_eq!(a.r_org, Some(1.5));
            (a.kind, a.key)
        })
        .collect()
}

#[tokio::test]
async fn test_new_pick_is_due_once_per_chat() {
    let pool = require_database!();
    let address = "alert_new_pick";
    let (chat, other) = (-880_001, -880_002);
    fresh_pool(&pool, address).await;
    let now = Utc::now();
    signal(&pool, address, "1h", "POTENTIAL", now).await;
    signal(&pool, address, "5m", "POTENTIAL", now).await;

    let alerts = due(&pool, chat, address).await;
    assert_eq!(alerts.len(), 1, "the 5m timeframe is not alerted on");

    record_sent_alerts(&pool, chat, &[alerts[0].1.clone()])
        .await
        .unwrap();
    assert!(due(&pool, chat, address).await.is_empty());
    assert_eq!(due(&pool, other, address).await.len(), 1);
}

#[tokio::test]
async fn test_a_repeated_or_stale_condition_is_not_news() {
    let pool = require_database!();
    let address = "alert_repeat";
    fresh_pool(&pool, address).await;
    let now = Utc::now();
    signal(&pool, address, "1h", "POTENTIAL", now - Duration::hours(2)).await;
    signal(&pool, address, "1h", "POTENTIAL", now).await;
    assert!(due(&pool, -880_003, address).await.is_empty());
}

#[tokio::test]
async fn test_degrading_is_news_only_after_a_pick() {
    let pool = require_database!();
    let (never, picked) = ("alert_never_picked", "alert_was_picked");
    let now = Utc::now();
    for address in [never, picked] {
        fresh_pool(&pool, address).await;
        signal(&pool, address, "1h", "DEGRADING", now).await;
    }
    signal(&pool, picked, "1h", "POTENTIAL", now - Duration::hours(5)).await;

    assert!(due(&pool, -880_004, never).await.is_empty());
    let alerts = due(&pool, -880_004, picked).await;
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].0, "DEGRADING");
}

#[tokio::test]
async fn test_muted_pool_is_silent_in_that_chat_only() {
    let pool = require_database!();
    let address = "alert_muted";
    fresh_pool(&pool, address).await;
    signal(&pool, address, "1h", "POTENTIAL", Utc::now()).await;
    mute_pool(&pool, address, -880_005, Utc::now() + Duration::hours(1))
        .await
        .unwrap();
    assert!(due(&pool, -880_005, address).await.is_empty());
    assert_eq!(due(&pool, -880_006, address).await.len(), 1);
}

async fn open_position(pool: &PgPool, address: &str, user: i64, opened_at: DateTime<Utc>) {
    sqlx::query(
        "INSERT INTO wallets (pubkey, telegram_user_id, registered_at) VALUES ($1, $2, now())
         ON CONFLICT DO NOTHING",
    )
    .bind(format!("{address}_wallet"))
    .bind(user)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO positions (id, position_address, wallet_address, pool_address, venue,
                                opened_at, lower_bin, upper_bin)
         VALUES ($1, $2, $3, $4, 0, $5, -10, 10)",
    )
    .bind(Uuid::new_v4())
    .bind(format!("{address}_position"))
    .bind(format!("{address}_wallet"))
    .bind(address)
    .bind(opened_at)
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn test_range_reports_when_the_position_left_and_only_to_its_owner() {
    let pool = require_database!();
    let address = "alert_range";
    let owner = 880_007;
    fresh_pool(&pool, address).await;
    let now = Utc::now();
    open_position(&pool, address, owner, now - Duration::hours(3)).await;
    for (minutes_ago, bin) in [(60, 0), (40, 12), (30, 10), (20, 11), (5, 15)] {
        sqlx::query(
            "INSERT INTO lb_pool_state (ts, pool_address, active_bin_id, volatility_accumulator,
                 volatility_reference, index_reference, last_update_timestamp, base_fee_bps,
                 dynamic_fee_bps)
             VALUES ($1, $2, $3, 0, 0, 0, 0, 0, 0)",
        )
        .bind(now - Duration::minutes(minutes_ago))
        .bind(address)
        .bind(bin)
        .execute(&pool)
        .await
        .unwrap();
    }

    let ranges = position_ranges(&pool, owner).await.unwrap();
    assert_eq!(ranges.len(), 1);
    let range = &ranges[0];
    assert!(!range.in_range && !range.alerted);
    assert_eq!(range.active_bin, 15);
    // Left at 40m, was back on the last bin at 30m, left again at 20m.
    assert_eq!((now - range.since).num_minutes(), 20);
    assert!(position_ranges(&pool, owner + 1).await.unwrap().is_empty());

    let key = [range.position_address.clone()];
    record_sent_alerts(&pool, owner, &key).await.unwrap();
    assert!(position_ranges(&pool, owner).await.unwrap()[0].alerted);
    rearm_alerts(&pool, owner, &key).await.unwrap();
    assert!(!position_ranges(&pool, owner).await.unwrap()[0].alerted);
}

#[tokio::test]
async fn test_a_users_open_position_keeps_its_pool_watched() {
    let pool = require_database!();
    let address = "alert_keeps_watched";
    fresh_pool(&pool, address).await;
    let watched = [address.to_string()];
    promote_pools(&pool, &watched, Utc::now()).await.unwrap();
    open_position(&pool, address, 880_008, Utc::now()).await;
    assert!(
        demote_pools(&pool, &watched, Utc::now())
            .await
            .unwrap()
            .is_empty()
    );

    sqlx::query("UPDATE positions SET closed_at = now() WHERE pool_address = $1")
        .bind(address)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        demote_pools(&pool, &watched, Utc::now()).await.unwrap(),
        watched
    );
    let tier_now: i16 = sqlx::query_scalar("SELECT tier FROM pools WHERE pool_address = $1")
        .bind(address)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(tier_now, tier::UNIVERSE);
}
