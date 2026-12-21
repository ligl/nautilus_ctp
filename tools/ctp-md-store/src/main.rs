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
    /// Compare Tick evidence and write a reconciled Tick file.
    Reconcile(ReconcileArgs),
    /// Replay one reconciled Tick file into the requested Bar series.
    Aggregate(AggregateArgs),
}

#[derive(clap::Args)]
struct ReconcileArgs {
    #[arg(long)]
    store: PathBuf,
    #[arg(long)]
    calendar: PathBuf,
    #[arg(long)]
    reference: PathBuf,
    #[arg(long)]
    output: PathBuf,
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

#[derive(clap::Args)]
struct AggregateArgs {
    #[arg(long)]
    store: PathBuf,
    #[arg(long)]
    calendar: PathBuf,
    #[arg(long)]
    ticks: PathBuf,
    /// Standard external LAST BarType. Repeat for multiple series.
    #[arg(long = "bar-type", required = true)]
    bar_types: Vec<BarType>,
}

fn main() -> Result<()> {
    let Args { command } = Args::parse();
    match command {
        Command::Record { config } => record(config),
        Command::Reconcile(args) => reconcile(args),
        Command::Aggregate(args) => aggregate(args),
    }
}

#[cfg(any(feature = "ctp", feature = "openctp"))]
fn reconcile(args: ReconcileArgs) -> Result<()> {
    use ctp_md_store::reconcile::{Scope, read_reference, reconcile};
    use nautilus_ctp::calendar::TradingCalendar;
    let scope = Scope {
        trading_day: args.trading_day,
        session: args.session_start.zip(args.session_end),
        not_before: args.not_before,
        delay_after_close: args.delay_after_close,
    };
    let report = reconcile(
        &args.store,
        &TradingCalendar::load(&args.calendar)?,
        scope,
        read_reference(&args.reference)?,
        &args.output,
    )?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    anyhow::ensure!(report.is_complete(), "Tick reconciliation is unresolved");
    Ok(())
}

#[cfg(not(any(feature = "ctp", feature = "openctp")))]
fn reconcile(_args: ReconcileArgs) -> Result<()> {
    anyhow::bail!("Build with the ctp or openctp feature for Tick reconciliation")
}

#[cfg(any(feature = "ctp", feature = "openctp"))]
fn aggregate(args: AggregateArgs) -> Result<()> {
    use ctp_md_store::aggregate::aggregate;
    use nautilus_ctp::calendar::TradingCalendar;
    use std::sync::Arc;

    let report = aggregate(
        &args.store,
        Arc::new(TradingCalendar::load(&args.calendar)?),
        &args.ticks,
        &args.bar_types,
    )?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

#[cfg(not(any(feature = "ctp", feature = "openctp")))]
fn aggregate(_args: AggregateArgs) -> Result<()> {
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
