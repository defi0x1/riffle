//! Pushes what nobody asked for yet: a pool that starts or stops qualifying, and a position
//! that left its range. Decides nothing about pools -- those alerts are `signals` rows the
//! scorer already wrote.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use eyre::WrapErr;
use sqlx::PgPool;
use storage::queries::{PositionRange, pending_signal_alerts, position_ranges};
use storage::write::{rearm_alerts, record_sent_alerts};
use teloxide::Bot;
use teloxide::types::ChatId;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use crate::handlers::DispatchOutcome;
use crate::render;
use crate::worker::send;

const INTERVAL: Duration = Duration::from_secs(60);
/// After downtime, anything older than this is no longer worth waking someone for.
const MAX_AGE_HOURS: i64 = 1;
const MAX_SIGNALS_PER_MESSAGE: i64 = 10;
/// How long a position must stay on one side of its range edge, so price sitting on the edge
/// does not send an alert per crossing.
const SETTLE_MINUTES: i64 = 15;

pub async fn run(
    bot: Bot,
    pool: PgPool,
    chats: Vec<i64>,
    last_sent: Arc<AsyncMutex<HashMap<ChatId, Instant>>>,
    ct: CancellationToken,
) {
    common::tick_loop(ct, INTERVAL, || async {
        for &chat in &chats {
            // One chat that blocked the bot must not silence the others.
            if let Err(e) = alert_chat(&bot, &pool, chat, &last_sent).await {
                tracing::warn!(error = ?e, chat, "Sending alerts failed, retrying next tick");
            }
        }
        Ok(())
    })
    .await;
}

async fn alert_chat(
    bot: &Bot,
    pool: &PgPool,
    chat: i64,
    last_sent: &AsyncMutex<HashMap<ChatId, Instant>>,
) -> eyre::Result<()> {
    let now = Utc::now();
    let since = now - chrono::Duration::hours(MAX_AGE_HOURS);
    let signals = pending_signal_alerts(pool, chat, since, MAX_SIGNALS_PER_MESSAGE).await?;
    if !signals.is_empty() {
        let body = render::render_signal_alerts(&signals);
        send(bot, ChatId(chat), DispatchOutcome::text(body), last_sent).await?;
        // Recorded after sending: a crash in between repeats an alert, which beats losing one.
        let keys: Vec<String> = signals.into_iter().map(|s| s.key).collect();
        record_sent_alerts(pool, chat, &keys).await?;
    }

    let ranges = position_ranges(pool, chat)
        .await
        .wrap_err_with(|| "Loading position ranges")?;
    let (left, returned) = range_changes(ranges, now);
    if !left.is_empty() {
        let body = render::render_range_alerts(&left);
        send(bot, ChatId(chat), DispatchOutcome::text(body), last_sent).await?;
        let keys: Vec<String> = left.into_iter().map(|p| p.position_address).collect();
        record_sent_alerts(pool, chat, &keys).await?;
    }
    if !returned.is_empty() {
        rearm_alerts(pool, chat, &returned).await?;
    }
    Ok(())
}

/// Positions to alert on, and the addresses of alerted ones that have settled back in range.
fn range_changes(
    ranges: Vec<PositionRange>,
    now: DateTime<Utc>,
) -> (Vec<PositionRange>, Vec<String>) {
    let settled = now - chrono::Duration::minutes(SETTLE_MINUTES);
    let (mut left, mut returned) = (Vec::new(), Vec::new());
    for range in ranges.into_iter().filter(|r| r.since <= settled) {
        match (range.in_range, range.alerted) {
            (false, false) => left.push(range),
            (true, true) => returned.push(range.position_address),
            _ => {}
        }
    }
    (left, returned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(in_range: bool, minutes: i64, alerted: bool, now: DateTime<Utc>) -> PositionRange {
        PositionRange {
            position_address: "position".to_string(),
            pool_address: "pool".to_string(),
            token_x: "SOL".to_string(),
            token_y: "USDC".to_string(),
            lower_bin: -10,
            upper_bin: 10,
            active_bin: 0,
            in_range,
            since: now - chrono::Duration::minutes(minutes),
            alerted,
        }
    }

    #[test]
    fn test_alerts_once_a_position_has_settled_outside() {
        let now = Utc::now();
        assert_eq!(
            range_changes(vec![range(false, 20, false, now)], now)
                .0
                .len(),
            1
        );
        assert!(
            range_changes(vec![range(false, 5, false, now)], now)
                .0
                .is_empty()
        );
        assert!(
            range_changes(vec![range(false, 20, true, now)], now)
                .0
                .is_empty()
        );
    }

    #[test]
    fn test_rearms_only_after_settling_back_inside() {
        let now = Utc::now();
        assert_eq!(
            range_changes(vec![range(true, 20, true, now)], now).1,
            ["position"]
        );
        assert!(
            range_changes(vec![range(true, 5, true, now)], now)
                .1
                .is_empty()
        );
        assert!(
            range_changes(vec![range(true, 20, false, now)], now)
                .1
                .is_empty()
        );
    }
}
