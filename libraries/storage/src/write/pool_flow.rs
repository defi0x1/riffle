use chrono::{DateTime, Utc};
use eyre::WrapErr;
use rust_decimal::Decimal;
use sqlx::PgPool;

#[derive(Clone, Debug)]
pub struct NewPoolFlowSnapshot {
    pub pool_address: String,
    pub ts: DateTime<Utc>,
    pub tvl_usd: Option<Decimal>,
    pub volume_30m_usd: Option<Decimal>,
    pub fees_30m_usd: Option<Decimal>,
    pub protocol_fees_30m_usd: Option<Decimal>,
}

pub async fn insert_pool_flow_snapshots(
    pool: &PgPool,
    rows: &[NewPoolFlowSnapshot],
) -> eyre::Result<u64> {
    if rows.is_empty() {
        return Ok(0);
    }

    let pool_address: Vec<&str> = rows.iter().map(|r| r.pool_address.as_str()).collect();
    let ts: Vec<DateTime<Utc>> = rows.iter().map(|r| r.ts).collect();
    let tvl_usd: Vec<Option<Decimal>> = rows.iter().map(|r| r.tvl_usd).collect();
    let volume: Vec<Option<Decimal>> = rows.iter().map(|r| r.volume_30m_usd).collect();
    let fees: Vec<Option<Decimal>> = rows.iter().map(|r| r.fees_30m_usd).collect();
    let protocol_fees: Vec<Option<Decimal>> =
        rows.iter().map(|r| r.protocol_fees_30m_usd).collect();

    let result = sqlx::query!(
        r#"
        INSERT INTO pool_flow_snapshots (
            pool_address, ts, tvl_usd, volume_30m_usd, fees_30m_usd, protocol_fees_30m_usd
        )
        SELECT * FROM UNNEST(
            $1::text[], $2::timestamptz[], $3::numeric[], $4::numeric[], $5::numeric[],
            $6::numeric[]
        )
        ON CONFLICT (pool_address, ts) DO NOTHING
        "#,
        &pool_address as &[&str],
        &ts,
        &tvl_usd as &[Option<Decimal>],
        &volume as &[Option<Decimal>],
        &fees as &[Option<Decimal>],
        &protocol_fees as &[Option<Decimal>],
    )
    .execute(pool)
    .await
    .wrap_err_with(|| format!("Inserting {} pool flow snapshots", rows.len()))?;

    Ok(result.rows_affected())
}
