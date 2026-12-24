mod domain;
pub use domain::*;

mod config;
pub use config::*;

mod bin_array;

pub mod geyser;
pub mod rpc;

use async_trait::async_trait;
use futures::stream::BoxStream;
use solana_sdk::pubkey::Pubkey;

/// Ingestion is behind this trait so the same downstream pipeline runs on either backend.
/// RPC and Geyser write identical domain types; only how each one is produced differs.
#[async_trait]
pub trait Source: Send + Sync {
    /// Enumerate the pool universe. RPC: a zero-slice `getProgramAccounts` scan on a slow
    /// timer. Geyser: the same scan once at startup, then `LbPairCreate` events live.
    async fn discover_pools(&self) -> eyre::Result<Vec<PoolMeta>>;

    /// Pool + bin state for the watched (tier-1) set. RPC: grouped `getMultipleAccounts`
    /// batches on a timer. Geyser: an account subscription, pushed on change.
    fn state_stream(&self, watched: WatchSet) -> BoxStream<'_, StateUpdate>;

    /// Swap, liquidity and fee-parameter events. RPC has no affordable way to produce
    /// these (it would mean a signature walk per pool) and returns an empty stream. Geyser
    /// decodes them from a full transaction subscription.
    fn event_stream(&self, filter: EventFilter) -> BoxStream<'_, ChainEvent>;

    /// Flow metrics (volume, fees, TVL) and token prices, from the public data API on either
    /// backend: decoded events carry raw token amounts, not USD.
    async fn flow_metrics(&self, pools: &[Pubkey]) -> eyre::Result<Vec<FlowMetrics>>;

    /// Mint accounts, read from the chain. A mint that is missing or does not decode is left
    /// out of the result, so the caller can tell "not checked" from "checked and clean".
    async fn mint_accounts(&self, mints: &[Pubkey]) -> eyre::Result<Vec<MintInfo>>;

    /// How much of a mint's supply its largest wallets hold. Many public RPC endpoints refuse
    /// this call, so an error is routine and means "not measured".
    async fn holder_shares(&self, mint: Pubkey) -> eyre::Result<HolderShares>;

    fn capabilities(&self) -> Capabilities;
}
