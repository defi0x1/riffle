use chrono::{DateTime, Utc};
use eyre::WrapErr;
use sqlx::PgPool;

#[derive(Clone, Debug)]
pub struct SignalAlert {
    pub key: String,
    pub pool_address: String,
    pub token_x: String,
    pub token_y: String,
    pub kind: String,
    pub r_org: Option<f64>,
}

// Only the 1h timeframe: it is what opens paper positions, so an alert and the track record are
// about the same picks. The scorer repeats a persistent condition every cooldown, so a kind
// already seen in the last three hours is not news, and a pool that degrades is only news if it
// was recently called potential.
pub async fn pending_signal_alerts(
    pool: &PgPool,
    chat_id: i64,
    since: DateTime<Utc>,
    limit: i64,
) -> eyre::Result<Vec<SignalAlert>> {
    let rows = sqlx::query_as!(
        SignalAlert,
        r#"
        SELECT s.id::text AS "key!", s.pool_address, p.token_x, p.token_y, s.kind,
               (s.numbers->>'r_org')::float8 AS r_org
        FROM signals s
        JOIN pools p ON p.pool_address = s.pool_address
        WHERE s.ts >= $2
          AND s.timeframe = '1h'
          AND s.kind IN ('POTENTIAL', 'DEGRADING')
          AND NOT p.is_blacklisted
          AND NOT EXISTS (
              SELECT 1 FROM signals prev
              WHERE prev.pool_address = s.pool_address AND prev.timeframe = s.timeframe
                AND prev.kind = s.kind
                AND prev.ts < s.ts AND prev.ts > s.ts - INTERVAL '3 hours'
          )
          AND (s.kind = 'POTENTIAL' OR EXISTS (
              SELECT 1 FROM signals prev
              WHERE prev.pool_address = s.pool_address AND prev.timeframe = s.timeframe
                AND prev.kind = 'POTENTIAL'
                AND prev.ts < s.ts AND prev.ts > s.ts - INTERVAL '24 hours'
          ))
          AND NOT EXISTS (
              SELECT 1 FROM muted_pools m
              WHERE m.pool_address = s.pool_address AND m.chat_id = $1 AND m.until > now()
          )
          AND NOT EXISTS (
              SELECT 1 FROM sent_alerts a WHERE a.chat_id = $1 AND a.alert_key = s.id::text
          )
        ORDER BY s.ts
        LIMIT $3
        "#,
        chat_id,
        since,
        limit,
    )
    .fetch_all(pool)
    .await
    .wrap_err_with(|| format!("Querying pending signal alerts for chat {chat_id}"))?;

    Ok(rows)
}

#[derive(Clone, Debug)]
pub struct PositionRange {
    pub position_address: String,
    pub pool_address: String,
    pub token_x: String,
    pub token_y: String,
    pub lower_bin: i32,
    pub upper_bin: i32,
    pub active_bin: i32,
    pub in_range: bool,
    /// When the position entered its current state, within the last day.
    pub since: DateTime<Utc>,
    pub alerted: bool,
}

// A user's private chat has the same id as the user, so `telegram_user_id` is also the chat a
// position's alerts go to: they are never posted in a group.
pub async fn position_ranges(
    pool: &PgPool,
    telegram_user_id: i64,
) -> eyre::Result<Vec<PositionRange>> {
    let rows = sqlx::query_as!(
        PositionRange,
        r#"
        WITH states AS (
            SELECT pos.position_address, s.ts, s.active_bin_id,
                   s.active_bin_id BETWEEN pos.lower_bin AND pos.upper_bin AS in_range
            FROM positions pos
            JOIN wallets w ON w.pubkey = pos.wallet_address
            JOIN lb_pool_state s ON s.pool_address = pos.pool_address
            WHERE pos.closed_at IS NULL AND w.revoked_at IS NULL AND w.telegram_user_id = $1
              AND s.ts > now() - INTERVAL '1 day' AND s.ts >= pos.opened_at
        ),
        latest AS (
            SELECT DISTINCT ON (position_address) position_address, active_bin_id, in_range
            FROM states
            ORDER BY position_address, ts DESC
        )
        SELECT
            pos.position_address, pos.pool_address, p.token_x, p.token_y,
            pos.lower_bin, pos.upper_bin,
            l.active_bin_id AS "active_bin!",
            l.in_range AS "in_range!",
            (
                SELECT min(s.ts) FROM states s
                WHERE s.position_address = l.position_address
                  AND s.ts > COALESCE((
                      SELECT max(o.ts) FROM states o
                      WHERE o.position_address = l.position_address AND o.in_range <> l.in_range
                  ), '-infinity')
            ) AS "since!",
            EXISTS (
                SELECT 1 FROM sent_alerts a
                WHERE a.chat_id = $1 AND a.alert_key = pos.position_address
            ) AS "alerted!"
        FROM latest l
        JOIN positions pos ON pos.position_address = l.position_address
        JOIN pools p ON p.pool_address = pos.pool_address
        ORDER BY pos.opened_at
        "#,
        telegram_user_id,
    )
    .fetch_all(pool)
    .await
    .wrap_err_with(|| "Querying position ranges")?;

    Ok(rows)
}
