use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use nautilus_model::data::BarType;

#[derive(Parser)]
#[command(about = "Record CTP market data into a Nautilus Catalog")]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run an independent CTP market data session.
    Record {
        /// Private recording configuration.
        #[arg(long)]
        config: PathBuf,
    },
    /// Compare after-close Tick evidence and conditionally replay the Adapter.
    Reconcile(ReconcileArgs),
}

#[derive(clap::Args)]
struct ReconcileArgs {
    #[arg(long)]
    store: PathBuf,
    #[arg(long)]
    calendar: PathBuf,
    #[arg(long)]
    reference: PathBuf,
    /// Standard external LAST BarType. Defaults to 1m for the reference contract.
    #[arg(long)]
    bar_type: Option<BarType>,
    #[arg(long)]
    trading_day: Option<jiff::civil::Date>,
    #[arg(long, requires = "session_end")]
    session_start: Option<jiff::Timestamp>,
    #[arg(long, requires = "session_start")]
    session_end: Option<jiff::Timestamp>,
    #[arg(long)]
    not_before: Option<jiff::Timestamp>,
    #[arg(long, default_value_t = 0)]
    delay_after_close: u64,
}

fn main() -> Result<()> {
    let Args { command } = Args::parse();
    match command {
        Command::Record { config } => record(config),
        Command::Reconcile(args) => reconcile(args),
    }
}

#[cfg(any(feature = "ctp", feature = "openctp"))]
fn reconcile(args: ReconcileArgs) -> Result<()> {
    use ctp_md_store::reconcile::{Scope, read_reference, reconcile};
    use nautilus_ctp::calendar::TradingCalendar;
    use std::sync::Arc;

    let scope = Scope {
        bar_type: args.bar_type,
        trading_day: args.trading_day,
        session: args.session_start.zip(args.session_end),
        not_before: args.not_before,
        delay_after_close: args.delay_after_close,
    };
    let report = reconcile(
        &args.store,
        Arc::new(TradingCalendar::load(&args.calendar)?),
        scope,
        read_reference(&args.reference)?,
    )?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

#[cfg(not(any(feature = "ctp", feature = "openctp")))]
fn reconcile(_args: ReconcileArgs) -> Result<()> {
    anyhow::bail!("Build with the ctp or openctp feature for Adapter replay")
}

#[cfg(any(feature = "ctp", feature = "openctp"))]
fn record(config: PathBuf) -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(ctp_md_store::record::run(&config))
}

#[cfg(not(any(feature = "ctp", feature = "openctp")))]
fn record(_config: PathBuf) -> Result<()> {
    anyhow::bail!("Build with the ctp or openctp feature for standalone recording")
}
