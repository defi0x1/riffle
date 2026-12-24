//! Assembles `engine::risk_gate::RiskGateInputs` and a few other pre-classification
//! `PipelineInput` fields from a `PoolForScoring` row. Kept pure so the base/quote-token
//! selection and the risk-gate mapping are testable without a database.

use chrono::{DateTime, Utc};
use engine::Regime;
use engine::risk_gate::{QuoteAsset, RiskGateInputs};
use storage::queries::PoolForScoring;

// Public mainnet mint addresses -- observable on any explorer, not internal identifiers.
pub const WRAPPED_SOL: &str = "So11111111111111111111111111111111111111112";
pub const USDC: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
pub const USDT: &str = "Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB";

fn quote_asset_of(mint: &str) -> Option<QuoteAsset> {
    match mint {
        WRAPPED_SOL => Some(QuoteAsset::Sol),
        USDC => Some(QuoteAsset::Usdc),
        USDT => Some(QuoteAsset::Usdt),
        _ => None,
    }
}

/// Regime-independent age, since the pipeline has not classified a regime yet when this is
/// assembled -- first_liquidity_at if it exists, else created_at.
pub fn age_days(pool: &PoolForScoring, now: DateTime<Utc>) -> f64 {
    let since = pool.first_liquidity_at.unwrap_or(pool.created_at);
    now.signed_duration_since(since).num_seconds() as f64 / 86_400.0
}

/// The mechanical organic-flow fill constant is regime-dependent, but `PipelineInput` is
/// built before the pipeline classifies this tick's regime -- so this uses the *previously
/// committed* regime (hysteresis means it rarely flips) as the best available guess, falling
/// back to V1's value when nothing has been classified yet.
pub fn c_fill_for(previous_regime: Option<Regime>) -> f64 {
    match previous_regime {
        Some(Regime::S) => 0.75,
        Some(Regime::V1) | Some(Regime::V2) | None => 0.5,
    }
}

struct BaseMint<'a> {
    mint: &'a str,
    checked: bool,
    mint_authority: &'a Option<String>,
    freeze_authority: &'a Option<String>,
    extensions: &'a Option<serde_json::Value>,
    top10_share: Option<f64>,
    top1_share: Option<f64>,
}

/// Risk-gate inputs for the non-quote side of the pair. Several checks this gate wants
/// (RugCheck's insider/bundle flag, Jupiter route depth, the wash-trading signer scan) need
/// data sources this pass does not read; they are marked `unavailable` rather than guessed
/// pass or fail, which is exactly what the gate's own `Option` fields are for.
pub fn risk_gate_inputs(pool: &PoolForScoring, now: DateTime<Utc>) -> RiskGateInputs {
    let x_is_quote = quote_asset_of(&pool.token_x).is_some();
    let y_is_quote = quote_asset_of(&pool.token_y).is_some();

    // Prefer the recognised quote side; if both or neither are recognised, token_y is the
    // conventional quote side in bin AMM's swap_for_y orientation.
    let (quote_mint, base) = if y_is_quote || !x_is_quote {
        (
            &pool.token_y,
            BaseMint {
                mint: &pool.token_x,
                checked: pool.x_mint_checked,
                mint_authority: &pool.x_mint_authority,
                freeze_authority: &pool.x_freeze_authority,
                extensions: &pool.x_extensions,
                top10_share: pool.x_top10_share,
                top1_share: pool.x_top1_share,
            },
        )
    } else {
        (
            &pool.token_x,
            BaseMint {
                mint: &pool.token_y,
                checked: pool.y_mint_checked,
                mint_authority: &pool.y_mint_authority,
                freeze_authority: &pool.y_freeze_authority,
                extensions: &pool.y_extensions,
                top10_share: pool.y_top10_share,
                top1_share: pool.y_top1_share,
            },
        )
    };
    let extension = |key: &str| base.extensions.as_ref().and_then(|e| e.get(key));

    RiskGateInputs {
        mint_authority_present: base.checked.then_some(base.mint_authority.is_some()),
        freeze_authority_present: base.checked.then_some(base.freeze_authority.is_some()),
        authorities_are_documented: matches!(base.mint, USDC | USDT),
        token2022_has_permanent_delegate: extension("permanent_delegate").and_then(|v| v.as_bool()),
        token2022_has_transfer_hook: extension("transfer_hook").and_then(|v| v.as_bool()),
        token2022_transfer_fee_bps: extension("transfer_fee_bps")
            .and_then(|v| v.as_u64())
            .and_then(|v| u16::try_from(v).ok()),
        top10_holder_share: base.top10_share,
        top1_holder_share: base.top1_share,
        insider_bundle_flagged: None,
        other_venue_depth_ratio: None,
        cex_listed: false,
        // fee_param_updates is never read in this pass, so "days since last change" has no
        // measurement to report -- `None` renders this unavailable rather than asserting
        // stability nothing here checked.
        days_since_last_fee_param_change: None,
        pool_status_enabled: pool.status == 0,
        activation_passed: true,
        quote_asset: quote_asset_of(quote_mint).unwrap_or(QuoteAsset::Other),
        // The wash-trading signer scan and round-trip ratio are not computed in this pass
        // -- `None` renders both unavailable rather than reporting the clean value a real
        // computation has never produced.
        signer_top_n_share_of_24h_volume: None,
        round_trip_ratio: None,
        age_hours: age_days(pool, now) * 24.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use rust_decimal::Decimal;

    fn base_pool() -> PoolForScoring {
        PoolForScoring {
            pool_address: "pool1".to_string(),
            venue: 0,
            tier: 0,
            token_x: WRAPPED_SOL.to_string(),
            token_y: "MemeMint1111111111111111111111111111111111".to_string(),
            bin_step: 20,
            base_factor: 10_000,
            variable_fee_control: 40_000,
            protocol_share_bps: 500,
            base_fee_bps: Decimal::new(20, 2),
            tvl_usd: Some(Decimal::new(1_000_000, 0)),
            status: 0,
            activation_point: None,
            created_at: DateTime::parse_from_rfc3339("2026-08-01T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            first_liquidity_at: None,
            is_blacklisted: false,
            x_mint_checked: true,
            x_mint_authority: None,
            x_freeze_authority: None,
            x_top10_share: Some(0.1),
            x_top1_share: Some(0.05),
            x_extensions: None,
            y_mint_checked: true,
            y_mint_authority: Some("some_authority".to_string()),
            y_freeze_authority: None,
            y_top10_share: Some(0.5),
            y_top1_share: Some(0.2),
            y_extensions: None,
        }
    }

    #[test]
    fn test_risk_inputs_use_the_non_quote_side_when_x_is_the_quote() {
        let pool = base_pool(); // token_x = SOL, token_y = the memecoin
        let now = DateTime::parse_from_rfc3339("2026-09-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let inputs = risk_gate_inputs(&pool, now);
        assert_eq!(inputs.quote_asset, QuoteAsset::Sol);
        assert_eq!(
            inputs.mint_authority_present,
            Some(true),
            "the memecoin side has a mint authority"
        );
        assert_eq!(inputs.top10_holder_share, Some(0.5));
    }

    #[test]
    fn test_risk_inputs_use_the_non_quote_side_when_y_is_the_quote() {
        let mut pool = base_pool();
        std::mem::swap(&mut pool.token_x, &mut pool.token_y);
        std::mem::swap(&mut pool.x_mint_authority, &mut pool.y_mint_authority);
        std::mem::swap(&mut pool.x_top10_share, &mut pool.y_top10_share);
        // now token_x = memecoin, token_y = SOL
        let now = DateTime::parse_from_rfc3339("2026-09-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let inputs = risk_gate_inputs(&pool, now);
        assert_eq!(inputs.quote_asset, QuoteAsset::Sol);
        assert_eq!(inputs.mint_authority_present, Some(true));
    }

    #[test]
    fn test_unmeasured_risk_inputs_are_reported_unavailable_not_fabricated_passes() {
        let mut pool = base_pool();
        pool.y_mint_checked = false;
        pool.y_mint_authority = None;
        let now = DateTime::parse_from_rfc3339("2026-09-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let inputs = risk_gate_inputs(&pool, now);

        assert_eq!(
            inputs.mint_authority_present, None,
            "a mint that was never read must not look like one without an authority"
        );
        assert_eq!(inputs.freeze_authority_present, None);
        assert_eq!(inputs.token2022_has_permanent_delegate, None);
        assert_eq!(inputs.token2022_has_transfer_hook, None);
        assert_eq!(inputs.token2022_transfer_fee_bps, None);
        assert_eq!(inputs.signer_top_n_share_of_24h_volume, None);
        assert_eq!(inputs.round_trip_ratio, None);
        assert_eq!(inputs.days_since_last_fee_param_change, None);
    }

    #[test]
    fn test_token_2022_extensions_reach_the_gate() {
        let mut pool = base_pool();
        pool.y_extensions = Some(serde_json::json!({
            "permanent_delegate": true, "transfer_hook": false, "transfer_fee_bps": 250,
        }));
        let inputs = risk_gate_inputs(&pool, pool.created_at);
        assert_eq!(inputs.token2022_has_permanent_delegate, Some(true));
        assert_eq!(inputs.token2022_has_transfer_hook, Some(false));
        assert_eq!(inputs.token2022_transfer_fee_bps, Some(250));
    }

    #[test]
    fn test_only_an_issued_stablecoin_base_has_documented_authorities() {
        let mut pool = base_pool();
        assert!(!risk_gate_inputs(&pool, pool.created_at).authorities_are_documented);

        pool.token_x = USDC.to_string();
        pool.token_y = USDT.to_string();
        pool.x_mint_authority = Some("issuer".to_string());
        let inputs = risk_gate_inputs(&pool, pool.created_at);
        assert_eq!(inputs.mint_authority_present, Some(true));
        assert!(inputs.authorities_are_documented);
    }

    #[test]
    fn test_neither_side_recognised_falls_back_to_other_and_fails_quote_gate() {
        let mut pool = base_pool();
        pool.token_x = "RandomMint1111111111111111111111111111111".to_string();
        let now = DateTime::parse_from_rfc3339("2026-09-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let inputs = risk_gate_inputs(&pool, now);
        assert_eq!(inputs.quote_asset, QuoteAsset::Other);
    }

    #[test]
    fn test_age_days_prefers_first_liquidity_over_created_at() {
        let mut pool = base_pool();
        let now = pool.created_at + Duration::days(10);
        pool.first_liquidity_at = Some(pool.created_at + Duration::days(3));
        assert!((age_days(&pool, now) - 7.0).abs() < 1e-9);
    }

    #[test]
    fn test_c_fill_matches_regime() {
        assert_eq!(c_fill_for(Some(Regime::S)), 0.75);
        assert_eq!(c_fill_for(Some(Regime::V1)), 0.5);
        assert_eq!(c_fill_for(Some(Regime::V2)), 0.5);
        assert_eq!(c_fill_for(None), 0.5);
    }
}
