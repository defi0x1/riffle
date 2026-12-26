//! Pure position estimates, kept separate from the storage calls that supply their inputs, so
//! live paper positions and the backtest share one set of rules.

use engine::Regime;

/// Estimated in-range fee share for a paper position over one mark interval: its size
/// relative to the active-bin liquidity it would be diluting, applied to the fee income the
/// pool pays its LPs over the interval, net of the protocol's share. This is an estimate, not the true per-bin
/// `fee_*_per_token_stored` delta (`bin_states` would be needed for that), which is
/// reasonable here: no chain interaction happens in this worker at all, and the estimate is
/// applied only while the position is in range.
pub fn estimated_fee_share(
    pool_trade_fee_usd: f64,
    protocol_share: f64,
    size_per_bin: f64,
    active_bin_liquidity: f64,
    in_range: bool,
) -> f64 {
    // Unmeasured liquidity arrives as zero. Dividing by it would hand the position every fee the
    // pool earned.
    if !in_range || pool_trade_fee_usd <= 0.0 || size_per_bin <= 0.0 || active_bin_liquidity <= 0.0
    {
        return 0.0;
    }
    pool_trade_fee_usd * (1.0 - protocol_share) * size_per_bin
        / (size_per_bin + active_bin_liquidity)
}

/// The bins a new position covers: wide enough for the volatility expected over its horizon.
/// `None` without a bin step or any volatility to size it from.
pub fn entry_range(
    active_bin: i32,
    sigma_d: f64,
    regime: Regime,
    bin_step: i16,
) -> Option<(i32, i32)> {
    if sigma_d <= 0.0 || bin_step <= 0 {
        return None;
    }
    let horizon_days = if regime == Regime::V2 { 0.5 } else { 1.0 };
    let w_half = lb_math::range_half_width(sigma_d, horizon_days);
    let n_bins = lb_math::bin_count_for_half_width(w_half, bin_step as f64 / 10_000.0) as i32;
    Some((active_bin - n_bins, active_bin + n_bins))
}

/// Impermanent loss against holding, for a price move since entry.
pub fn impermanent_loss(
    size_usd: f64,
    entry_price: f64,
    price: f64,
    (lower_bin, upper_bin): (i32, i32),
    bin_step: i16,
) -> f64 {
    let width = bin_count(lower_bin, upper_bin) as f64 * (bin_step as f64 / 10_000.0);
    if entry_price <= 0.0 || width <= 0.0 {
        return 0.0;
    }
    lb_math::il_spot(size_usd, (price - entry_price) / entry_price, width)
}

/// Bins in an inclusive range.
pub fn bin_count(lower_bin: i32, upper_bin: i32) -> i32 {
    upper_bin - lower_bin + 1
}

/// Whether fees covered the impermanent loss. `None` when neither moved.
pub fn is_hit(fees_usd: f64, il_usd: f64) -> Option<bool> {
    (fees_usd > 0.0 || il_usd > 0.0).then_some(fees_usd >= il_usd)
}

pub fn is_in_range(active_bin: i32, lower_bin: i32, upper_bin: i32) -> bool {
    active_bin >= lower_bin && active_bin <= upper_bin
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_out_of_range_earns_nothing() {
        assert_eq!(estimated_fee_share(1_000.0, 0.0, 50.0, 500.0, false), 0.0);
    }

    #[test]
    fn test_unmeasured_liquidity_earns_nothing() {
        assert_eq!(estimated_fee_share(1_000.0, 0.0, 50.0, 0.0, true), 0.0);
    }

    #[test]
    fn test_in_range_share_scales_with_position_size() {
        let small = estimated_fee_share(1_000.0, 0.0, 10.0, 990.0, true);
        let large = estimated_fee_share(1_000.0, 0.0, 500.0, 500.0, true);
        assert!(
            large > small,
            "a larger share of active-bin liquidity should earn more"
        );
        assert!((large - 500.0).abs() < 1e-9); // 500/(500+500) * 1000 = 500
    }

    #[test]
    fn test_protocol_share_is_not_ours() {
        // Half of $1000, less the protocol's 5%.
        let fee = estimated_fee_share(1_000.0, 0.05, 500.0, 500.0, true);
        assert!((fee - 475.0).abs() < 1e-9, "got {fee}");
    }

    #[test]
    fn test_bin_count_includes_both_ends() {
        assert_eq!(bin_count(90, 110), 21);
        assert_eq!(bin_count(5, 5), 1);
    }

    #[test]
    fn test_hit_needs_fees_to_cover_the_loss() {
        assert_eq!(is_hit(10.0, 4.0), Some(true));
        assert_eq!(is_hit(4.0, 10.0), Some(false));
        assert_eq!(is_hit(10.0, 0.0), Some(true), "price came back to entry");
        assert_eq!(
            is_hit(0.0, 0.0),
            None,
            "nothing happened, so nothing to score"
        );
    }

    #[test]
    fn test_in_range_bounds() {
        assert!(is_in_range(100, 90, 110));
        assert!(!is_in_range(89, 90, 110));
        assert!(!is_in_range(111, 90, 110));
    }
}
