use chrono::{DateTime, Utc};
use eyre::WrapErr;
use rust_decimal::Decimal;
use sqlx::{PgExecutor, PgPool};

#[derive(Clone, Debug)]
pub struct NewToken {
    pub mint: String,
    pub symbol: Option<String>,
    pub name: Option<String>,
    pub decimals: i16,
    pub mint_authority: Option<String>,
    pub freeze_authority: Option<String>,
    pub token_program: String,
    pub extensions: Option<serde_json::Value>,
    pub supply: Option<Decimal>,
    pub holder_count: Option<i32>,
    pub top10_share: Option<f64>,
    pub top1_share: Option<f64>,
    pub is_verified: Option<bool>,
    pub rugcheck_score: Option<i32>,
    pub rugcheck_flags: Option<serde_json::Value>,
    pub rugcheck_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

pub async fn upsert_token<'e, E: PgExecutor<'e>>(executor: E, row: &NewToken) -> eyre::Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO tokens (
            mint, symbol, name, decimals, mint_authority, freeze_authority, token_program,
            extensions, supply, holder_count, top10_share, top1_share, is_verified,
            rugcheck_score, rugcheck_flags, rugcheck_at, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)
        ON CONFLICT (mint) DO UPDATE SET
            symbol           = EXCLUDED.symbol,
            name             = EXCLUDED.name,
            decimals         = EXCLUDED.decimals,
            mint_authority   = EXCLUDED.mint_authority,
            freeze_authority = EXCLUDED.freeze_authority,
            token_program    = EXCLUDED.token_program,
            extensions       = EXCLUDED.extensions,
            supply           = EXCLUDED.supply,
            holder_count     = EXCLUDED.holder_count,
            top10_share      = EXCLUDED.top10_share,
            top1_share       = EXCLUDED.top1_share,
            is_verified      = EXCLUDED.is_verified,
            rugcheck_score   = EXCLUDED.rugcheck_score,
            rugcheck_flags   = EXCLUDED.rugcheck_flags,
            rugcheck_at      = EXCLUDED.rugcheck_at,
            updated_at       = EXCLUDED.updated_at
        "#,
        row.mint,
        row.symbol,
        row.name,
        row.decimals,
        row.mint_authority,
        row.freeze_authority,
        row.token_program,
        row.extensions,
        row.supply,
        row.holder_count,
        row.top10_share,
        row.top1_share,
        row.is_verified,
        row.rugcheck_score,
        row.rugcheck_flags,
        row.rugcheck_at,
        row.updated_at,
    )
    .execute(executor)
    .await
    .wrap_err_with(|| format!("Upserting token {}", row.mint))?;

    Ok(())
}

/// Records a holder lookup as `(top1, top10)`. A failed one (`None`) keeps the last known
/// shares and only moves the clock, so one mint that always fails cannot hold up the rest.
pub async fn record_holder_check(
    pool: &PgPool,
    mint: &str,
    shares: Option<(f64, f64)>,
    at: DateTime<Utc>,
) -> eyre::Result<()> {
    let (top1, top10) = shares.unzip();
    sqlx::query!(
        r#"
        UPDATE tokens
        SET top1_share = coalesce($2, top1_share),
            top10_share = coalesce($3, top10_share),
            holders_checked_at = $4
        WHERE mint = $1
        "#,
        mint,
        top1,
        top10,
        at,
    )
    .execute(pool)
    .await
    .wrap_err_with(|| format!("Recording the holder check of {mint}"))?;

    Ok(())
}

/// What a mint account itself says. Writing this row is what marks the mint as checked.
#[derive(Clone, Debug)]
pub struct NewMint {
    pub mint: String,
    pub decimals: i16,
    pub mint_authority: Option<String>,
    pub freeze_authority: Option<String>,
    pub token_program: String,
    pub extensions: serde_json::Value,
    pub supply: Decimal,
    pub updated_at: DateTime<Utc>,
}

pub async fn upsert_mint<'e, E: PgExecutor<'e>>(executor: E, row: &NewMint) -> eyre::Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO tokens (
            mint, decimals, mint_authority, freeze_authority, token_program, extensions,
            supply, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        ON CONFLICT (mint) DO UPDATE SET
            decimals         = EXCLUDED.decimals,
            mint_authority   = EXCLUDED.mint_authority,
            freeze_authority = EXCLUDED.freeze_authority,
            token_program    = EXCLUDED.token_program,
            extensions       = EXCLUDED.extensions,
            supply           = EXCLUDED.supply,
            updated_at       = EXCLUDED.updated_at
        "#,
        row.mint,
        row.decimals,
        row.mint_authority,
        row.freeze_authority,
        row.token_program,
        row.extensions,
        row.supply,
        row.updated_at,
    )
    .execute(executor)
    .await
    .wrap_err_with(|| format!("Upserting mint {}", row.mint))?;

    Ok(())
}

#[derive(Clone, Debug)]
pub struct TokenMarketUpdate {
    pub mint: String,
    pub symbol: Option<String>,
    pub name: Option<String>,
    pub holder_count: Option<i32>,
    pub is_verified: Option<bool>,
    pub price_usd: Option<f64>,
}

// Updates only: a mint whose account has not been read yet has no row, and must not gain one
// from here. updated_at is left alone because it records when the account was last read.
pub async fn update_token_market(
    pool: &PgPool,
    rows: &[TokenMarketUpdate],
    at: DateTime<Utc>,
) -> eyre::Result<u64> {
    if rows.is_empty() {
        return Ok(0);
    }

    let mint: Vec<&str> = rows.iter().map(|r| r.mint.as_str()).collect();
    let symbol: Vec<Option<&str>> = rows.iter().map(|r| r.symbol.as_deref()).collect();
    let name: Vec<Option<&str>> = rows.iter().map(|r| r.name.as_deref()).collect();
    let holder_count: Vec<Option<i32>> = rows.iter().map(|r| r.holder_count).collect();
    let is_verified: Vec<Option<bool>> = rows.iter().map(|r| r.is_verified).collect();
    let price_usd: Vec<Option<f64>> = rows.iter().map(|r| r.price_usd).collect();

    let result = sqlx::query!(
        r#"
        UPDATE tokens t SET
            symbol           = COALESCE(u.symbol, t.symbol),
            name             = COALESCE(u.name, t.name),
            holder_count     = COALESCE(u.holder_count, t.holder_count),
            is_verified      = COALESCE(u.is_verified, t.is_verified),
            price_usd        = COALESCE(u.price_usd, t.price_usd),
            price_updated_at = CASE WHEN u.price_usd IS NULL THEN t.price_updated_at ELSE $7 END
        FROM UNNEST(
            $1::text[], $2::text[], $3::text[], $4::int[], $5::boolean[], $6::float8[]
        ) AS u (mint, symbol, name, holder_count, is_verified, price_usd)
        WHERE t.mint = u.mint
        "#,
        &mint as &[&str],
        &symbol as &[Option<&str>],
        &name as &[Option<&str>],
        &holder_count as &[Option<i32>],
        &is_verified as &[Option<bool>],
        &price_usd as &[Option<f64>],
        at,
    )
    .execute(pool)
    .await
    .wrap_err_with(|| format!("Updating market data for {} tokens", rows.len()))?;

    Ok(result.rows_affected())
}

#[cfg(all(test, feature = "db-tests"))]
mod tests {
    use super::*;
    use crate::test_support::test_pool;

    #[tokio::test]
    async fn test_upsert_token_is_idempotent() {
        let pool = test_pool().await;
        let now = Utc::now();
        let row = NewToken {
            mint: "token_upsert_idempotent".to_string(),
            symbol: Some("TEST".to_string()),
            name: Some("Test Token".to_string()),
            decimals: 6,
            mint_authority: None,
            freeze_authority: None,
            token_program: "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA".to_string(),
            extensions: None,
            supply: Some(Decimal::new(1_000_000, 0)),
            holder_count: Some(42),
            top10_share: Some(0.2),
            top1_share: Some(0.05),
            is_verified: Some(true),
            rugcheck_score: None,
            rugcheck_flags: None,
            rugcheck_at: None,
            updated_at: now,
        };

        upsert_token(&pool, &row).await.unwrap();
        upsert_token(&pool, &row).await.unwrap();

        let count = sqlx::query_scalar!("SELECT count(*) FROM tokens WHERE mint = $1", row.mint)
            .fetch_one(&pool)
            .await
            .unwrap();

        assert_eq!(count, Some(1));
    }
}
