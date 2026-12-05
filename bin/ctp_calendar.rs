//! Validate and inspect local CTP trading calendar files.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use jiff::{Timestamp, civil::Date};
use nautilus_core::UnixNanos;
use nautilus_ctp::{
    calendar::{TradingCalendar, TradingSession},
    exchange::CtpExchange,
};

/// Validate and query compiled plans from a local trading calendar directory.
#[derive(Parser)]
struct Args {
    /// Root directory containing exchange subdirectories.
    #[arg(long)]
    root: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Validate all calendar files and optionally check natural-date coverage for a product.
    Check {
        /// Product coverage to validate, given as EXCHANGE PRODUCT START END.
        #[arg(long, value_names = ["EXCHANGE", "PRODUCT", "START", "END"], num_args = 4)]
        coverage: Option<Vec<String>>,
    },
    /// List exchange trading dates in a closed date range.
    Days {
        exchange: CtpExchange,
        start: Date,
        end: Date,
    },
    /// Show the full planned phases for one product and trading date.
    Sessions {
        exchange: CtpExchange,
        product: String,
        day: Date,
    },
    /// Find the planned phase at an absolute timestamp, or its nearest neighbor.
    At {
        exchange: CtpExchange,
        product: String,
        /// Absolute timestamp with an explicit UTC offset, for example 2026-12-04T21:30:00+08:00.
        timestamp: Timestamp,
        /// Search backward for a phase ending at or before the timestamp.
        #[arg(long, conflicts_with = "next")]
        previous: bool,
        /// Search forward for a phase starting strictly after the timestamp.
        #[arg(long)]
        next: bool,
    },
}

fn print_session(session: &TradingSession) -> Result<()> {
    let start = Timestamp::from_nanosecond(i128::from(session.start.as_u64()))?;
    let end = Timestamp::from_nanosecond(i128::from(session.end.as_u64()))?;
    println!(
        "{}\t{start}\t{end}\t{:?}",
        session.trading_day, session.phase
    );
    Ok(())
}

fn main() -> Result<()> {
    let args = Args::parse();
    let calendar = TradingCalendar::load(&args.root)?;
    let exchange = |exchange| {
        calendar
            .exchange(exchange)
            .with_context(|| format!("no calendar files for {exchange}"))
    };

    match args.command {
        Command::Check { coverage } => {
            if let Some(values) = coverage {
                exchange(values[0].parse()?)?.validate_coverage(
                    &values[1],
                    values[2].parse()?,
                    values[3].parse()?,
                )?;
            }
            println!("calendar files are valid");
        }
        Command::Days {
            exchange: venue,
            start,
            end,
        } => {
            for day in exchange(venue)?.trading_days(start, end)? {
                println!("{day}");
            }
        }
        Command::Sessions {
            exchange: venue,
            product,
            day,
        } => {
            for session in exchange(venue)?.sessions(&product, day)? {
                print_session(session)?;
            }
        }
        Command::At {
            exchange: venue,
            product,
            timestamp,
            previous,
            next,
        } => {
            let calendar = exchange(venue)?;
            let timestamp = UnixNanos::from(u64::try_from(timestamp.as_nanosecond())?);
            let phase = if previous {
                Some(calendar.previous_session(&product, timestamp)?)
            } else if next {
                Some(calendar.next_session(&product, timestamp)?)
            } else {
                calendar.session_at(&product, timestamp)?
            };
            if let Some(phase) = phase {
                print_session(phase)?;
            } else {
                println!("closed");
            }
        }
    }
    Ok(())
}
