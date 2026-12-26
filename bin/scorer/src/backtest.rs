//! Replays stored history to ask what the ranking's threshold should have been. Each pick
//! becomes a fixed-size position under the same rules as live paper positions. Read-only.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::str::FromStr;

use chrono::{DateTime, Duration, Utc};
use engine::Regime;
use engine::ranking::RankingConfig;
use sqlx::PgPool;
use storage::queries::{BacktestBucket, BacktestEntry, backtest_buckets, backtest_entries};

use crate::paper::{
    bin_count, entry_range, estimated_fee_share, impermanent_loss, is_hit, is_in_range,
};

/// Multiples of the configured `r_min` to try.
pub const SCALES: &[f64] = &[0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0];

/// Every position is the same size, so one large pool cannot decide the result.
const SIZE_USD: f64 = 1_000.0;
/// As long as a live paper position runs.
const HOLD: Duration = Duration::hours(72);
const BUCKET: Duration = Duration::minutes(5);
/// Below this share of its 5-minute buckets, a position is skipped rather than guessed at.
const MIN_COVERAGE: f64 = 0.9;
/// Fewer positions than this say nothing about a threshold.
const MIN_POSITIONS: usize = 30;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tally {
    pub positions: usize,
    pub skipped: usize,
    pub covered: usize,
    pub fees_usd: f64,
    pub loss_usd: f64,
}

impl Tally {
    /// Average net result as a fraction of position size.
    pub fn net_return(&self) -> Option<f64> {
        (self.positions > 0)
            .then(|| (self.fees_usd - self.loss_usd) / (self.positions as f64 * SIZE_USD))
    }

    fn add(&mut self, other: &Tally) {
        self.positions += other.positions;
        self.skipped += other.skipped;
        self.covered += other.covered;
        self.fees_usd += other.fees_usd;
        self.loss_usd += other.loss_usd;
    }
}

/// One pool, one threshold, one position at a time. Only positions that open at or after
/// `from` and finish by `to` count, so nothing from one period leaks into the next.
pub fn replay(
    entries: &[BacktestEntry],
    buckets: &[BacktestBucket],
    cfg: &RankingConfig,
    scale: f64,
    (from, to): (DateTime<Utc>, DateTime<Utc>),
) -> Tally {
    let mut tally = Tally::default();
    let mut free_at = from;
    for entry in entries {
        // An hourly row keeps changing until its hour is over. Acting any sooner would use
        // prices the live ranking had not seen yet.
        let opened_at = entry.bucket_start + Duration::hours(1);
        let closes_at = opened_at + HOLD;
        if opened_at < free_at || closes_at > to {
            continue;
        }
        let Ok(regime) = Regime::from_str(&entry.regime) else {
            continue;
        };
        if entry.r_org < cfg.r_min(regime) * scale {
            continue;
        }
        free_at = closes_at;
        match hold(entry, regime, buckets, opened_at) {
            Some((fees, loss)) => {
                tally.positions += 1;
                tally.covered += usize::from(is_hit(fees, loss) == Some(true));
                tally.fees_usd += fees;
                tally.loss_usd += loss;
            }
            None => tally.skipped += 1,
        }
    }
    tally
}

/// Fees earned and loss against holding, or `None` when the stored history has gaps.
fn hold(
    entry: &BacktestEntry,
    regime: Regime,
    buckets: &[BacktestBucket],
    opened_at: DateTime<Utc>,
) -> Option<(f64, f64)> {
    let start = buckets.partition_point(|b| b.bucket_start < opened_at);
    let end = buckets.partition_point(|b| b.bucket_start < opened_at + HOLD);
    let held = &buckets[start..end];
    let expected = HOLD.num_minutes() / BUCKET.num_minutes();
    if (held.len() as f64) < expected as f64 * MIN_COVERAGE {
        return None;
    }

    // The bucket that closes exactly when the position opens.
    let at_entry = buckets[..start]
        .last()
        .filter(|b| b.bucket_start + BUCKET == opened_at)?;
    let last = held
        .last()
        .filter(|b| b.bucket_start + BUCKET == opened_at + HOLD)?;
    let range = entry_range(at_entry.active_bin, entry.sigma_d, regime, entry.bin_step)?;
    let size_per_bin = SIZE_USD / bin_count(range.0, range.1) as f64;
    let fees = held
        .iter()
        .map(|b| {
            estimated_fee_share(
                b.trade_fee_usd,
                entry.protocol_share_bps as f64 / 10_000.0,
                size_per_bin,
                b.active_bin_liquidity,
                is_in_range(b.active_bin, range.0, range.1),
            )
        })
        .sum();
    let loss = impermanent_loss(SIZE_USD, at_entry.price, last.price, range, entry.bin_step);
    Some((fees, loss))
}

#[derive(Debug, Clone)]
pub struct Row {
    pub scale: f64,
    /// The earlier period, used to choose a threshold.
    pub chosen_on: Tally,
    /// The later period, which had no say in the choice.
    pub checked_on: Tally,
}

pub async fn run(
    pool: &PgPool,
    cfg: &RankingConfig,
    from: DateTime<Utc>,
    split: DateTime<Utc>,
    to: DateTime<Utc>,
) -> eyre::Result<Vec<Row>> {
    let mut by_pool: BTreeMap<String, Vec<BacktestEntry>> = BTreeMap::new();
    for entry in backtest_entries(pool, from, to).await? {
        by_pool
            .entry(entry.pool_address.clone())
            .or_default()
            .push(entry);
    }

    let mut rows: Vec<Row> = SCALES
        .iter()
        .map(|&scale| Row {
            scale,
            chosen_on: Tally::default(),
            checked_on: Tally::default(),
        })
        .collect();
    for (address, entries) in &by_pool {
        let buckets = backtest_buckets(pool, address, from, to).await?;
        for row in &mut rows {
            row.chosen_on
                .add(&replay(entries, &buckets, cfg, row.scale, (from, split)));
            row.checked_on
                .add(&replay(entries, &buckets, cfg, row.scale, (split, to)));
        }
    }
    Ok(rows)
}

/// The best threshold on the earlier period alone. `None` when no threshold had enough
/// positions to judge.
pub fn choose(rows: &[Row]) -> Option<&Row> {
    rows.iter()
        .filter(|r| r.chosen_on.positions >= MIN_POSITIONS)
        .max_by(|a, b| {
            a.chosen_on
                .net_return()
                .partial_cmp(&b.chosen_on.net_return())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
}

pub fn report(rows: &[Row]) -> String {
    let mut out = String::from(
        "            ---- earlier period ----   ----- later period -----\n\
         r_min x     positions  covered   net   positions  covered   net\n",
    );
    for r in rows {
        let _ = writeln!(
            out,
            "{:<11} {}   {}",
            r.scale,
            columns(&r.chosen_on),
            columns(&r.checked_on)
        );
    }
    let skipped: usize = rows
        .iter()
        .map(|r| r.chosen_on.skipped + r.checked_on.skipped)
        .max()
        .unwrap_or(0);
    let _ = writeln!(
        out,
        "\ncovered: fees were at least the loss against holding. net: average result per\n\
         position, before transaction costs. Up to {skipped} positions per row were skipped for\n\
         gaps in the stored history.\n"
    );
    match choose(rows) {
        None => {
            let _ = writeln!(
                out,
                "Not enough history: no threshold reached {MIN_POSITIONS} positions in the earlier period."
            );
        }
        Some(best) => {
            let _ = writeln!(
                out,
                "Best on the earlier period: r_min x {}. On the later period it made {} over {} positions.",
                best.scale,
                percent(best.checked_on.net_return()),
                best.checked_on.positions
            );
            if best.checked_on.positions < MIN_POSITIONS {
                let _ = writeln!(
                    out,
                    "That is under {MIN_POSITIONS} positions, too few to confirm the choice."
                );
            }
        }
    }
    out
}

fn columns(t: &Tally) -> String {
    let covered = (t.positions > 0).then(|| t.covered as f64 / t.positions as f64);
    format!(
        "{:>9} {:>8} {:>7}",
        t.positions,
        covered.map_or("n/a".to_string(), |c| format!("{:.0}%", c * 100.0)),
        percent(t.net_return())
    )
}

fn percent(v: Option<f64>) -> String {
    v.map_or("n/a".to_string(), |v| format!("{:+.2}%", v * 100.0))
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    fn t0() -> DateTime<Utc> {
        "2026-01-01T00:00:00Z".parse().unwrap()
    }

    fn cfg() -> RankingConfig {
        RankingConfig::parse_from(["test"])
    }

    fn entry(hour: i64, r_org: f64) -> BacktestEntry {
        BacktestEntry {
            pool_address: "pool".to_string(),
            bucket_start: t0() + Duration::hours(hour),
            regime: "V1".to_string(),
            r_org,
            sigma_d: 0.02,
            bin_step: 10,
            protocol_share_bps: 0,
        }
    }

    /// `hours` of flat price, $10 of fees per bucket.
    fn flat(hours: i64) -> Vec<BacktestBucket> {
        (0..hours * 12)
            .map(|i| BacktestBucket {
                bucket_start: t0() + BUCKET * i as i32,
                price: 100.0,
                active_bin: 0,
                trade_fee_usd: 10.0,
                active_bin_liquidity: 1_000.0,
            })
            .collect()
    }

    fn all() -> (DateTime<Utc>, DateTime<Utc>) {
        (t0(), t0() + Duration::hours(1_000))
    }

    #[test]
    fn test_flat_price_keeps_its_fee_share_and_loses_nothing() {
        let t = replay(&[entry(0, 2.0)], &flat(80), &cfg(), 1.0, all());
        // sigma 2% over a day is a 3% half-width: 30 bins a side, 61 in all.
        let per_bin = 1_000.0 / 61.0;
        let want = 864.0 * 10.0 * per_bin / (per_bin + 1_000.0);
        assert_eq!((t.positions, t.covered, t.skipped), (1, 1, 0));
        assert!((t.fees_usd - want).abs() < 1e-6, "got {}", t.fees_usd);
        assert_eq!(t.loss_usd, 0.0);
    }

    #[test]
    fn test_entry_price_is_the_one_known_when_the_hour_ended() {
        // The price jumps in the first bucket after the hour. A position opened with only the
        // finished hour in hand takes that loss; one that peeked would show none.
        let mut buckets = flat(80);
        for b in &mut buckets[12..] {
            b.price = 110.0;
            b.active_bin = 95;
        }
        let t = replay(&[entry(0, 2.0)], &buckets, &cfg(), 1.0, all());
        assert_eq!(t.fees_usd, 0.0, "out of range from the start");
        assert!(t.loss_usd > 0.0);
        assert_eq!(t.covered, 0);
    }

    #[test]
    fn test_threshold_scales_with_the_configured_one() {
        let (e, b) = ([entry(0, 2.5)], flat(80));
        assert_eq!(replay(&e, &b, &cfg(), 1.0, all()).positions, 1);
        assert_eq!(replay(&e, &b, &cfg(), 1.5, all()).positions, 0);
    }

    #[test]
    fn test_one_position_at_a_time() {
        let entries: Vec<_> = (0..150).map(|h| entry(h, 2.0)).collect();
        let t = replay(&entries, &flat(250), &cfg(), 1.0, all());
        assert_eq!(t.positions, 3, "hours 0, 72 and 144");
    }

    #[test]
    fn test_periods_do_not_share_a_position() {
        let split = t0() + Duration::hours(50);
        let (e, b) = ([entry(0, 2.0)], flat(80));
        let before = replay(&e, &b, &cfg(), 1.0, (t0(), split));
        let after = replay(&e, &b, &cfg(), 1.0, (split, all().1));
        assert_eq!((before.positions, after.positions), (0, 0));
    }

    #[test]
    fn test_gaps_are_skipped_not_guessed() {
        let mut buckets = flat(80);
        buckets.drain(100..300);
        let t = replay(&[entry(0, 2.0)], &buckets, &cfg(), 1.0, all());
        assert_eq!((t.positions, t.skipped), (0, 1));
    }

    fn row(scale: f64, positions: usize, earlier: f64, later: f64) -> Row {
        let tally = |net: f64| Tally {
            positions,
            fees_usd: net * positions as f64 * SIZE_USD,
            ..Tally::default()
        };
        Row {
            scale,
            chosen_on: tally(earlier),
            checked_on: tally(later),
        }
    }

    #[test]
    fn test_choice_ignores_the_later_period() {
        let rows = [row(1.0, 40, 0.02, 0.01), row(2.0, 40, 0.01, 0.09)];
        assert_eq!(choose(&rows).unwrap().scale, 1.0);
    }

    #[test]
    fn test_too_few_positions_choose_nothing() {
        let rows = [row(1.0, 29, 0.5, 0.5)];
        assert!(choose(&rows).is_none());
        assert!(report(&rows).contains("Not enough history"));
    }
}
