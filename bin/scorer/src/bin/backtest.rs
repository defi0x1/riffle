use chrono::{Duration, Utc};
use clap::Parser;
use eyre::WrapErr;
use scorer::backtest;

/// Replays stored history over a range of `r_min` thresholds and prints how each did. Only
/// reads the database.
#[derive(Parser, Debug, Clone)]
struct Cli {
    // The whole scorer config, so the same `--config` file and environment work for both and
    // the thresholds replayed are the ones in use.
    #[clap(flatten)]
    scorer: scorer::config::Args,

    /// Days of history to replay. The first 70% chooses a threshold, the rest checks it.
    #[arg(long, env = "BACKTEST_DAYS", default_value_t = 60,
          value_parser = clap::value_parser!(u16).range(20..=730))]
    days: u16,
}

#[tokio::main]
async fn main() -> eyre::Result<()> {
    let config_path = common::config_flag(std::env::args().skip(1));
    let args: Cli = common::load_config_with_env(std::env::args_os(), config_path.as_deref())
        .wrap_err_with(|| "Loading configuration")?;
    let pool = args.scorer.postgres.connect().await?;

    let to = Utc::now();
    let from = to - Duration::days(args.days.into());
    let split = from + (to - from) * 7 / 10;
    println!(
        "{} to {}, split at {}\n",
        from.format("%Y-%m-%d"),
        to.format("%Y-%m-%d"),
        split.format("%Y-%m-%d")
    );
    let rows = backtest::run(&pool, &args.scorer.engine.ranking, from, split, to).await?;
    print!("{}", backtest::report(&rows));
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn test_arguments_are_valid() {
        Cli::command().debug_assert();
    }
}
