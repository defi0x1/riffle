/// Loss-versus-rebalancing rate for a Spot position: the cost per unit time
/// while in range; zero when out of range (caller's responsibility to gate on that).
///
/// # Formula
///
/// * `ℓ_spot = σ² V / (2w)`, `w = N·s` = range width as a fraction
pub fn lvr_rate_spot(sigma: f64, position_value: f64, width: f64) -> f64 {
    sigma * sigma * position_value / (2.0 * width)
}

/// Impermanent loss vs HODL for a symmetric Spot position after a move `Δ`. At the edge
/// (`Δ = W = w/2`) this is `V·w/8`. Past it the position holds one token only while HODL
/// still holds half of each, so the loss keeps growing at `V/2` per unit of price.
///
/// # Formula
///
/// * `|Δ| ≤ W`: `IL(Δ) = V Δ² / (2w)`
/// * `|Δ| > W`: `IL(Δ) = V w / 8 + V (|Δ| − W) / 2`
pub fn il_spot(position_value: f64, delta: f64, width: f64) -> f64 {
    let half_width = width / 2.0;
    let inside = delta.abs().min(half_width);
    let beyond = delta.abs() - inside;
    position_value * inside * inside / (2.0 * width) + position_value * beyond / 2.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lvr_rate_spot_matches_00_shared_parameters_example() {
        // the shared parameters: sigma_d = 2e-4, V = 50,000, w = 2*5e-4 -> $2.00/day.
        let ell = lvr_rate_spot(2e-4, 50_000.0, 5e-4);
        assert!((ell - 2.0).abs() < 1e-9, "got {ell}");
    }

    #[test]
    fn test_il_spot_at_edge_equals_v_w_over_8() {
        let v = 1_000.0;
        let w = 0.02; // full width
        let half_width = w / 2.0;
        let il = il_spot(v, half_width, w);
        assert!((il - v * w / 8.0).abs() < 1e-12);
    }

    #[test]
    fn test_il_spot_keeps_growing_past_the_edge() {
        // Edge at 0.01: 1000*0.02/8 = 2.5, then 1000/2 per unit for the remaining 0.09.
        let il = il_spot(1_000.0, -0.10, 0.02);
        assert!((il - 47.5).abs() < 1e-9, "got {il}");
        assert!((il_spot(1_000.0, 0.10, 0.02) - il).abs() < 1e-9);
    }

    #[test]
    fn test_il_spot_zero_move_is_zero() {
        assert!((il_spot(1_000.0, 0.0, 0.02) - 0.0).abs() < 1e-15);
    }
}
