# riffle

[![ci](https://github.com/defi0x1/riffle/actions/workflows/ci.yml/badge.svg)](https://github.com/defi0x1/riffle/actions/workflows/ci.yml)
![status: in development](https://img.shields.io/badge/status-in%20development-orange)

![riffle alerts in Telegram: a pool now qualifies, a pool is no longer worth it, a position is out of range](docs/assets/hero.svg)

**That 400% APR pool might be losing you money.**

APR shows what a pool pays. It hides what you lose when the price moves against you. In one study of
WETH/USD pools on Base,
[only about one in six liquidity providers avoided a loss](https://arxiv.org/abs/2604.22069).

riffle puts both sides in one number: **expected fees over expected loss**. It scores Solana pools
around the clock, messages you on Telegram when one is worth entering, and messages you again when it
is time to leave.

> **In active development. Not officially launched.** riffle is an experiment, and things will change
> or break. Do not use it with real funds: there has been no external audit, and default thresholds are
> not calibrated. Alerts and `/track` are landing next. See [Status](#status).

## Why riffle

**It ranks on what you keep.** Fees are weighed against the loss that price movement is expected to
cause, after the protocol's cut. A pool with huge volume and a wild price can rank below a quiet one.

**It catches pools while they are heating up.** Every pool is scored over 5 minutes, 10 minutes,
1 hour, 4 hours and 24 hours. Strong at one hour but weak at twenty-four? It is
just warming up. The reverse is fading.

**It tells you when to leave.** Most tools help you get in. riffle also alerts you when a pool stops
qualifying, and when the price leaves your range and your position stops earning.

**It checks the token first.** A pool does not qualify if someone can still mint more of the token or
freeze your balance. USDC and USDT are the only exceptions.

**It shows its work.** `/why` lists every check behind a decision, with the value it saw and the
threshold it had to meet.

**It keeps score on itself.** Picks are followed as paper positions, and `/track` reports how they
turned out, losers included.

**Your keys stay with you.** Your wallet is created on your device and encrypted with your
passphrase. The server never sees the key.

## What you can do from Telegram

| Command | What you get |
|---|---|
| `/potential` | Pools that qualify right now |
| `/top` | The most active pools |
| `/volume` | Pools trading the most for their size |
| `/pool` | One pool across all five timeframes |
| `/why` | Every check behind a decision, passed or failed |
| `/track` | How past picks turned out on paper (coming next) |
| `/watch`, `/mute` | Follow a pool closely, or silence it |
| `/positions` | Your open positions |
| `/open`, `/add`, `/remove`, `/claim`, `/close` | A proposal to review and sign in the Mini App |

The chat can never move funds. It proposes. The Mini App checks the transaction on your device,
simulates it, and only then asks for your passphrase.

## How it works

```
   every pool ──▶ screen ──▶ watch closely ──▶ rank ──▶ alert ──▶ keep score
                 estimated   real liquidity    fees vs            on paper
                 liquidity   measured          expected loss
```

riffle screens every pool it indexes, then measures the promising ones from their real on-chain
liquidity. Only measured pools can trigger an alert. Some of the watch list is reserved for pools it
has never measured, so a new one is not hidden by a bad first estimate.

It is written in Rust on TimescaleDB, and reads Solana over plain RPC or a Geyser stream.

## Status

riffle is experimental and still being built. There has been no official launch.

| Area | State |
|---|---|
| Ranking | Built, and tested against a real database. Default thresholds are uncalibrated placeholders. |
| Token checks | Mint and freeze authority, token extensions, pool status and age. Holder concentration, wash trading and whether a token can be sold are not checked yet. |
| Alerts and `/track` | Built and in review ([#14](https://github.com/defi0x1/riffle/pull/14), [#15](https://github.com/defi0x1/riffle/pull/15)). Not in `main` yet. |
| Track record | Measured on paper. No results are published yet. |
| Mini App transactions | Built and simulated before signing. Not proven end to end with real funds. |
| Balances and profit | `/balance` and `/profit` exist, but their data is not collected yet. |
| Venues | One bin AMM on Solana today. |

## Learn more

- [Architecture](docs/architecture.md): how pools go from chain data to a ranking
- [Security](docs/security.md): who holds the keys, and what the server never sees
- [Telegram bot](docs/telegram.md): every command and alert
- [Venues](docs/venues.md): what adding another venue takes
- [Operations](docs/operations.md) and [configuration](docs/configuration.md): for operators
