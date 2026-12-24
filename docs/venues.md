# Venues

One venue is implemented: a bin AMM on Solana, where liquidity sits in discrete price bins
and only the active bin earns fees. No other venue has any code behind it. This page says what
is shared, what is specific to that venue, and what a second one would need.

## Two separate axes

- **Source** (`libraries/source`): how data arrives, RPC polling or a Geyser stream.
- **Venue** (`libraries/lb_math/src/ranking.rs`): which kind of AMM produced it, and how its
  liquidity is shaped.

They vary independently.

## What is shared

The ranking metric is one expression:

```
R = 2 * f_hat * tau_a * geometry * (1 - protocol_share) / sigma_d^2
```

Forecast fee, turnover, protocol share and daily volatility mean the same thing on any AMM.
Only `geometry` changes. The engine's volatility, regime, risk-gate, sizing and trigger stages
take plain numbers and never see a venue type. `indicators_*`, `signals`, `rationale`,
`paper_positions` and `outcomes` carry a `venue` column and need no venue-specific join.

## What is specific

The `Venue` trait supplies the fee rate, the turnover base (for a bin AMM, liquidity in the
active bin), the geometry term (the bin step) and any extra gates. `BinAmm` is the only
implementation. `VenueId::RangeAmm` is a reserved name with nothing behind it.

In storage, `pools` holds what every venue has. `lb_pool_params`, `lb_pool_state`, `bin_states`
and `active_bin_snapshots` hold what only a bin AMM has.

## What a second venue would need

1. Its own satellite tables, account decoder and `Venue` implementation.
2. Venue-aware queries. `scoring_universe`, `pool_detail`, `watch_set` and
   `paper_position_lifecycle` join `lb_pool_params` directly, so a pool without a row there is
   dropped. `rollup_source` uses a `LEFT JOIN` and would return nulls.
3. A wider ingestion type. `StateUpdate` carries decoded bin-AMM accounts.
4. A fix in `organic_flow`, which reads the bin step directly instead of asking the `Venue`.
5. A venue argument in the binaries, which currently pass `venue::BIN_AMM` as a constant.

The approach assumes some liquidity is active and some is not. For a full-range pool the
turnover base is just TVL, and the metric says little beyond that.
