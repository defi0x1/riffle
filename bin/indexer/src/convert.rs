use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use solana_sdk::pubkey::Pubkey;

use lb_decode::{PoolState, PoolStatus};
use source::{FlowMetrics, MintInfo, TokenMarket};
use storage::queries::PairPrice;
use storage::write::{
    NewLbPoolParams, NewMint, NewPool, NewPoolFlowSnapshot, NewPoolSnapshot, TokenMarketUpdate,
};

use crate::config::DEFAULT_COLLECT_FEE_MODE;

pub fn decimal_from_f64(x: f64) -> eyre::Result<Decimal> {
    Decimal::from_f64_retain(x).ok_or_else(|| eyre::eyre!("{x} is not representable as Decimal"))
}

pub fn decimal_from_u64(x: u64) -> Decimal {
    Decimal::from(x)
}

pub fn decimal_from_u128(x: u128) -> eyre::Result<Decimal> {
    Ok(Decimal::from(x))
}

pub fn unix_to_datetime(unix_secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(unix_secs, 0).unwrap_or_else(Utc::now)
}

/// A USD amount from the market-data API, or `None` for a value no real pool could report. One
/// absurd figure would otherwise overflow the column and fail the whole batch it is in.
pub fn usd(x: f64) -> Option<Decimal> {
    (0.0..1e15)
        .contains(&x)
        .then(|| Decimal::from_f64_retain(x))
        .flatten()
}

/// The API's `current_price` (token Y per token X, in display units) as a ratio of raw amounts,
/// the unit `lb_math::bin_price` uses for watched pools.
pub fn raw_price(ui_price: f64, x_decimals: u8, y_decimals: u8) -> f64 {
    ui_price * 10f64.powi(i32::from(y_decimals) - i32::from(x_decimals))
}

/// USD value of raw token amounts.
pub fn value_usd(amount_x: u64, amount_y: u64, price: &PairPrice) -> Option<Decimal> {
    let x = amount_x as f64 / 10f64.powi(i32::from(price.x_decimals)) * price.x_price_usd;
    let y = amount_y as f64 / 10f64.powi(i32::from(price.y_decimals)) * price.y_price_usd;
    usd(x + y)
}

pub fn flow_row(flow: &FlowMetrics, ts: DateTime<Utc>) -> NewPoolFlowSnapshot {
    NewPoolFlowSnapshot {
        pool_address: flow.pool.to_string(),
        ts,
        tvl_usd: usd(flow.tvl),
        volume_30m_usd: usd(flow.volume.m30),
        fees_30m_usd: usd(flow.fees.m30),
        protocol_fees_30m_usd: usd(flow.protocol_fees.m30),
    }
}

/// A pool snapshot for a pool nothing polls on-chain. `None` without a usable price.
pub fn snapshot_from_flow(
    flow: &FlowMetrics,
    slot: u64,
    ts: DateTime<Utc>,
) -> Option<NewPoolSnapshot> {
    let x_decimals = flow.token_x.as_ref()?.decimals?;
    let y_decimals = flow.token_y.as_ref()?.decimals?;
    let price = raw_price(flow.current_price, x_decimals, y_decimals);
    if !price.is_finite() || price <= 0.0 {
        return None;
    }
    Some(NewPoolSnapshot {
        pool_address: flow.pool.to_string(),
        ts,
        slot: slot as i64,
        price,
        reserve_x_raw: None,
        reserve_y_raw: None,
        tvl_usd: usd(flow.tvl),
        active_tvl_usd: None,
        total_fee_bps: usd((flow.base_fee_pct + flow.dynamic_fee_pct) * 100.0)?,
    })
}

pub fn mint_row(info: &MintInfo, at: DateTime<Utc>) -> NewMint {
    NewMint {
        mint: info.mint.to_string(),
        decimals: i16::from(info.decimals),
        mint_authority: info.mint_authority.map(|k| k.to_string()),
        freeze_authority: info.freeze_authority.map(|k| k.to_string()),
        token_program: info.token_program.to_string(),
        extensions: serde_json::json!({
            "permanent_delegate": info.permanent_delegate,
            "transfer_hook": info.transfer_hook,
            "transfer_fee_bps": info.transfer_fee_bps,
        }),
        supply: Decimal::from(info.supply),
        updated_at: at,
    }
}

pub fn token_market_row(token: &TokenMarket) -> TokenMarketUpdate {
    // Postgres text cannot hold a NUL, and a token's creator picks its name.
    let clean = |s: &Option<String>| s.as_ref().map(|s| s.replace('\0', ""));
    TokenMarketUpdate {
        mint: token.mint.to_string(),
        symbol: clean(&token.symbol),
        name: clean(&token.name),
        holder_count: token.holders.and_then(|h| i32::try_from(h).ok()),
        is_verified: token.is_verified,
        price_usd: token.price_usd,
    }
}

/// Base and dynamic (variable) fee rate, in basis points, for the pool's current on-chain
/// parameters. Goes through `lb_math`, whose fee pipeline is pinned by fixtures to the
/// values the program itself computes.
pub fn fee_bps(state: &PoolState) -> eyre::Result<(Decimal, Decimal)> {
    let base = lb_math::base_fee_rate(
        state.bin_step,
        state.base_factor,
        state.base_fee_power_factor,
    )
    .map_err(|e| eyre::eyre!("Computing base fee rate: {e}"))?;
    let dynamic = lb_math::variable_fee_rate(
        state.bin_step,
        state.variable_fee_control,
        state.volatility_accumulator,
    )
    .map_err(|e| eyre::eyre!("Computing variable fee rate: {e}"))?;

    Ok((
        decimal_from_f64(base * 10_000.0)?,
        decimal_from_f64(dynamic * 10_000.0)?,
    ))
}

pub struct PoolMetadata {
    pub tvl_usd: Option<Decimal>,
    pub is_blacklisted: bool,
    pub launchpad: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Builds the shared `pools` row and the bin AMM satellite row from a decoded `LbPair`. Every
/// field either comes straight off the account or is derived by `lb_math` from fields that
/// do -- nothing here is estimated.
pub fn pool_rows(
    pool_address: &Pubkey,
    state: &PoolState,
    meta: &PoolMetadata,
) -> eyre::Result<(NewPool, NewLbPoolParams)> {
    let (base_fee_bps, dynamic_fee_bps) = fee_bps(state)?;
    let status = match state.status {
        PoolStatus::Enabled => 0,
        PoolStatus::Disabled => 1,
    };

    let shared = NewPool {
        pool_address: pool_address.to_string(),
        venue: storage::types::venue::BIN_AMM,
        token_x: state.token_x_mint.to_string(),
        token_y: state.token_y_mint.to_string(),
        // dynamic_fee_bps is left out here: pools.base_fee_bps is the pool's standing rate,
        // the variable component moves with volatility and is tracked per-snapshot instead.
        base_fee_bps,
        protocol_share_bps: state.protocol_share_bps as i32,
        tvl_usd: meta.tvl_usd,
        status,
        creator: None,
        activation_point: None,
        created_at: meta.created_at,
        first_liquidity_at: None,
        is_blacklisted: meta.is_blacklisted,
        launchpad: meta.launchpad.clone(),
        tags: Vec::new(),
        updated_at: meta.updated_at,
    };

    let _ = dynamic_fee_bps; // computed for completeness; consumed by lb_pool_state, not here

    let params = NewLbPoolParams {
        pool_address: pool_address.to_string(),
        bin_step: state.bin_step as i16,
        base_factor: state.base_factor as i32,
        filter_period: state.filter_period as i32,
        decay_period: state.decay_period as i32,
        reduction_factor: state.reduction_factor as i32,
        variable_fee_control: state.variable_fee_control as i32,
        max_volatility_accumulator: state.max_volatility_accumulator as i32,
        collect_fee_mode: DEFAULT_COLLECT_FEE_MODE,
        reward_mint_x: None,
        reward_mint_y: None,
    };

    Ok((shared, params))
}

/// A single changed field between two reads of the same pool's static parameters, with the
/// storage-schema field name and its old/new value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParamChange {
    pub field: &'static str,
    pub old_value: i64,
    pub new_value: i64,
}

/// Detects a fee-parameter change between two account reads of the same pool. There is no
/// discrete on-chain event for this yet (see the event worker), so this is the only place
/// such a change is ever observed.
pub fn diff_fee_params(old: &PoolState, new: &PoolState) -> Vec<ParamChange> {
    let mut changes = Vec::new();

    macro_rules! check {
        ($field:literal, $accessor:ident) => {
            let (o, n) = (old.$accessor as i64, new.$accessor as i64);
            if o != n {
                changes.push(ParamChange {
                    field: $field,
                    old_value: o,
                    new_value: n,
                });
            }
        };
    }

    check!("base_factor", base_factor);
    check!("base_fee_power_factor", base_fee_power_factor);
    check!("filter_period", filter_period);
    check!("decay_period", decay_period);
    check!("reduction_factor", reduction_factor);
    check!("variable_fee_control", variable_fee_control);
    check!("max_volatility_accumulator", max_volatility_accumulator);
    check!("protocol_share_bps", protocol_share_bps);

    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_state() -> PoolState {
        PoolState {
            token_x_mint: Pubkey::new_unique(),
            token_y_mint: Pubkey::new_unique(),
            reserve_x: Pubkey::new_unique(),
            reserve_y: Pubkey::new_unique(),
            oracle: Pubkey::new_unique(),
            bin_step: 20,
            active_bin_id: 100,
            status: PoolStatus::Enabled,
            base_factor: 10_000,
            base_fee_power_factor: 0,
            filter_period: 30,
            decay_period: 600,
            reduction_factor: 5_000,
            variable_fee_control: 40_000,
            max_volatility_accumulator: 350_000,
            protocol_share_bps: 500,
            volatility_accumulator: 0,
            volatility_reference: 0,
            index_reference: 100,
            protocol_fee_x: 0,
            protocol_fee_y: 0,
            last_updated_at: 0,
        }
    }

    #[test]
    fn test_raw_price_matches_the_bin_price_scale() {
        // 150 USDC (6 decimals) per SOL (9 decimals): 1e9 raw SOL buys 150e6 raw USDC.
        assert!((raw_price(150.0, 9, 6) - 0.15).abs() < 1e-12);
    }

    #[test]
    fn test_value_usd_sums_both_sides_in_display_units() {
        let price = PairPrice {
            x_decimals: 9,
            y_decimals: 6,
            x_price_usd: 150.0,
            y_price_usd: 1.0,
        };
        let value = value_usd(2_000_000_000, 50_000_000, &price).unwrap();
        assert_eq!(value.round_dp(6), Decimal::from(350));
    }

    #[test]
    fn test_usd_rejects_values_the_column_cannot_hold() {
        assert_eq!(usd(12.5), Some(Decimal::new(125, 1)));
        assert_eq!(usd(f64::NAN), None);
        assert_eq!(usd(-1.0), None);
        assert_eq!(usd(1e30), None);
    }

    #[test]
    fn test_diff_fee_params_reports_only_changed_fields() {
        let old = base_state();
        let mut new = base_state();
        new.reduction_factor = 6_000;

        let changes = diff_fee_params(&old, &new);

        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].field, "reduction_factor");
        assert_eq!(changes[0].old_value, 5_000);
        assert_eq!(changes[0].new_value, 6_000);
    }

    #[test]
    fn test_diff_fee_params_ignores_volatility_state() {
        let old = base_state();
        let mut new = base_state();
        new.volatility_accumulator = 12_345;
        new.index_reference = 999;

        assert!(diff_fee_params(&old, &new).is_empty());
    }

    #[test]
    fn test_diff_fee_params_empty_when_identical() {
        let state = base_state();
        assert!(diff_fee_params(&state, &state).is_empty());
    }
}
