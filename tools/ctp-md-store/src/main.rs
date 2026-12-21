use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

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
    Reconcile {
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        calendar: PathBuf,
        #[arg(long)]
        reference: PathBuf,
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
    },
}

fn main() -> Result<()> {
    let Args { command } = Args::parse();
    match command {
        Command::Record { config } => record(config),
        Command::Reconcile {
            store,
            calendar,
            reference,
            trading_day,
            session_start,
            session_end,
            not_before,
            delay_after_close,
        } => reconcile(
            store,
            calendar,
            reference,
            trading_day,
            session_start.zip(session_end),
            not_before,
            delay_after_close,
        ),
    }
}

#[cfg(any(feature = "ctp", feature = "openctp"))]
fn reconcile(
    store: PathBuf,
    calendar: PathBuf,
    reference: PathBuf,
    trading_day: Option<jiff::civil::Date>,
    session: Option<(jiff::Timestamp, jiff::Timestamp)>,
    not_before: Option<jiff::Timestamp>,
    delay_after_close: u64,
) -> Result<()> {
    use ctp_md_store::reconcile::{Scope, read_reference, reconcile};
    use nautilus_ctp::calendar::TradingCalendar;
    use std::sync::Arc;

    let scope = Scope {
        trading_day,
        session,
        not_before,
        delay_after_close,
    };
    let report = reconcile(
        &store,
        Arc::new(TradingCalendar::load(&calendar)?),
        scope,
        read_reference(&reference)?,
    )?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

#[cfg(not(any(feature = "ctp", feature = "openctp")))]
fn reconcile(
    _store: PathBuf,
    _calendar: PathBuf,
    _reference: PathBuf,
    _trading_day: Option<jiff::civil::Date>,
    _session: Option<(jiff::Timestamp, jiff::Timestamp)>,
    _not_before: Option<jiff::Timestamp>,
    _delay_after_close: u64,
) -> Result<()> {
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
