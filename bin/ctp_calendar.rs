//! Calendar publication service and offline maintenance commands.

use std::{
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use anyhow::Result;
use clap::{Args, Parser, Subcommand};
use jiff::{Span, Timestamp, civil::Date};
use nautilus_core::datetime::get_timezone;
use nautilus_ctp::calendar;

/// Publish and inspect CTP trading calendars.
#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Validate the calendar input files.
    Check(InputFiles),
    /// Compare the input calendar with the active version.
    Diff(Publication),
    /// Publish a calendar version from the input files.
    Publish(Publication),
    /// Watch the input files and publish valid changes.
    Serve(Publication),
    /// Activate an existing calendar version.
    Activate { directory: PathBuf, version: String },
    /// Show the active trading segments for a contract and trading day.
    Show {
        directory: PathBuf,
        exchange: String,
        symbol: String,
        #[arg(value_name = "YYYY-MM-DD")]
        day: Date,
    },
}

#[derive(Args)]
struct InputFiles {
    /// Base calendar TOML file.
    #[arg(value_name = "BASE_TOML")]
    base: PathBuf,
    /// Manual overrides TOML file.
    #[arg(value_name = "OVERRIDES_TOML")]
    overrides: PathBuf,
}

#[derive(Args)]
struct Publication {
    #[command(flatten)]
    input: InputFiles,
    /// Directory containing published calendar versions.
    directory: PathBuf,
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Check(InputFiles { base, overrides }) => {
            calendar::compile(&base, &overrides)?;
            println!("calendar inputs are valid");
        }
        Command::Publish(Publication { input, directory }) => {
            let calendar = calendar::compile(&input.base, &input.overrides)?;
            println!("{}", calendar::publish(&directory, &calendar)?);
        }
        Command::Serve(Publication { input, directory }) => {
            serve(&input.base, &input.overrides, &directory);
        }
        Command::Diff(Publication { input, directory }) => {
            let candidate = calendar::compile(&input.base, &input.overrides)?;
            let active = calendar::load_active(&directory)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "before_coverage": [active.calendar.covered_from(), active.calendar.covered_through()],
                    "after_coverage": [candidate.covered_from(), candidate.covered_through()],
                    "schedules": candidate.changes_since(&active.calendar)?,
                }))?
            );
        }
        Command::Activate { directory, version } => {
            calendar::activate(&directory, &version)?;
            println!("{version}");
        }
        Command::Show {
            directory,
            exchange,
            symbol,
            day,
        } => {
            let active = calendar::load_active(&directory)?;
            let segments = active.calendar.segments(&exchange, &symbol, day)?;
            println!("{} {}", active.version, serde_json::to_string(segments)?);
        }
    }
    Ok(())
}

fn serve(base: &Path, overrides: &Path, directory: &Path) {
    let mut reported = None;
    let mut warned_coverage = None;
    loop {
        let result = (|| -> Result<_> {
            let candidate = calendar::compile(base, overrides)?;
            let version = calendar::publish_if_changed(directory, &candidate)?;
            let coverage = calendar::load_active(directory)?.calendar.covered_through();
            let today = Timestamp::now()
                .to_zoned(get_timezone("Asia/Shanghai")?)
                .date();
            if coverage <= today.checked_add(Span::new().days(30))? {
                if warned_coverage != Some((today, coverage)) {
                    eprintln!("active CTP calendar coverage ends {coverage} (local date {today})");
                    warned_coverage = Some((today, coverage));
                }
            } else {
                warned_coverage = None;
            }
            Ok(version)
        })();
        match result {
            Ok(Some(version)) => {
                println!("published calendar {version}");
                reported = None;
            }
            Ok(None) => reported = None,
            Err(error) => {
                let message = format!("{error:#}");
                if reported.as_ref() != Some(&message) {
                    eprintln!("calendar publication failed: {message}");
                    reported = Some(message);
                }
            }
        }
        thread::sleep(Duration::from_secs(5));
    }
}
