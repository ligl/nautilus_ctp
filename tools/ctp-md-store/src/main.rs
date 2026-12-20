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
}

fn main() -> Result<()> {
    let Args { command } = Args::parse();
    match command {
        Command::Record { config } => record(config),
    }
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
