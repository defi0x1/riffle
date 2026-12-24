use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use eyre::WrapErr;
use futures::StreamExt;
use solana_sdk::pubkey::Pubkey;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use common::{Worker, tick_loop};
use source::{FlowMetrics, Source, WatchSet};
use storage::queries::{PoolForScoring, holders_to_refresh, mints_to_refresh, scoring_universe};
use storage::types::tier;
use storage::write::{
    NewPool, TokenMarketUpdate, insert_pool_flow_snapshots, insert_pool_state, record_holder_check,
    update_token_market, upsert_lb_pool, upsert_mint, upsert_pool,
};

use crate::convert::{
    PoolMetadata, flow_row, mint_row, pool_rows, snapshot_from_flow, token_market_row,
    unix_to_datetime, usd,
};

/// Mint authorities can be revoked but rarely change otherwise, so a few reads a day is enough.
const MINT_MAX_AGE_HOURS: i64 = 6;
const MINTS_PER_TICK: i64 = 1_000;

/// Each lookup is two RPC calls, so they are spread over several sweeps.
const HOLDER_CHECKS_PER_TICK: i64 = 25;
/// Quote tokens. The risk gate judges the other side of the pair, and holders of a token this
/// widely held are also the slowest to list.
const QUOTE_MINTS: [&str; 3] = [
    "So11111111111111111111111111111111111111112",
    "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v",
    "Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB",
];

/// Full-universe pool discovery. Every discovery tick diffs the chain's own pool set against
/// what `pools` already holds (`scoring_universe`): an address on-chain but not in the
/// database is onboarded with a one-off full account read (mints and static parameters,
/// which a zero-slice `getProgramAccounts` scan cannot supply); an address already known has
/// its `tvl_usd`/`is_blacklisted`/`launchpad` cache refreshed from the flow-metrics source.
/// An address in the database but no longer seen on-chain is logged, not deleted -- see the
/// warning below.
pub struct DiscoveryWorker {
    pool: PgPool,
    source: Arc<dyn Source>,
    interval: std::time::Duration,
    batch_size: usize,
}

impl DiscoveryWorker {
    pub fn new(
        pool: PgPool,
        source: Arc<dyn Source>,
        interval: std::time::Duration,
        batch_size: usize,
    ) -> Self {
        Self {
            pool,
            source,
            interval,
            batch_size,
        }
    }

    async fn onboard_new_pools(
        &self,
        addresses: Vec<Pubkey>,
        flow: &HashMap<Pubkey, FlowMetrics>,
    ) -> eyre::Result<usize> {
        if addresses.is_empty() {
            return Ok(0);
        }

        let watch_set = WatchSet {
            pools: addresses.clone(),
        };
        let mut stream = self.source.state_stream(watch_set).take(addresses.len());

        let mut onboarded = 0usize;
        while let Some(update) = stream.next().await {
            let Some(state) = update.lb_pair else {
                tracing::warn!(pool = %update.pool, "New pool has no decodable LbPair yet, skipping");
                continue;
            };

            let market = flow.get(&update.pool);
            let meta = PoolMetadata {
                tvl_usd: market.and_then(|m| usd(m.tvl)),
                is_blacklisted: market.is_some_and(|m| m.is_blacklisted),
                launchpad: market.and_then(|m| m.launchpad.clone()),
                created_at: market
                    .and_then(|m| m.created_at)
                    .unwrap_or_else(|| unix_to_datetime(update.block_time)),
                updated_at: Utc::now(),
            };
            let (shared, params) = pool_rows(&update.pool, &state, &meta)?;

            upsert_lb_pool(&self.pool, &shared, &params)
                .await
                .wrap_err_with(|| format!("Onboarding pool {}", update.pool))?;

            onboarded += 1;
        }

        Ok(onboarded)
    }

    async fn refresh_known_pools(
        &self,
        existing: &HashMap<String, PoolForScoring>,
        flow: &HashMap<Pubkey, FlowMetrics>,
    ) -> eyre::Result<usize> {
        let now = Utc::now();
        let mut refreshed = 0usize;
        for row in flow.values() {
            let address = row.pool.to_string();
            let Some(prior) = existing.get(&address) else {
                continue;
            };

            // Everything not overwritten here (mints, base fee, protocol share, activation,
            // timestamps) is preserved from the row already on disk -- this refresh only
            // touches the fields the flow-metrics source is actually authoritative for.
            let refreshed_row = NewPool {
                pool_address: address,
                venue: prior.venue,
                token_x: prior.token_x.clone(),
                token_y: prior.token_y.clone(),
                base_fee_bps: prior.base_fee_bps,
                protocol_share_bps: prior.protocol_share_bps,
                tvl_usd: usd(row.tvl),
                status: prior.status,
                creator: None,
                activation_point: prior.activation_point,
                created_at: prior.created_at,
                first_liquidity_at: prior.first_liquidity_at.or(row.created_at),
                is_blacklisted: row.is_blacklisted,
                launchpad: row.launchpad.clone(),
                tags: Vec::new(),
                updated_at: now,
            };

            upsert_pool(&self.pool, &refreshed_row)
                .await
                .wrap_err_with(|| format!("Refreshing pool {}", refreshed_row.pool_address))?;
            refreshed += 1;
        }

        Ok(refreshed)
    }

    /// Stores this sweep's flow for every known pool that is watched or traded in the last
    /// day, plus a price snapshot for the unwatched ones, which nothing else observes.
    async fn record_flow(
        &self,
        existing: &HashMap<String, PoolForScoring>,
        flow: &HashMap<Pubkey, FlowMetrics>,
        slots: &HashMap<Pubkey, u64>,
        observed_at: DateTime<Utc>,
    ) -> eyre::Result<()> {
        let mut flow_rows = Vec::new();
        let mut snapshots = Vec::new();
        for row in flow.values() {
            let Some(known) = existing.get(&row.pool.to_string()) else {
                continue;
            };
            let watched = known.tier == tier::WATCHED;
            if !watched && row.volume.h24 <= 0.0 {
                continue;
            }
            flow_rows.push(flow_row(row, observed_at));
            if !watched {
                let slot = slots.get(&row.pool).copied().unwrap_or(0);
                snapshots.extend(snapshot_from_flow(row, slot, observed_at));
            }
        }
        insert_pool_flow_snapshots(&self.pool, &flow_rows).await?;
        insert_pool_state(&self.pool, &snapshots, &[]).await
    }

    /// Reads mint accounts that were never read or have gone stale, then applies this sweep's
    /// prices and labels to every mint that has a row.
    async fn refresh_tokens(&self, flow: &HashMap<Pubkey, FlowMetrics>) -> eyre::Result<()> {
        let now = Utc::now();
        let stale_before = now - chrono::Duration::hours(MINT_MAX_AGE_HOURS);
        let mints: Vec<Pubkey> = mints_to_refresh(&self.pool, stale_before, MINTS_PER_TICK)
            .await?
            .iter()
            .filter_map(|m| m.parse().ok())
            .collect();
        for info in self.source.mint_accounts(&mints).await? {
            upsert_mint(&self.pool, &mint_row(&info, now)).await?;
        }

        let tokens: HashMap<Pubkey, TokenMarketUpdate> = flow
            .values()
            .flat_map(|f| f.token_x.iter().chain(&f.token_y))
            .map(|t| (t.mint, token_market_row(t)))
            .collect();
        let tokens: Vec<TokenMarketUpdate> = tokens.into_values().collect();
        update_token_market(&self.pool, &tokens, now).await?;
        Ok(())
    }

    /// Looks up the largest holders of watched pools' tokens.
    async fn refresh_holders(&self) -> eyre::Result<()> {
        let now = Utc::now();
        let stale_before = now - chrono::Duration::hours(MINT_MAX_AGE_HOURS);
        let mints = holders_to_refresh(
            &self.pool,
            stale_before,
            &QUOTE_MINTS.map(str::to_string),
            HOLDER_CHECKS_PER_TICK,
        )
        .await?;

        let mut failed = 0usize;
        let mut last_error = None;
        for mint in &mints {
            let shares = match self.source.holder_shares(mint.parse()?).await {
                Ok(shares) => Some((shares.top1, shares.top10)),
                Err(e) => {
                    failed += 1;
                    last_error = Some(e);
                    None
                }
            };
            record_holder_check(&self.pool, mint, shares, now).await?;
        }
        if let Some(e) = last_error {
            tracing::warn!(
                error = ?e,
                failed,
                tried = mints.len(),
                "Holder lookups failed; does the RPC endpoint allow getTokenLargestAccounts?"
            );
        }
        Ok(())
    }

    async fn tick(&self) -> eyre::Result<()> {
        let existing_rows = scoring_universe(&self.pool, storage::types::venue::BIN_AMM)
            .await
            .wrap_err_with(|| "Loading the known pool universe")?;
        let existing: HashMap<String, PoolForScoring> = existing_rows
            .into_iter()
            .map(|r| (r.pool_address.clone(), r))
            .collect();

        let discovered = self
            .source
            .discover_pools()
            .await
            .wrap_err_with(|| "Discovering pools")?;
        let slots: HashMap<Pubkey, u64> = discovered
            .iter()
            .map(|p| (p.address, p.discovered_at_slot))
            .collect();
        let discovered_set: HashSet<String> = slots.keys().map(|p| p.to_string()).collect();

        let missing = existing
            .keys()
            .filter(|addr| !discovered_set.contains(*addr))
            .count();
        if missing > 0 {
            // Detected, not repaired: an address in the database but absent from a fresh gPA
            // scan could mean the pool closed, or a transient RPC gap, or (if this ever
            // happens at scale) a filter regression. None of those should be resolved by
            // silently dropping the row.
            tracing::warn!(
                count = missing,
                "Pools previously onboarded are no longer visible in the chain scan"
            );
        }

        // Without flow, onboarding still proceeds; it just loses the volume ordering.
        let addresses: Vec<Pubkey> = slots.keys().copied().collect();
        let flow: HashMap<Pubkey, FlowMetrics> = match self.source.flow_metrics(&addresses).await {
            Ok(rows) => rows.into_iter().map(|f| (f.pool, f)).collect(),
            Err(e) => {
                tracing::error!(error = ?e, "Fetching flow metrics failed, continuing without");
                HashMap::new()
            }
        };
        let observed_at = Utc::now();

        // Most pools never trade, so the busiest ones are onboarded first.
        let mut new_addresses: Vec<Pubkey> = addresses
            .into_iter()
            .filter(|p| !existing.contains_key(&p.to_string()))
            .collect();
        let volume = |p: &Pubkey| flow.get(p).map_or(0.0, |f| f.volume.h24);
        new_addresses.sort_by(|a, b| volume(b).total_cmp(&volume(a)));
        new_addresses.truncate(self.batch_size);

        self.record_flow(&existing, &flow, &slots, observed_at)
            .await
            .wrap_err_with(|| "Recording pool flow")?;
        let onboarded = self.onboard_new_pools(new_addresses, &flow).await?;
        let refreshed = self.refresh_known_pools(&existing, &flow).await?;
        self.refresh_tokens(&flow)
            .await
            .wrap_err_with(|| "Refreshing tokens")?;
        self.refresh_holders()
            .await
            .wrap_err_with(|| "Refreshing holders")?;

        tracing::info!(
            discovered = discovered.len(),
            known = existing.len(),
            onboarded,
            refreshed,
            missing,
            "Discovery sweep complete"
        );

        Ok(())
    }
}

#[async_trait]
impl Worker for DiscoveryWorker {
    fn name(&self) -> &'static str {
        "discovery"
    }

    async fn run(&self, ct: CancellationToken) -> eyre::Result<()> {
        tick_loop(ct, self.interval, || self.tick()).await;
        Ok(())
    }
}
