//! Strategy example for the locked Nautilus Rust API.
//!
//! Register with LiveNode::add_strategy. The CTP adapter supplies InstrumentStatus,
//! continuous-only one-minute External Bars, and these per-instrument CustomData payloads:
//!
//! CtpAuctionResult: {"instrument":"rb2701.SHFE","trading_day":"20261203",
//!                    "is_opening":true,"match_price":"3071"}
//! CtpMarketHealth: {"instrument":"rb2701.SHFE","quote_fresh":true}
//! CtpSessionBarContext: {"bar_type":"rb2701.SHFE-1-MINUTE-LAST-EXTERNAL",
//!                        "trading_day":"20261203","ts_event":1796221500000000000,
//!                        "window_start":1796221440000000000,"partial":false}
//!
//! Health true accompanies a valid quote after the transition to continuous trading.
//! Health false is emitted on disconnect or invalidation. Publish the bar context
//! immediately before its corresponding Bar. Use the same contract in backtests.
//! When the opening auction has no match, supply opening_price on the bar context
//! once the adapter has observed the first genuine trade of that trading day.

use anyhow::{Context, Result};
use nautilus_common::actor::DataActor;
use nautilus_core::UnixNanos;
use nautilus_model::{
    data::{Bar, BarType, CustomData, DataType, InstrumentStatus},
    enums::MarketStatusAction,
    identifiers::{ClientId, InstrumentId},
    types::Price,
};
use nautilus_trading::{
    nautilus_strategy,
    strategy::{StrategyConfig, StrategyCore},
};
use serde_json::Value;
use std::str::FromStr;

const AUCTION: &str = "CtpAuctionResult";
const HEALTH: &str = "CtpMarketHealth";
const BAR_CONTEXT: &str = "CtpSessionBarContext";

#[derive(Debug)]
pub struct AuctionAwareStrategy {
    core: StrategyCore,
    instrument: InstrumentId,
    client: ClientId,
    minutes: BarType,
    last_status: Option<UnixNanos>,
    continuous_since: Option<UnixNanos>,
    last_health: Option<UnixNanos>,
    quote_fresh: bool,
    opening: Option<(String, Option<Price>)>,
    context: Option<Value>,
    last_bar: Option<UnixNanos>,
}

impl AuctionAwareStrategy {
    pub fn new(instrument: InstrumentId, client: ClientId) -> Result<Self> {
        let minutes = BarType::from_str(&format!("{instrument}-1-MINUTE-LAST-EXTERNAL"))
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(Self {
            core: StrategyCore::new(StrategyConfig {
                strategy_id: Some("AuctionAware-001".into()),
                ..Default::default()
            }),
            instrument,
            client,
            minutes,
            last_status: None,
            continuous_since: None,
            last_health: None,
            quote_fresh: false,
            opening: None,
            context: None,
            last_bar: None,
        })
    }
}

impl DataActor for AuctionAwareStrategy {
    fn on_start(&mut self) -> Result<()> {
        self.subscribe_instrument_status(self.instrument, Some(self.client), None);
        for name in [AUCTION, HEALTH, BAR_CONTEXT] {
            self.subscribe_data(DataType::new(name, None, None), Some(self.client), None);
        }
        self.subscribe_bars(self.minutes, Some(self.client), None);
        Ok(())
    }

    fn on_instrument_status(&mut self, status: &InstrumentStatus) -> Result<()> {
        use MarketStatusAction as Action;

        if status.instrument_id != self.instrument
            || self.last_status.is_some_and(|last| status.ts_event < last)
        {
            return Ok(());
        }
        self.last_status = Some(status.ts_event);
        match status.action {
            Action::None | Action::ShortSellRestrictionChange => {}
            Action::Trading if status.is_trading != Some(false) => {
                if self.continuous_since.is_none() {
                    self.continuous_since = Some(status.ts_event);
                    self.quote_fresh = false;
                }
            }
            _ => {
                self.continuous_since = None;
                self.quote_fresh = false;
                self.context = None;
            }
        }
        Ok(())
    }

    fn on_data(&mut self, data: &CustomData) -> Result<()> {
        let payload: Value = serde_json::from_str(&data.data.to_json()?)?;
        match data.data.type_name() {
            AUCTION if payload["instrument"] == self.instrument.to_string() => {
                if payload["is_opening"] == true {
                    // Reset only for the opening auction. Morning matching preserves
                    // the trading-day open. Null price means no matched auction trade.
                    let day = payload["trading_day"]
                        .as_str()
                        .context("Missing TradingDay")?;
                    let price = payload["match_price"]
                        .as_str()
                        .map(Price::from_str)
                        .transpose()
                        .map_err(anyhow::Error::msg)?;
                    self.opening = Some((day.to_owned(), price));
                }
            }
            HEALTH if payload["instrument"] == self.instrument.to_string() => {
                let ts = data.data.ts_event();
                if self.last_health.is_none_or(|last| ts >= last) {
                    self.last_health = Some(ts);
                    self.quote_fresh = payload["quote_fresh"] == true
                        && self.continuous_since.is_some_and(|start| ts >= start);
                }
            }
            BAR_CONTEXT if payload["bar_type"] == self.minutes.to_string() => {
                self.context = Some(payload);
            }
            _ => {}
        }
        Ok(())
    }

    fn on_bar(&mut self, bar: &Bar) -> Result<()> {
        if bar.bar_type != self.minutes || self.last_bar.is_some_and(|last| bar.ts_event <= last) {
            return Ok(());
        }
        let (Some(context), Some(start), Some((day, opening))) = (
            self.context.take(),
            self.continuous_since,
            self.opening.as_mut(),
        ) else {
            return Ok(());
        };

        if !self.quote_fresh
            || context["ts_event"].as_u64() != Some(bar.ts_event.as_u64())
            || context["trading_day"].as_str() != Some(day.as_str())
            || context["partial"] != false
            || context["window_start"]
                .as_u64()
                .is_none_or(|ts| ts < start.as_u64())
        {
            return Ok(());
        }

        if opening.is_none() {
            *opening = context["opening_price"]
                .as_str()
                .map(Price::from_str)
                .transpose()
                .map_err(anyhow::Error::msg)?;
        }
        let Some(opening) = *opening else {
            return Ok(());
        };
        self.last_bar = Some(bar.ts_event);
        // Example signal only. Replace this with the strategy's own decision.
        if bar.close > opening {
            println!(
                "{day} {} close={} opening={opening}",
                self.instrument, bar.close
            );
        }
        Ok(())
    }
}

nautilus_strategy!(AuctionAwareStrategy, {});

fn main() -> Result<()> {
    let _strategy = AuctionAwareStrategy::new(
        InstrumentId::from("rb2701.SHFE"),
        ClientId::from("CTP-BAR-MD"),
    )?;
    Ok(())
}
