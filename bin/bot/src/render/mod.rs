mod escape;
mod paginate;

pub use escape::{escape_code_span, escape_markdown_v2};
pub use paginate::{MESSAGE_LIMIT, paginate};

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;

use storage::queries::{
    IngestHealthStatus, LatestConfig, OutcomeSummary, PoolDetail, PoolRanking, PoolSummary,
    PositionRange, PositionRow, PositionValuationRow, RationaleItem, SignalAlert,
    SignalWithRationale, VolumeRanking, WalletBalanceRow, WalletRow,
};
use storage::types::{Timeframe, quality, tier};
use storage::write::{IndicatorRow, RegisterWalletOutcome};

// Every helper below takes raw, unescaped text and returns something already safe to drop
// into a MarkdownV2 message. `escape_markdown_v2` is never applied a second time to their
// output, and it is never applied to text that already contains a `*`/`` ` `` marker we put
// there on purpose -- mixing the two is how a message ends up double-escaped or broken.
fn bold(text: &str) -> String {
    format!("*{}*", escape_markdown_v2(text))
}

fn code(text: &str) -> String {
    format!("`{}`", escape_code_span(text))
}

fn plain(text: &str) -> String {
    escape_markdown_v2(text)
}

// Fixed wording around already-escaped parts. A bare `format!` would leave a `.` or `(` in the
// wording unescaped, and Telegram rejects the whole message for one of those.
fn fill(template: &str, parts: &[String]) -> String {
    let mut wording = template.split("{}").map(escape_markdown_v2);
    let mut out = wording.next().unwrap_or_default();
    for (part, text) in parts.iter().zip(wording) {
        out.push_str(part);
        out.push_str(&text);
    }
    out
}

fn fmt_f64(v: Option<f64>, decimals: usize) -> String {
    match v {
        Some(v) => format!("{v:.decimals$}"),
        None => "n/a".to_string(),
    }
}

fn fmt_i64(v: Option<i64>) -> String {
    v.map(|v| v.to_string())
        .unwrap_or_else(|| "n/a".to_string())
}

fn fmt_i32(v: Option<i32>) -> String {
    v.map(|v| v.to_string())
        .unwrap_or_else(|| "n/a".to_string())
}

// Generic over Decimal/etc so this module never has to name a numeric type it does not
// otherwise depend on -- it just needs whatever storage handed back to be Display.
fn fmt_opt<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map(|v| v.to_string())
        .unwrap_or_else(|| "n/a".to_string())
}

fn quality_label(q: &str) -> &'static str {
    match q {
        quality::MEASURED => "A measured",
        quality::ESTIMATED => "B estimated",
        _ => "unknown quality",
    }
}

fn pair(token_x: &str, token_y: &str) -> String {
    format!("{}/{}", code(token_x), code(token_y))
}

pub fn render_refusal() -> String {
    plain("this chat is not on the allow-list, so nothing here answers to it.")
}

pub fn render_parse_error(err: &clap::Error) -> String {
    format!(
        "{}\n{}",
        bold("could not parse that command"),
        code(&err.to_string())
    )
}

pub fn render_internal_error() -> String {
    plain("that command failed unexpectedly; nothing was applied. Check the logs.")
}

pub fn render_not_found(address: &str) -> String {
    fill("no pool found at {}.", &[code(address)])
}

// Ranked by the reproduced venue activity score, not gate-filtered -- this is "what is
// hot", not a suggestion, so it carries no threshold to state.
pub fn render_top(rows: &[PoolRanking], tf: Timeframe) -> String {
    let mut out = format!(
        "{}\n{}\n\n",
        bold(&format!("Top pools ({})", tf.as_str())),
        plain("ranked by top_score (venue activity); not gate-filtered")
    );

    if rows.is_empty() {
        out.push_str(&plain("no ranked pools for this timeframe yet."));
        return out;
    }

    for (i, row) in rows.iter().enumerate() {
        out.push_str(&fill(
            "{}. {}\n   top_score {}  r_org {}  fee/tvl {}  [{}]\n",
            &[
                (i + 1).to_string(),
                pair(&row.token_x, &row.token_y),
                code(&fmt_f64(row.top_score, 3)),
                code(&fmt_f64(row.r_org, 2)),
                code(&fmt_f64(row.fee_tvl, 4)),
                plain(quality_label(&row.quality)),
            ],
        ));
        out.push_str(&format!("   {}\n", code(&row.pool_address)));
    }

    out
}

// Ranked by raw volume_usd from volume_ranked_pools, with the bucket-over-bucket vol_change
// riding along in the same row -- no re-sorting and no per-row detail fetch needed here.
pub fn render_volume(rows: &[VolumeRanking], tf: Timeframe) -> String {
    let mut out = format!(
        "{}\n{}\n\n",
        bold(&format!("Volume ranking ({})", tf.as_str())),
        plain("ranked by volume; not gate-filtered")
    );

    if rows.is_empty() {
        out.push_str(&plain("no ranked pools for this timeframe yet."));
        return out;
    }

    for (i, row) in rows.iter().enumerate() {
        out.push_str(&fill(
            "{}. {}\n   volume {}  change vs previous bucket {}  [{}]\n",
            &[
                (i + 1).to_string(),
                pair(&row.token_x, &row.token_y),
                code(&fmt_opt(row.volume_usd)),
                code(&fmt_f64(row.vol_change, 3)),
                plain(quality_label(&row.quality)),
            ],
        ));
        out.push_str(&format!("   {}\n", code(&row.pool_address)));
    }

    out
}

// The one ranking that is a suggestion rather than a listing, so every row states the
// threshold it cleared: r_org above the same min_r_org the query itself filtered on. A muted
// pool still appears -- muting suppresses alerts, not the ranking itself -- but is tagged so
// a suggestion for something the operator asked to stay quiet about cannot be mistaken for
// an active recommendation.
pub fn render_potential(rows: &[(PoolRanking, bool)], tf: Timeframe, min_r_org: f64) -> String {
    let mut out = format!(
        "{}\n{}\n\n",
        bold(&format!("Potential ({})", tf.as_str())),
        plain("gate-filtered: quality-A only, r_org at or above breakeven")
    );

    if rows.is_empty() {
        out.push_str(&plain(
            "nothing clears the gate right now. Try /why on a specific pool to see the closest misses.",
        ));
        return out;
    }

    for (i, (row, muted)) in rows.iter().enumerate() {
        let muted_tag = if *muted { "  [MUTED]" } else { "" };
        out.push_str(&fill(
            "{}. {}\n   r_org {} >= {} (breakeven {})  fee/tvl {}  [{}]{}\n",
            &[
                (i + 1).to_string(),
                pair(&row.token_x, &row.token_y),
                code(&fmt_f64(row.r_org, 2)),
                code(&format!("{min_r_org:.2}")),
                code("1.0"),
                code(&fmt_f64(row.fee_tvl, 4)),
                plain(quality_label(&row.quality)),
                plain(muted_tag),
            ],
        ));
        out.push_str(&format!("   {}\n", code(&row.pool_address)));
    }

    out
}

pub fn render_pool_detail(detail: &PoolDetail) -> String {
    let p = &detail.pool;
    let tier_label = if p.tier == tier::WATCHED {
        "watched"
    } else {
        "universe"
    };

    let summary = fill(
        "{}  bin_step {}  base fee {} bps  tier {}  tvl {}",
        &[
            pair(&p.token_x, &p.token_y),
            code(&p.bin_step.to_string()),
            code(&p.base_fee_bps.to_string()),
            code(tier_label),
            code(
                &p.tvl_usd
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "n/a".to_string()),
            ),
        ],
    );
    let mut out = format!(
        "{}\n{}\n{}\n\n",
        bold("Pool"),
        code(&p.pool_address),
        summary
    );

    for (label, row) in [
        ("5m", &detail.m5),
        ("10m", &detail.m10),
        ("1h", &detail.h1),
        ("4h", &detail.h4),
        ("24h", &detail.h24),
    ] {
        out.push_str(&render_indicator_line(label, row));
    }

    out
}

fn render_indicator_line(label: &str, row: &Option<IndicatorRow>) -> String {
    match row {
        None => format!("{}: no data yet\n", bold(label)),
        Some(r) => fill(
            "{} [{}]: r_org {}  fee/tvl {}  vol/tvl {}  regime {}\n",
            &[
                bold(label),
                plain(quality_label(&r.quality)),
                code(&fmt_f64(r.r_org, 2)),
                code(&fmt_f64(r.fee_tvl, 4)),
                code(&fmt_f64(r.vol_tvl, 4)),
                code(r.regime.as_deref().unwrap_or("n/a")),
            ],
        ),
    }
}

// /why has to explain silence as well as noise: a pool with no signal at all did not fail a
// threshold, it was simply never scored -- a materially different statement, so it gets a
// different message rather than being folded into "no rationale".
pub fn render_why(address: &str, signal: Option<&SignalWithRationale>) -> String {
    let mut out = format!("{} {}\n\n", bold("Why"), code(address));

    let Some(signal) = signal else {
        out.push_str(&plain(
            "no evaluation on record for this pool. Either it has never been promoted to \
             measured status, or scoring has not run since it was -- a screening-only \
             (quality B) pool is never gated into a signal.",
        ));
        return out;
    };

    out.push_str(&format!(
        "kind {}  timeframe {}  regime {}\n\n",
        code(&signal.kind),
        code(&signal.timeframe),
        code(signal.regime.as_deref().unwrap_or("n/a")),
    ));

    if signal.items.is_empty() {
        out.push_str(&plain(
            "no evaluated conditions were recorded for this signal.",
        ));
        return out;
    }

    for item in &signal.items {
        out.push_str(&render_rationale_line(item));
    }

    out
}

fn render_rationale_line(item: &RationaleItem) -> String {
    let mark = if item.passed { "PASS" } else { "FAIL" };
    let mut line = format!(
        "{} {}: observed {} {} threshold {}",
        mark,
        plain(&item.signal),
        code(item.observed.as_deref().unwrap_or("n/a")),
        code(item.cmp.as_deref().unwrap_or("cmp")),
        code(item.threshold.as_deref().unwrap_or("n/a")),
    );
    if let Some(note) = &item.note {
        line.push_str(&format!(" note: {}", plain(note)));
    }
    line.push('\n');
    line
}

pub fn render_watch_promoted(address: &str) -> String {
    fill(
        "{} is now watched (tier-1, measured indicators from the next tick).",
        &[code(address)],
    )
}

pub fn render_watch_already_watched(address: &str) -> String {
    fill("{} is already watched.", &[code(address)])
}

pub fn render_watch_not_watched(address: &str) -> String {
    fill(
        "{} is not currently watched (nothing to release).",
        &[code(address)],
    )
}

pub fn render_watch_released(address: &str) -> String {
    fill("{} released back to screening-only.", &[code(address)])
}

pub fn render_watch_exempt(address: &str) -> String {
    fill(
        "{} has an open position, paper or real, and stays watched until it closes -- \
         releasing it now would stop its price updates.",
        &[code(address)],
    )
}

pub fn render_mute(address: &str, until: DateTime<Utc>) -> String {
    fill(
        "{} muted until {} UTC.",
        &[
            code(address),
            code(&until.format("%Y-%m-%d %H:%M").to_string()),
        ],
    )
}

pub fn render_signal_alerts(alerts: &[SignalAlert]) -> String {
    let mut out = String::new();
    for alert in alerts {
        let (title, note) = if alert.kind == "POTENTIAL" {
            ("Now qualifies", "expected fees over expected loss")
        } else {
            (
                "No longer worth it",
                "an exit condition held long enough to count",
            )
        };
        out.push_str(&fill(
            "{} {}\nr_org {} {}\n{}\n\n",
            &[
                bold(title),
                pair(&alert.token_x, &alert.token_y),
                code(&fmt_f64(alert.r_org, 2)),
                plain(&format!("({note})")),
                code(&alert.pool_address),
            ],
        ));
    }
    out.push_str(&plain(
        "/why <address> for the full reasoning, /mute <address> 24h to silence a pool, /track for \
         how past picks did.",
    ));
    out
}

pub fn render_range_alerts(positions: &[PositionRange]) -> String {
    let mut out = format!("{}\n\n", bold("Out of range: no longer earning fees"));
    for p in positions {
        out.push_str(&fill(
            "{}\n{}\nactive bin {}, your range {}, since {} UTC\n\n",
            &[
                pair(&p.token_x, &p.token_y),
                code(&p.position_address),
                code(&p.active_bin.to_string()),
                code(&format!("{} - {}", p.lower_bin, p.upper_bin)),
                code(&p.since.format("%Y-%m-%d %H:%M").to_string()),
            ],
        ));
    }
    out.push_str(&plain(
        "/close <position> proposes closing it; you review and sign in the Mini App. You will not \
         be told again unless it returns to range and leaves once more.",
    ));
    out
}

/// Below this many scored results a win rate is mostly luck, and the message says so.
const MIN_MEANINGFUL_RESULTS: i64 = 30;

fn fmt_usd(v: Decimal) -> String {
    let sign = if v.is_sign_negative() && !v.is_zero() {
        "-"
    } else {
        ""
    };
    format!("{sign}${:.2}", v.abs())
}

fn fmt_pct(v: Option<f64>) -> String {
    v.map(|v| format!("{:.0}%", v * 100.0))
        .unwrap_or_else(|| "n/a".to_string())
}

pub fn render_track(rows: &[OutcomeSummary], days: u16) -> String {
    let mut out = format!(
        "{}\n{}\n\n",
        bold(&format!("Track record ({days}d)")),
        plain("paper positions, no real funds; every finished pick counts, losers included"),
    );

    if rows.is_empty() {
        out.push_str(&plain("no finished paper positions in this window yet."));
        return out;
    }

    for row in rows {
        let fees = row.fees_usd.unwrap_or_default();
        let loss = row.loss_usd.unwrap_or_default();
        let net = fees - loss;
        let net_pct = row
            .size_usd
            .filter(|size| !size.is_zero())
            .map(|size| format!(" ({:.2}%)", net / size * Decimal::ONE_HUNDRED))
            .unwrap_or_default();
        out.push_str(&fill(
            "{}: {} of {} covered their loss ({})\n   net {}  = fees {} - loss {}\n   \
             fees predicted {}  time in range {}\n",
            &[
                bold(&format!("after {}", row.horizon)),
                code(&row.hits.to_string()),
                code(&row.scored.to_string()),
                code(&fmt_pct(row.hit_rate)),
                code(&format!("{}{net_pct}", fmt_usd(net))),
                code(&fmt_usd(fees)),
                code(&fmt_usd(loss)),
                code(
                    &row.fees_predicted_usd
                        .map(fmt_usd)
                        .unwrap_or_else(|| "n/a".to_string()),
                ),
                code(&fmt_pct(row.avg_time_in_range)),
            ],
        ));
        if row.scored < MIN_MEANINGFUL_RESULTS {
            out.push_str(&format!(
                "   {}\n",
                plain("too few results to judge the ranking on yet")
            ));
        }
        out.push('\n');
    }

    out.push_str(&plain(
        "Loss is impermanent loss against holding. Fees are estimated from pool totals. The \
         same position is counted at each horizon.",
    ));
    out
}

// config_hash is stamped on every signal at write time; latest_config surfaces the newest one
// across all pools as "what configuration is currently applied".
pub fn render_status(
    ingest: &[IngestHealthStatus],
    tier_size: usize,
    config: Option<&LatestConfig>,
) -> String {
    let mut out = format!("{}\n\n", bold("Status"));

    match config {
        Some(c) => out.push_str(&fill(
            "config: {} (as of {})\n",
            &[
                code(&c.config_hash),
                code(&c.ts.format("%Y-%m-%d %H:%M:%S").to_string()),
            ],
        )),
        None => out.push_str(&plain("config: no signals recorded yet.\n")),
    }

    out.push_str(&format!(
        "watched pools: {}\n\n",
        code(&tier_size.to_string())
    ));

    if ingest.is_empty() {
        out.push_str(&plain("no ingest health rows recorded yet."));
        return out;
    }

    for row in ingest {
        out.push_str(&fill(
            "{}: last_slot {}  slot_gap {}  decode_errors {}  write_latency {} ms  at {}\n",
            &[
                plain(&row.source),
                code(&fmt_i64(row.last_slot)),
                code(&fmt_i64(row.slot_gap)),
                code(&fmt_i32(row.decode_errors)),
                code(&fmt_i32(row.write_latency_ms)),
                code(&row.ts.format("%Y-%m-%d %H:%M:%S").to_string()),
            ],
        ));
    }

    out
}

// A fund-moving proposal always ends with the same statement of fact: this chat cannot sign
// anything, and nothing moves until the Mini App is used. Centralised so every proposal states
// it identically rather than in slightly different words each time.
fn miniapp_notice() -> String {
    plain(
        "this chat cannot sign anything. Tap the button below to review and sign this in the \
         Mini App -- nothing moves until you approve it there, and you will be sent back here \
         once it confirms.",
    )
}

fn fmt_decimal(v: Decimal) -> String {
    v.normalize().to_string()
}

fn fmt_opt_decimal(v: Option<Decimal>) -> String {
    v.map(fmt_decimal).unwrap_or_else(|| "n/a".to_string())
}

// The one place a position's live-priced state gets rendered from, since three of the four
// fund-moving proposals (and /profit) all want the same "what is this worth right now" line.
// `position_valuations` is only ever populated once a marking pass has run for the position, so
// `None` is a real, fairly common state (a just-opened position, most obviously) rather than a
// query failure -- rendered plainly rather than omitted, so a missing price is never mistaken
// for a zero one.
fn render_valuation_line(valuation: Option<&PositionValuationRow>) -> String {
    match valuation {
        None => plain(
            "no live valuation on record yet for this position -- current price and value will \
             be shown in the Mini App before you confirm.",
        ),
        Some(v) => format!(
            "as of {}: price {} / {}  value {}  in range {}\n",
            code(&v.ts.format("%Y-%m-%d %H:%M:%S").to_string()),
            code(&fmt_opt_decimal(v.price_x_usd)),
            code(&fmt_opt_decimal(v.price_y_usd)),
            code(&fmt_opt_decimal(v.value_usd)),
            code(match v.in_range {
                Some(true) => "yes",
                Some(false) => "no",
                None => "n/a",
            }),
        ),
    }
}

fn position_header(position: &PositionRow, token_pair: Option<(&str, &str)>) -> String {
    let pair_label = match token_pair {
        Some((x, y)) => pair(x, y),
        None => plain("unknown pair"),
    };
    format!(
        "{}\n{}\n{}\nbin range {}\n",
        bold("Position"),
        code(&position.position_address),
        pair_label,
        code(&format!("{} - {}", position.lower_bin, position.upper_bin)),
    )
}

pub fn render_key_material_refusal() -> String {
    format!(
        "{}\n\n{}",
        bold("refused -- this looked like a private key or seed phrase"),
        plain(
            "/wallet only ever accepts a public key; signing happens on your own device inside \
             the Mini App, and this bot and its backend never see, store, or log a private key. \
             I have not stored or logged what you just sent, but Telegram has already kept a \
             copy of it in this chat's history -- delete that message now, and treat whatever \
             key or phrase it contained as compromised: abandon it, and create or import a new \
             wallet in the Mini App instead.",
        ),
    )
}

pub fn render_needs_telegram_user() -> String {
    plain(
        "this command needs your Telegram user identity, which was not present on this \
         message (channel posts and some anonymous-admin messages do not carry one) -- send it \
         as yourself in a normal message.",
    )
}

pub fn render_wallet_invalid_pubkey() -> String {
    plain(
        "that does not look like a Solana public key (expected a base58 string, 32-44 \
         characters). If you meant to paste a private key or seed phrase, stop -- /wallet \
         never needs one; register the public key shown in the Mini App instead.",
    )
}

pub fn render_wallet_registered(pubkey: &str, outcome: &RegisterWalletOutcome) -> String {
    match outcome {
        RegisterWalletOutcome::Registered => {
            format!("{} {}", code(pubkey), plain("registered to your account."))
        }
        RegisterWalletOutcome::AlreadyOwnedByCaller => {
            format!(
                "{} {}",
                code(pubkey),
                plain("is already yours -- label refreshed.")
            )
        }
        RegisterWalletOutcome::OwnedByAnotherUser { .. } => format!(
            "{} {}",
            code(pubkey),
            plain(
                "is already registered to a different Telegram account. Its owner has to \
                 revoke it before it can be registered here.",
            )
        ),
    }
}

pub fn render_wallet_list(wallets: &[WalletRow]) -> String {
    if wallets.is_empty() {
        return render_no_wallets_registered();
    }

    let mut out = format!("{}\n\n", bold("Your wallets"));
    for w in wallets {
        let label = w.label.as_deref().unwrap_or("(no label)");
        out.push_str(&format!(
            "{}{}{}{}{}\n",
            code(&w.pubkey),
            plain(" -- "),
            plain(label),
            plain(", registered "),
            code(&w.registered_at.format("%Y-%m-%d").to_string()),
        ));
    }
    out
}

pub fn render_no_wallets_registered() -> String {
    plain(
        "no wallet registered yet. Send /wallet <pubkey> with the public key shown in the Mini App.",
    )
}

pub fn render_wallet_not_owned(pubkey: &str) -> String {
    format!(
        "{} {}",
        code(pubkey),
        plain(
            "is not registered to you. Register it first with /wallet, or use one of your own \
             registered wallets.",
        )
    )
}

pub fn render_wallets_need_selection(wallets: &[WalletRow], example: &str) -> String {
    let mut out = format!(
        "{}\n\n",
        plain("you have more than one registered wallet -- say which one:")
    );
    for w in wallets {
        out.push_str(&format!("{}\n", code(&w.pubkey)));
    }
    out.push_str(&format!("\n{} {}", plain("e.g."), code(example)));
    out
}

pub fn render_balance(wallet: &str, rows: &[WalletBalanceRow]) -> String {
    let mut out = format!("{} {}\n\n", bold("Balances for"), code(wallet));
    if rows.is_empty() {
        out.push_str(&plain(
            "no balances on record yet -- they refresh on a fixed poll cadence once a wallet \
             is registered.",
        ));
        return out;
    }
    for r in rows {
        out.push_str(&format!(
            "{}  {}  {}\n",
            code(&r.mint),
            code(&fmt_decimal(r.amount)),
            code(&fmt_opt_decimal(r.value_usd)),
        ));
    }
    out
}

pub fn render_positions(rows: &[(PositionRow, Option<(String, String)>)]) -> String {
    if rows.is_empty() {
        return plain("no open positions for this wallet.");
    }

    let mut out = format!("{}\n\n", bold("Open positions"));
    for (p, pair_opt) in rows {
        out.push_str(&position_header(
            p,
            pair_opt.as_ref().map(|(x, y)| (x.as_str(), y.as_str())),
        ));
        out.push_str(&format!(
            "opened {}\n\n",
            code(&p.opened_at.format("%Y-%m-%d %H:%M").to_string()),
        ));
    }
    out
}

pub fn render_position_not_found(address: &str) -> String {
    format!("{} {}", plain("no position found at"), code(address))
}

pub fn render_position_not_owned(address: &str) -> String {
    format!(
        "{} {}",
        code(address),
        plain("does not belong to a wallet registered to you.")
    )
}

pub fn render_position_closed(address: &str) -> String {
    format!(
        "{} {}",
        code(address),
        plain("is already closed -- there is nothing left to act on.")
    )
}

pub fn render_open_no_active_bin(pool_address: &str) -> String {
    format!(
        "{} {} {}",
        plain("no active-bin reading on record yet for"),
        code(pool_address),
        plain(
            "-- opening a position needs to know where to center the range, and none has \
             arrived from ingestion yet. Try again shortly, or check the pool with /pool \
             first.",
        ),
    )
}

pub fn render_open_bin_range_invalid(
    pool_address: &str,
    lower_bin_id: i32,
    upper_bin_id: i32,
) -> String {
    format!(
        "{}\n{}\n{}",
        bold("refused -- bin range is not valid for this pool"),
        code(pool_address),
        plain(&format!(
            "the range [{lower_bin_id}, {upper_bin_id}] falls outside what this pool's bin \
             step can price -- try a narrower width."
        )),
    )
}

// `price_lower`/`price_upper` are `None` only in the (practically unreachable, since the
// caller already checked `bin_resolvable` on both ends) case that the price ladder itself
// overflows for one of them -- `fmt_f64` renders that honestly as "n/a" rather than a zero.
pub fn render_open_proposal(
    pool: &PoolSummary,
    lower_bin_id: i32,
    upper_bin_id: i32,
    width: i32,
    price_lower: Option<f64>,
    price_upper: Option<f64>,
) -> String {
    let mut out = format!(
        "{}\n{}\n{}\n",
        bold("Open position"),
        pair(&pool.token_x, &pool.token_y),
        code(&pool.pool_address),
    );
    out.push_str(&fill(
        "bin range {} (width {})\n",
        &[
            code(&format!("{lower_bin_id} - {upper_bin_id}")),
            code(&width.to_string()),
        ],
    ));
    out.push_str(&fill(
        "price range {} - {} {}\n",
        &[
            code(&fmt_f64(price_lower, 6)),
            code(&fmt_f64(price_upper, 6)),
            plain("(token_y per token_x, raw pool units -- not decimal-adjusted or priced in USD)"),
        ],
    ));
    out.push_str(&format!("strategy {}\n\n", code("SpotBalanced")));
    out.push_str(&plain(
        "a new position account will be created for this range -- signing this opens it \
         empty; deposit into it afterward with /add.\n\n",
    ));
    out.push_str(&miniapp_notice());
    out
}

pub fn render_profit(
    position: &PositionRow,
    pair: Option<(&str, &str)>,
    deposits_usd: Decimal,
    realized_usd: Decimal,
    valuation: Option<&PositionValuationRow>,
) -> String {
    let mut out = position_header(position, pair);
    out.push('\n');

    let unrealized_usd = valuation.and_then(|v| v.value_usd).unwrap_or(Decimal::ZERO);
    let profit_usd = realized_usd + unrealized_usd - deposits_usd;

    out.push_str(&format!(
        "{}{}{}{}{}{}\n",
        plain("deposited "),
        code(&fmt_decimal(deposits_usd)),
        plain("  withdrawn/claimed "),
        code(&fmt_decimal(realized_usd)),
        plain("  current value "),
        code(&fmt_opt_decimal(valuation.and_then(|v| v.value_usd))),
    ));
    out.push_str(&format!(
        "{} {}\n",
        bold("profit (USD, realized + unrealized):"),
        code(&fmt_decimal(profit_usd)),
    ));

    if let Some(hold_usd) = valuation.and_then(|v| v.hold_value_usd) {
        let vs_hold = unrealized_usd - hold_usd;
        out.push_str(&format!(
            "{} {} {}\n",
            bold("vs. holding:"),
            code(&fmt_decimal(vs_hold)),
            plain("(value now vs. simply holding the deposited tokens)"),
        ));
    }

    out.push('\n');
    out.push_str(&render_valuation_line(valuation));
    out
}

pub fn render_add_refused_gate(pool_address: &str, signal: Option<&SignalWithRationale>) -> String {
    let mut out = format!(
        "{}\n{}\n\n",
        bold("refused -- this pool does not currently clear the risk gate"),
        code(pool_address),
    );

    let Some(signal) = signal else {
        out.push_str(&plain(
            "no evaluation on record for this pool yet, so it cannot be verified against the \
             gate -- try again once scoring has run for it.",
        ));
        return out;
    };

    if signal.kind == "POTENTIAL" {
        // Should not happen if the caller checked `kind` first, but stated plainly rather than
        // silently proceeding if this function is ever called on a passing pool.
        out.push_str(&plain("this pool currently clears the gate."));
        return out;
    }

    out.push_str(&format!(
        "{}{}{}{}\n\n",
        plain("latest evaluation: "),
        code(&signal.kind),
        plain(", timeframe "),
        code(&signal.timeframe),
    ));
    for item in &signal.items {
        out.push_str(&render_rationale_line(item));
    }
    out
}

pub fn render_add_refused_cap(
    position_address: &str,
    estimated_usd: Decimal,
    cap_usd: Decimal,
) -> String {
    format!(
        "{}\n{}\n{}{}{}{}{}",
        bold("refused -- over the per-transaction cap"),
        code(position_address),
        plain("estimated value "),
        code(&fmt_decimal(estimated_usd)),
        plain(" exceeds the configured cap "),
        code(&fmt_decimal(cap_usd)),
        plain(" -- split this into smaller adds, or ask an operator to raise the configured cap."),
    )
}

pub fn render_add_invalid_amount() -> String {
    plain("both amounts must be greater than zero.")
}

pub fn render_add_proposal(
    position: &PositionRow,
    pair: Option<(&str, &str)>,
    amount_x: Decimal,
    amount_y: Decimal,
    valuation: Option<&PositionValuationRow>,
) -> String {
    let mut out = position_header(position, pair);
    out.push_str(&format!(
        "\n{} add {} / {}\nstrategy {}\n\n",
        bold("proposed:"),
        code(&fmt_decimal(amount_x)),
        code(&fmt_decimal(amount_y)),
        code("SpotBalanced"),
    ));
    out.push_str(&render_valuation_line(valuation));
    out.push('\n');
    out.push_str(&miniapp_notice());
    out
}

pub fn render_remove_proposal(
    position: &PositionRow,
    pair: Option<(&str, &str)>,
    percent: u8,
    valuation: Option<&PositionValuationRow>,
) -> String {
    let mut out = position_header(position, pair);
    out.push_str(&format!(
        "\n{} withdraw {} of this position\n\n",
        bold("proposed:"),
        code(&format!("{percent}%")),
    ));
    out.push_str(&render_valuation_line(valuation));
    out.push('\n');
    out.push_str(&miniapp_notice());
    out
}

pub fn render_claim_proposal(
    position: &PositionRow,
    pair: Option<(&str, &str)>,
    valuation: Option<&PositionValuationRow>,
) -> String {
    let mut out = position_header(position, pair);
    out.push_str(&format!("\n{}\n\n", bold("proposed: claim accrued fees")));
    if let Some(v) = valuation {
        out.push_str(&format!(
            "uncollected fees: {} / {}\n\n",
            code(&fmt_opt_decimal(v.fees_x_uncollected)),
            code(&fmt_opt_decimal(v.fees_y_uncollected)),
        ));
    }
    out.push_str(&render_valuation_line(valuation));
    out.push('\n');
    out.push_str(&miniapp_notice());
    out
}

pub fn render_close_proposal(
    position: &PositionRow,
    pair: Option<(&str, &str)>,
    valuation: Option<&PositionValuationRow>,
) -> String {
    let mut out = position_header(position, pair);
    out.push_str(&format!(
        "\n{}\n\n",
        bold("proposed: withdraw everything and close this position"),
    ));
    out.push_str(&render_valuation_line(valuation));
    out.push('\n');
    out.push_str(&miniapp_notice());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_render_top_empty_states_it_plainly() {
        let out = render_top(&[], Timeframe::M5);
        assert!(out.contains("no ranked pools"));
    }

    #[test]
    fn test_render_why_explains_silence_when_no_signal_exists() {
        let out = render_why("addr1", None);
        assert!(out.to_lowercase().contains("no evaluation on record"));
    }

    #[test]
    fn test_render_watch_exempt_mentions_open_position() {
        let out = render_watch_exempt("addr1");
        assert!(out.contains("open position"));
    }

    #[test]
    fn test_bold_escapes_special_characters_in_header() {
        let out = bold("r_org (breakeven 1.0)");
        assert!(out.starts_with('*'));
        assert!(out.ends_with('*'));
        assert!(out.contains("r\\_org"));
        assert!(out.contains("\\(breakeven 1\\.0\\)"));
    }

    fn sample_pool_summary() -> PoolSummary {
        PoolSummary {
            pool_address: "pool_addr_1".to_string(),
            venue: storage::types::venue::BIN_AMM,
            token_x: "SOL".to_string(),
            token_y: "USDC".to_string(),
            base_fee_bps: Decimal::new(20, 0),
            protocol_share_bps: 500,
            tvl_usd: Some(Decimal::new(100_000, 0)),
            status: 0,
            tier: storage::types::tier::WATCHED,
            tier_changed_at: Some(Utc::now()),
            created_at: Utc::now(),
            first_liquidity_at: Some(Utc::now()),
            is_blacklisted: false,
            launchpad: None,
            bin_step: 25,
            base_factor: 10_000,
            collect_fee_mode: 0,
        }
    }

    fn sample_position() -> PositionRow {
        PositionRow {
            id: uuid::Uuid::nil(),
            position_address: "position_addr_1".to_string(),
            wallet_address: "wallet_addr_1".to_string(),
            pool_address: "pool_addr_1".to_string(),
            venue: storage::types::venue::BIN_AMM,
            opened_at: Utc::now(),
            entry_active_bin: Some(100),
            lower_bin: 90,
            upper_bin: 110,
            closed_at: None,
            close_reason: None,
        }
    }

    #[test]
    fn test_render_key_material_refusal_never_takes_the_message_as_input() {
        // The strongest guarantee against echoing a key back to the chat is a function that
        // structurally cannot receive the raw text in the first place.
        let out = render_key_material_refusal();
        assert!(out.to_lowercase().contains("private key or seed phrase"));
        assert!(out.to_lowercase().contains("not stored or logged"));
        assert!(out.to_lowercase().contains("compromised"));
    }

    #[test]
    fn test_render_open_proposal_states_pool_range_price_strategy_and_the_miniapp_step() {
        let out = render_open_proposal(
            &sample_pool_summary(),
            -35,
            34,
            70,
            Some(0.991_270_84),
            Some(1.008_781_97),
        );
        assert!(out.contains("pool_addr_1"));
        assert!(out.contains("SOL"));
        assert!(out.contains("USDC"));
        assert!(out.contains("-35"));
        assert!(out.contains("34"));
        assert!(out.contains("70"));
        assert!(out.contains("0.991271"));
        assert!(out.contains("1.008782"));
        assert!(out.contains("SpotBalanced"));
        assert!(out.to_lowercase().contains("new position account"));
        assert!(out.to_lowercase().contains("mini app"));
        assert!(out.to_lowercase().contains("cannot sign"));
    }

    #[test]
    fn test_render_open_proposal_reports_an_unpriceable_end_as_not_available() {
        let out = render_open_proposal(&sample_pool_summary(), -35, 34, 70, None, Some(1.0));
        assert!(out.to_lowercase().contains("n/a"));
    }

    #[test]
    fn test_render_open_no_active_bin_names_the_pool() {
        let out = render_open_no_active_bin("pool_addr_1");
        assert!(out.contains("pool_addr_1"));
        assert!(out.to_lowercase().contains("no active"));
        assert!(out.to_lowercase().contains("reading"));
    }

    #[test]
    fn test_render_open_bin_range_invalid_states_both_bounds() {
        let out = render_open_bin_range_invalid("pool_addr_1", -500_000, -499_930);
        assert!(out.contains("-500000"));
        assert!(out.contains("-499930"));
        assert!(out.to_lowercase().contains("not valid"));
    }

    #[test]
    fn test_render_add_proposal_states_pool_amounts_strategy_and_the_miniapp_step() {
        let position = sample_position();
        let out = render_add_proposal(
            &position,
            Some(("SOL", "USDC")),
            Decimal::new(15, 1),
            Decimal::new(2250, 2),
            None,
        );
        assert!(out.contains("position_addr_1"));
        assert!(out.contains("SOL"));
        assert!(out.contains("USDC"));
        assert!(out.contains("1.5"));
        assert!(out.contains("22.5"));
        assert!(out.contains("SpotBalanced"));
        assert!(out.to_lowercase().contains("mini app"));
        assert!(out.to_lowercase().contains("cannot sign"));
    }

    #[test]
    fn test_render_add_proposal_notes_missing_live_valuation() {
        let out = render_add_proposal(
            &sample_position(),
            Some(("SOL", "USDC")),
            Decimal::ONE,
            Decimal::ONE,
            None,
        );
        assert!(out.to_lowercase().contains("no live valuation"));
    }

    #[test]
    fn test_render_remove_proposal_states_the_percentage() {
        let out = render_remove_proposal(&sample_position(), Some(("SOL", "USDC")), 25, None);
        assert!(out.contains("25%"));
        assert!(out.to_lowercase().contains("mini app"));
    }

    #[test]
    fn test_render_close_proposal_states_full_withdrawal() {
        let out = render_close_proposal(&sample_position(), Some(("SOL", "USDC")), None);
        assert!(out.to_lowercase().contains("close"));
        assert!(out.to_lowercase().contains("mini app"));
    }

    #[test]
    fn test_render_add_refused_cap_explains_the_numbers() {
        let out = render_add_refused_cap(
            "position_addr_1",
            Decimal::new(9_000, 0),
            Decimal::new(5_000, 0),
        );
        assert!(out.contains("9000"));
        assert!(out.contains("5000"));
        assert!(out.to_lowercase().contains("cap"));
    }

    #[test]
    fn test_render_add_refused_gate_explains_a_gate_fail_with_rationale() {
        let signal = SignalWithRationale {
            id: uuid::Uuid::nil(),
            ts: Utc::now(),
            pool_address: "pool_addr_1".to_string(),
            venue: storage::types::venue::BIN_AMM,
            timeframe: "5m".to_string(),
            kind: "GATE_FAIL".to_string(),
            regime: None,
            items: vec![RationaleItem {
                signal_id: uuid::Uuid::nil(),
                seq: 0,
                venue: storage::types::venue::BIN_AMM,
                signal: "r_org".to_string(),
                observed: Some("0.8".to_string()),
                cmp: Some(">=".to_string()),
                threshold: Some("1.0".to_string()),
                passed: false,
                note: None,
            }],
        };
        let out = render_add_refused_gate("pool_addr_1", Some(&signal));
        assert!(out.to_lowercase().contains("risk gate"));
        assert!(out.contains("GATE_FAIL"));
        assert!(out.contains("FAIL"));
    }

    #[test]
    fn test_render_add_refused_gate_explains_missing_evaluation() {
        let out = render_add_refused_gate("pool_addr_1", None);
        assert!(out.to_lowercase().contains("no evaluation on record"));
    }

    #[test]
    fn test_render_wallet_not_owned_explains_itself() {
        let out = render_wallet_not_owned("wallet_addr_1");
        assert!(out.to_lowercase().contains("not registered to you"));
    }

    #[test]
    fn test_render_position_not_owned_explains_itself() {
        let out = render_position_not_owned("position_addr_1");
        assert!(out.to_lowercase().contains("does not belong"));
    }

    #[test]
    fn test_render_no_wallets_registered_points_at_wallet_command() {
        let out = render_no_wallets_registered();
        assert!(out.contains("/wallet"));
    }

    #[test]
    fn test_render_wallet_registered_reports_a_conflict_without_naming_the_owner() {
        let out = render_wallet_registered(
            "pubkey1",
            &RegisterWalletOutcome::OwnedByAnotherUser {
                owner_telegram_user_id: 12345,
            },
        );
        assert!(!out.contains("12345"));
        assert!(out.to_lowercase().contains("different telegram account"));
    }

    // Telegram's own rule: outside a code span every one of these is escaped, except the `*`
    // and `_` pairs that open and close an entity. Anything else fails the whole message.
    pub(super) fn assert_telegram_accepts(message: &str) {
        let (mut in_code, mut open) = (false, Vec::new());
        let mut chars = message.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    chars.next().expect("a trailing backslash escapes nothing");
                }
                '`' => in_code = !in_code,
                _ if in_code => {}
                '*' | '_' => match open.last() {
                    Some(last) if *last == c => {
                        open.pop();
                    }
                    _ => open.push(c),
                },
                _ => assert!(
                    !"[]()~>#+-=|{}.!".contains(c),
                    "unescaped {c:?} in:\n{message}"
                ),
            }
        }
        assert!(
            !in_code && open.is_empty(),
            "unclosed entity in:\n{message}"
        );
    }

    fn sample_ranking() -> PoolRanking {
        PoolRanking {
            pool_address: "pool_addr_1".to_string(),
            venue: storage::types::venue::BIN_AMM,
            token_x: "SOL".to_string(),
            token_y: "USDC".to_string(),
            tvl_usd: Some(Decimal::new(100_000, 0)),
            tier: tier::WATCHED,
            bucket_start: Utc::now(),
            quality: quality::MEASURED.to_string(),
            regime: Some("V1".to_string()),
            r_org: Some(1.42),
            top_score: Some(-0.5),
            vol_tvl: Some(0.8),
            fee_tvl: Some(0.0012),
        }
    }

    fn sample_signal() -> SignalWithRationale {
        SignalWithRationale {
            id: uuid::Uuid::nil(),
            ts: Utc::now(),
            pool_address: "pool_addr_1".to_string(),
            venue: storage::types::venue::BIN_AMM,
            timeframe: "1h".to_string(),
            kind: "GATE_FAIL".to_string(),
            regime: None,
            items: vec![RationaleItem {
                signal_id: uuid::Uuid::nil(),
                seq: 0,
                venue: storage::types::venue::BIN_AMM,
                signal: "r_org_min (v1)".to_string(),
                observed: Some("-0.8".to_string()),
                cmp: Some(">=".to_string()),
                threshold: Some("1.0".to_string()),
                passed: false,
                note: Some("not measured - no source.".to_string()),
            }],
        }
    }

    fn sample_alert(kind: &str, r_org: Option<f64>) -> SignalAlert {
        SignalAlert {
            key: "k".to_string(),
            pool_address: "pool_addr_1".to_string(),
            token_x: "SOL".to_string(),
            token_y: "USDC".to_string(),
            kind: kind.to_string(),
            r_org,
        }
    }

    #[test]
    fn test_signal_alerts_tell_a_new_pick_from_a_fading_one() {
        assert!(render_signal_alerts(&[sample_alert("POTENTIAL", None)]).contains("Now qualifies"));
        assert!(
            render_signal_alerts(&[sample_alert("DEGRADING", None)]).contains("No longer worth it")
        );
    }

    fn sample_outcomes() -> OutcomeSummary {
        OutcomeSummary {
            horizon: "24h".to_string(),
            count: 41,
            scored: 40,
            hits: 14,
            hit_rate: Some(0.35),
            avg_r_real: Some(0.8),
            avg_r_predicted: Some(1.9),
            avg_time_in_range: Some(0.625),
            size_usd: Some(Decimal::new(40_000, 0)),
            fees_usd: Some(Decimal::new(300, 0)),
            fees_predicted_usd: Some(Decimal::new(900, 0)),
            loss_usd: Some(Decimal::new(500, 0)),
        }
    }

    #[test]
    fn test_render_track_shows_a_losing_record_as_a_loss() {
        let out = render_track(&[sample_outcomes()], 30);
        assert!(out.contains("`14` of `40`"), "{out}");
        assert!(out.contains("`35%`"), "{out}");
        assert!(out.contains("`-$200.00 (-0.50%)`"), "{out}");
        assert!(out.contains("fees predicted `$900.00`"), "{out}");
        assert!(!out.contains("too few"));
    }

    #[test]
    fn test_render_track_flags_a_small_sample() {
        let few = OutcomeSummary {
            scored: 3,
            hits: 3,
            hit_rate: Some(1.0),
            ..sample_outcomes()
        };
        assert!(render_track(&[few], 7).contains("too few results"));
    }

    #[test]
    fn test_every_message_is_valid_telegram_markdown() {
        let summary = sample_pool_summary();
        let position = sample_position();
        let named = Some(("SOL", "USDC"));
        let valuation = PositionValuationRow {
            ts: Utc::now(),
            price_x_usd: Some(Decimal::new(1505, 1)),
            price_y_usd: Some(Decimal::ONE),
            amount_x: None,
            amount_y: None,
            fees_x_uncollected: Some(Decimal::new(1, 3)),
            fees_y_uncollected: None,
            value_usd: Some(Decimal::new(99_950, 2)),
            hold_value_usd: Some(Decimal::new(1_000, 0)),
            in_range: Some(false),
        };
        let val = Some(&valuation);
        let detail = PoolDetail {
            pool: sample_pool_summary(),
            m5: None,
            m10: None,
            h1: Some(IndicatorRow {
                pool_address: "pool_addr_1".to_string(),
                venue: storage::types::venue::BIN_AMM,
                bucket_start: Utc::now(),
                quality: quality::ESTIMATED.to_string(),
                regime: Some("V1".to_string()),
                vol_change: None,
                fee_change: None,
                tvl_change: None,
                price_change: None,
                active_tvl_change: None,
                holders_change: None,
                vol_tvl: Some(0.4),
                fee_tvl: Some(0.001),
                fee_active_tvl: None,
                tau_a: None,
                sigma_gk: None,
                sigma_fast: None,
                sigma_slow: None,
                sigma_d: None,
                sigma_jump: None,
                f_hat: None,
                phi_org: None,
                phi_mech: None,
                phi_time: None,
                phi_size: None,
                r_gross: None,
                r_org: Some(-1.2),
                y_fee: None,
                top_score: None,
            }),
            h4: None,
            h24: None,
        };
        let volume = VolumeRanking {
            pool_address: "pool_addr_1".to_string(),
            venue: storage::types::venue::BIN_AMM,
            token_x: "SOL".to_string(),
            token_y: "USDC".to_string(),
            tvl_usd: None,
            tier: tier::WATCHED,
            bucket_start: Utc::now(),
            quality: "?".to_string(),
            volume_usd: Some(Decimal::new(12_345, 1)),
            vol_change: Some(-0.25),
        };
        let health = IngestHealthStatus {
            source: "rpc_state".to_string(),
            ts: Utc::now(),
            last_slot: Some(1),
            slot_gap: None,
            messages: None,
            decode_errors: Some(0),
            write_latency_ms: Some(3),
        };
        let config = LatestConfig {
            config_hash: "a1b2-c3".to_string(),
            ts: Utc::now(),
        };
        let wallet = WalletRow {
            pubkey: "wallet_addr_1".to_string(),
            label: Some("main (cold)".to_string()),
            registered_at: Utc::now(),
        };
        let balance = WalletBalanceRow {
            mint: "mint_1".to_string(),
            amount: Decimal::new(15, 1),
            value_usd: None,
            price_usd: None,
        };
        let signal = sample_signal();
        let clap_error = crate::cli::parse_command("/pool").unwrap_err();
        let d = Decimal::new(12_345, 1);

        let messages = [
            render_refusal(),
            render_parse_error(&clap_error),
            render_internal_error(),
            render_not_found("addr"),
            render_top(&[], Timeframe::M5),
            render_top(&[sample_ranking()], Timeframe::M5),
            render_volume(&[], Timeframe::H1),
            render_volume(&[volume], Timeframe::H1),
            render_potential(&[], Timeframe::H1, 1.0),
            render_potential(
                &[(sample_ranking(), true), (sample_ranking(), false)],
                Timeframe::H1,
                1.0,
            ),
            render_pool_detail(&detail),
            render_why("addr", None),
            render_why("addr", Some(&signal)),
            render_watch_promoted("addr"),
            render_watch_already_watched("addr"),
            render_watch_not_watched("addr"),
            render_watch_released("addr"),
            render_watch_exempt("addr"),
            render_mute("addr", Utc::now()),
            render_signal_alerts(&[
                sample_alert("POTENTIAL", Some(1.8)),
                sample_alert("DEGRADING", None),
            ]),
            render_range_alerts(&[PositionRange {
                position_address: "position_addr_1".to_string(),
                pool_address: "pool_addr_1".to_string(),
                token_x: "SOL".to_string(),
                token_y: "USDC".to_string(),
                lower_bin: -10,
                upper_bin: 10,
                active_bin: -14,
                in_range: false,
                since: Utc::now(),
                alerted: false,
            }]),
            render_track(&[], 30),
            render_track(&[sample_outcomes()], 30),
            render_status(&[], 0, None),
            render_status(&[health], 3, Some(&config)),
            render_key_material_refusal(),
            render_needs_telegram_user(),
            render_wallet_invalid_pubkey(),
            render_wallet_registered("addr", &RegisterWalletOutcome::Registered),
            render_wallet_registered("addr", &RegisterWalletOutcome::AlreadyOwnedByCaller),
            render_wallet_list(&[]),
            render_wallet_not_owned("addr"),
            render_wallets_need_selection(std::slice::from_ref(&wallet), "/balance addr"),
            render_wallet_list(&[wallet]),
            render_balance("addr", &[]),
            render_balance("addr", &[balance]),
            render_positions(&[]),
            render_positions(&[(sample_position(), Some(("SOL".into(), "USDC".into())))]),
            render_position_not_found("addr"),
            render_position_not_owned("addr"),
            render_position_closed("addr"),
            render_open_no_active_bin("addr"),
            render_open_bin_range_invalid("addr", -5, 5),
            render_open_proposal(&summary, -35, 34, 70, Some(0.99), None),
            render_profit(&position, named, d, d, val),
            render_add_refused_gate("addr", None),
            render_add_refused_gate("addr", Some(&signal)),
            render_add_refused_cap("addr", d, d),
            render_add_invalid_amount(),
            render_add_proposal(&position, None, d, d, val),
            render_remove_proposal(&position, named, 25, None),
            render_claim_proposal(&position, named, val),
            render_close_proposal(&position, named, val),
        ];
        for message in messages {
            for page in paginate(&message, 600) {
                assert_telegram_accepts(&page);
            }
        }
    }

    #[test]
    fn test_fill_escapes_the_wording_and_leaves_the_parts_alone() {
        assert_eq!(fill("a.b {} (c)", &[code("x.y")]), "a\\.b `x.y` \\(c\\)");
    }
}
