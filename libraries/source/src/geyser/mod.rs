mod coalesce;
mod connection;
mod discovery;
mod events;
mod filters;
mod state;

use async_trait::async_trait;
use futures::stream::BoxStream;
use solana_sdk::pubkey::Pubkey;

use crate::{
    Capabilities, ChainEvent, EventFilter, FlowMetrics, GeyserConfig, HolderShares, MintInfo,
    PoolMeta, RpcConfig, Source, StateUpdate, WatchSet, rpc::RpcSource,
};

pub struct GeyserSource {
    config: GeyserConfig,
    // Prices, USD flow and mint accounts are not in the subscription.
    rpc: RpcSource,
}

impl GeyserSource {
    pub fn new(config: GeyserConfig, rpc: RpcConfig) -> eyre::Result<Self> {
        // Fail at construction, not on first stream use: a missing endpoint or an
        // unparseable commitment level should surface at startup.
        connection::ConnectionConfig::new(&config)?;
        filters::parse_commitment(&config.geyser_commitment)?;
        Ok(Self {
            config,
            rpc: RpcSource::new(rpc)?,
        })
    }
}

#[async_trait]
impl Source for GeyserSource {
    async fn discover_pools(&self) -> eyre::Result<Vec<PoolMeta>> {
        discovery::discover_pools(&self.config).await
    }

    fn state_stream(&self, watched: WatchSet) -> BoxStream<'_, StateUpdate> {
        state::state_stream(&self.config, watched)
    }

    fn event_stream(&self, filter: EventFilter) -> BoxStream<'_, ChainEvent> {
        events::event_stream(&self.config, filter)
    }

    async fn flow_metrics(&self, pools: &[Pubkey]) -> eyre::Result<Vec<FlowMetrics>> {
        self.rpc.flow_metrics(pools).await
    }

    async fn mint_accounts(&self, mints: &[Pubkey]) -> eyre::Result<Vec<MintInfo>> {
        self.rpc.mint_accounts(mints).await
    }

    async fn holder_shares(&self, mint: Pubkey) -> eyre::Result<HolderShares> {
        self.rpc.holder_shares(mint).await
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            swap_level_events: true,
            own_flow_metrics: false,
            push_latency: true,
            buy_sell_split: true,
        }
    }
}
