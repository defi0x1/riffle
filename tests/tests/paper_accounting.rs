//! A paper position's lifecycle after its last outcome, against a real database.

use chrono::{DateTime, Duration, Utc};
use integration::require_database;
use sqlx::PgPool;
use storage::queries::{open_paper_positions, outcomes_summary};
use storage::types::venue;
use storage::write::{
    NewOutcome, NewPaperPosition, close_finished_paper_positions, open_paper_position,
    upsert_outcome,
};
use uuid::Uuid;

fn at(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

async fn open(pool: &PgPool, address: &str, opened_at: DateTime<Utc>) -> Uuid {
    let id = Uuid::new_v4();
    open_paper_position(
        pool,
        &NewPaperPosition {
            id,
            signal_id: None,
            pool_address: address.to_string(),
            venue: venue::BIN_AMM,
            opened_at,
            regime: Some("V1".to_string()),
            entry_price: Some(1.0),
            entry_active_bin: Some(0),
            lower_bin: Some(-10),
            upper_bin: Some(10),
            shape: Some("spot".to_string()),
            size_usd: Some(1_000.into()),
            size_per_bin: None,
            predicted: None,
        },
    )
    .await
    .unwrap();
    id
}

async fn finalise(pool: &PgPool, id: Uuid, horizon: &str, at: DateTime<Utc>) {
    finalise_with(pool, id, horizon, at, 0, 0, Some(true)).await;
}

async fn finalise_with(
    pool: &PgPool,
    id: Uuid,
    horizon: &str,
    at: DateTime<Utc>,
    fees: i64,
    loss: i64,
    hit: Option<bool>,
) {
    upsert_outcome(
        pool,
        &NewOutcome {
            position_id: id,
            horizon: horizon.to_string(),
            venue: venue::BIN_AMM,
            finalized_at: at,
            fees_real: Some(fees.into()),
            fees_predicted: None,
            lvr_real: Some(loss.into()),
            r_real: None,
            r_predicted: None,
            time_in_range: None,
            hit,
        },
    )
    .await
    .unwrap();
}

async fn is_open(pool: &PgPool, id: Uuid) -> bool {
    open_paper_positions(pool)
        .await
        .unwrap()
        .iter()
        .any(|p| p.id == id)
}

#[tokio::test]
async fn test_position_closes_only_after_its_last_outcome() {
    let pool = require_database!();
    let address = "paper_close_after_last_outcome";
    integration::reset_pool_fixture(&pool, address).await;
    integration::ensure_pool(&pool, address).await;
    let opened = at("2026-09-01T00:00:00Z");
    let id = open(&pool, address, opened).await;

    let marked = open_paper_positions(&pool).await.unwrap();
    let marked = marked.iter().find(|p| p.id == id).unwrap();
    assert_eq!(marked.protocol_share_bps, 500);

    finalise(&pool, id, "24h", opened + Duration::hours(24)).await;
    close_finished_paper_positions(&pool, "72h", opened + Duration::hours(25))
        .await
        .unwrap();
    assert!(is_open(&pool, id).await, "72h outcome is still to come");

    finalise(&pool, id, "72h", opened + Duration::hours(72)).await;
    close_finished_paper_positions(&pool, "72h", opened + Duration::hours(73))
        .await
        .unwrap();
    assert!(!is_open(&pool, id).await);
}

#[tokio::test]
async fn test_summary_ignores_results_from_the_old_accounting() {
    let pool = require_database!();
    let address = "paper_old_accounting";
    integration::reset_pool_fixture(&pool, address).await;
    integration::ensure_pool(&pool, address).await;
    // A window no other test finalises in.
    let opened = at("2020-01-01T00:00:00Z");
    let old = open(&pool, address, opened).await;
    let new = open(&pool, address, opened).await;
    sqlx::query("UPDATE paper_positions SET accounting_version = 1 WHERE id = $1")
        .bind(old)
        .execute(&pool)
        .await
        .unwrap();
    for id in [old, new] {
        finalise(&pool, id, "24h", opened + Duration::hours(24)).await;
    }

    let summary = outcomes_summary(&pool, opened, opened + Duration::days(2))
        .await
        .unwrap();
    assert_eq!(summary.len(), 1);
    assert_eq!(summary[0].count, 1);
}

#[tokio::test]
async fn test_summary_totals_losers_and_leaves_unscored_out_of_the_rate() {
    let pool = require_database!();
    let address = "paper_track_record";
    integration::reset_pool_fixture(&pool, address).await;
    integration::ensure_pool(&pool, address).await;
    // A window no other test finalises in.
    let opened = at("2019-01-01T00:00:00Z");
    for (fees, loss, hit) in [(30, 10, Some(true)), (5, 45, Some(false)), (0, 0, None)] {
        let id = open(&pool, address, opened).await;
        finalise_with(
            &pool,
            id,
            "24h",
            opened + Duration::hours(24),
            fees,
            loss,
            hit,
        )
        .await;
    }

    let summary = outcomes_summary(&pool, opened, opened + Duration::days(2))
        .await
        .unwrap();
    let day = &summary[0];
    assert_eq!((day.count, day.scored, day.hits), (3, 2, 1));
    assert_eq!(day.hit_rate, Some(0.5));
    assert_eq!(day.fees_usd, Some(35.into()));
    assert_eq!(day.loss_usd, Some(55.into()));
    assert_eq!(day.size_usd, Some(3_000.into()));
}
