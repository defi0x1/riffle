-- Market data the chain cannot supply cheaply: token prices, and per-pool volume, fees and TVL
-- as reported by the market-data API.

-- A tokens row exists only once the mint account itself has been read, so an absent row means
-- "mint not checked", never "mint is clean". Market fields only ever update an existing row.
ALTER TABLE tokens
    ADD COLUMN price_usd        DOUBLE PRECISION,
    ADD COLUMN price_updated_at TIMESTAMPTZ;

-- One row per pool per discovery sweep. The window columns are trailing 30-minute totals as of
-- ts, not per-sweep deltas; the rollup scales them down to its own bucket width.
CREATE TABLE pool_flow_snapshots (
    ts                    TIMESTAMPTZ NOT NULL,
    pool_address          TEXT NOT NULL REFERENCES pools (pool_address),
    tvl_usd               NUMERIC(38,18),
    volume_30m_usd        NUMERIC(38,18),
    fees_30m_usd          NUMERIC(38,18),
    protocol_fees_30m_usd NUMERIC(38,18),
    PRIMARY KEY (pool_address, ts)
);

SELECT create_hypertable(
    'pool_flow_snapshots', 'ts',
    chunk_time_interval => INTERVAL '1 day'
);

-- Raw observations: the rollups built from them are what is kept.
ALTER TABLE pool_flow_snapshots SET (
    timescaledb.compress,
    timescaledb.compress_segmentby = 'pool_address',
    timescaledb.compress_orderby = 'ts DESC'
);
SELECT add_compression_policy('pool_flow_snapshots', INTERVAL '7 days');
SELECT add_retention_policy('pool_flow_snapshots', INTERVAL '30 days');
