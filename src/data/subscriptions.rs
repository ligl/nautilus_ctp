//! Logical consumer subscriptions and live host intent admission.

use std::{collections::BTreeMap, sync::Arc};

use anyhow::{Context, Result, ensure};
use nautilus_core::{UnixNanos, datetime::get_timezone};
use nautilus_model::{
    data::{BarType, DataType},
    enums::BookType,
    identifiers::InstrumentId,
    instruments::FuturesContract,
};

use crate::{
    bar_plan::periods,
    calendar::ExchangeCalendar,
    common::enums::split_future_id,
    config::CtpMarketDataMode,
    market_data::{CTP_BOOK_LEVELS, CtpBar, CtpTick},
};

use super::{CtpDataClient, bars::{self, BarPeriod}};

pub(super) type SubscriptionSet = BTreeMap<InstrumentId, Subscriptions>;

pub(crate) fn validate_bar_type(bar_type: BarType) -> Result<()> {
    bars::period(bar_type, bar_type.instrument_id()).map(drop)
}

#[derive(Clone, Default)]
pub(super) struct Subscriptions {
    pub(super) quotes: Option<u64>,
    pub(super) book_depth: Option<BookSubscription>,
    pub(super) book_deltas: Option<BookSubscription>,
    pub(super) trade_ticks: Option<u64>,
    pub(super) raw_market_data: Option<u64>,
    pub(super) bars: BTreeMap<BarType, BarSubscription>,
    next_instance: u64,
    pub(super) native_instance: Option<u64>,
}

impl Subscriptions {
    pub(super) fn requires_market_data(&self) -> bool {
        self.quotes.is_some()
            || self.book_depth.is_some()
            || self.book_deltas.is_some()
            || self.trade_ticks.is_some()
            || self.raw_market_data.is_some()
            || !self.bars.is_empty()
    }

    /// Daily extrema are input only to calendar-period Bar consumers.
    pub(super) fn needs_day_extrema(&self, admitted: impl Fn(u64) -> bool) -> bool {
        self.bars.values().any(|bar| {
            matches!(bar.period, BarPeriod::Calendar(_)) && admitted(bar.instance)
        })
    }

    pub(super) fn consumer_instances(&self) -> impl Iterator<Item = u64> + '_ {
        [self.quotes, self.trade_ticks, self.raw_market_data,
            self.book_depth.map(|book| book.instance),
            self.book_deltas.map(|book| book.instance)]
            .into_iter().flatten()
            .chain(self.bars.values().map(|bar| bar.instance))
    }

    fn allocate_instance(&mut self) -> Result<u64> {
        self.next_instance = self.next_instance.checked_add(1)
            .context("CTP subscription instances exhausted")?;
        Ok(self.next_instance)
    }

    fn update_native_intent(&mut self) -> Result<()> {
        if self.requires_market_data() {
            if self.native_instance.is_none() {
                self.native_instance = Some(self.allocate_instance()?);
            }
        } else {
            self.native_instance = None;
        }
        Ok(())
    }

    pub(super) fn set_bar(
        &mut self,
        bar_type: BarType,
        period: BarPeriod,
        subscribe: bool,
        custom: bool,
    ) -> Result<()> {
        if subscribe && !self.bars.contains_key(&bar_type) {
            let instance = self.allocate_instance()?;
            self.bars.insert(bar_type, BarSubscription {
                period, instance, standard: false, custom: None,
            });
        }
        if let Some(subscription) = self.bars.get_mut(&bar_type) {
            if custom {
                if subscribe && subscription.custom.is_none() {
                    subscription.custom = Some(Arc::new(CtpBar::data_type(bar_type)));
                } else if !subscribe {
                    subscription.custom = None;
                }
            } else {
                subscription.standard = subscribe;
            }
            if !subscription.standard && subscription.custom.is_none() {
                self.bars.remove(&bar_type);
            }
        }
        self.update_native_intent()
    }

    pub(super) fn set_quotes(&mut self, subscribe: bool) -> Result<()> {
        if !subscribe {
            self.quotes = None;
        } else if self.quotes.is_none() {
            self.quotes = Some(self.allocate_instance()?);
        }
        self.update_native_intent()
    }

    pub(super) fn set_trades(&mut self, subscribe: bool) -> Result<()> {
        if !subscribe {
            self.trade_ticks = None;
        } else if self.trade_ticks.is_none() {
            self.trade_ticks = Some(self.allocate_instance()?);
        }
        self.update_native_intent()
    }

    pub(super) fn set_raw(&mut self, subscribe: bool) -> Result<()> {
        if !subscribe {
            self.raw_market_data = None;
        } else if self.raw_market_data.is_none() {
            self.raw_market_data = Some(self.allocate_instance()?);
        }
        self.update_native_intent()
    }

    pub(super) fn set_book(&mut self, channel: BookChannel, depth: Option<usize>) -> Result<()> {
        let previous = match channel {
            BookChannel::Depth => self.book_depth,
            BookChannel::Deltas => self.book_deltas,
        };
        if previous.map(|book| book.depth) != depth {
            let next = match depth {
                Some(depth) => Some(BookSubscription { depth, instance: self.allocate_instance()? }),
                None => None,
            };
            match channel {
                BookChannel::Depth => self.book_depth = next,
                BookChannel::Deltas => self.book_deltas = next,
            }
        }
        self.update_native_intent()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BookSubscription {
    pub(super) depth: usize,
    pub(super) instance: u64,
}

#[derive(Clone)]
pub(super) struct BarSubscription {
    pub(super) period: BarPeriod,
    pub(super) instance: u64,
    pub(super) standard: bool,
    pub(super) custom: Option<Arc<DataType>>,
}

#[derive(Clone, Copy)]
pub(super) enum BookChannel {
    Depth,
    Deltas,
}

pub(super) fn supported_book_depth(
    book_type: BookType,
    depth: Option<std::num::NonZeroUsize>,
) -> Result<usize> {
    let maximum = match book_type {
        BookType::L1_MBP => 1,
        BookType::L2_MBP => CTP_BOOK_LEVELS,
        BookType::L3_MBO => anyhow::bail!("CTP book subscriptions require market by price"),
    };
    let depth = depth.map_or(maximum, std::num::NonZeroUsize::get);
    ensure!(depth <= maximum, "CTP {book_type:?} supports at most {maximum} levels");
    Ok(depth)
}

impl CtpDataClient {
    fn update_intent(&self, subscribe: bool, update: impl FnOnce(&mut SubscriptionSet) -> Result<()>) -> Result<()> {
        let Some(commands) = &self.commands else {
            // LiveNode can drain queued unsubscriptions after disconnect.
            // Validate them normally, but there is no native intent left
            // to release. Do not clear the host reset requirement here.
            ensure!(!subscribe && self.restart_requires_reset && !self.tasks.is_open()
                && self.tasks.is_empty(), "CTP MD is not started");
            self.native_slot.ensure_idle()?;
            return update(&mut SubscriptionSet::new());
        };
        let mut requests = commands.borrow().as_ref().context("CTP MD is shutting down")?.clone();
        update(&mut requests)?;
        commands.send(Some(requests))?;
        Ok(())
    }

    fn change_subscriptions(
        &self,
        ids: &[InstrumentId],
        subscribe: bool,
        mut change: impl FnMut(&mut Subscriptions) -> Result<()>,
    ) -> Result<()> {
        ensure!(!ids.is_empty(), "CTP subscription has no instruments");
        self.update_intent(subscribe, |requests| {
            for id in ids {
                ensure!(
                    self.config.instrument_ids.binary_search(id).is_ok(),
                    "CTP instrument {id} is not configured"
                );
                change(requests.entry(*id).or_default())?;
            }
            Ok(())
        })
    }

    pub(super) fn set_subscription(&self, ids: &[InstrumentId], subscribe: bool) -> Result<()> {
        self.change_subscriptions(ids, subscribe, |requests| requests.set_quotes(subscribe))
    }

    pub(super) fn set_trade_subscription(&self, ids: &[InstrumentId], subscribe: bool) -> Result<()> {
        self.change_subscriptions(ids, subscribe, |requests| requests.set_trades(subscribe))
    }

    pub(super) fn set_raw_subscription(&self, data_type: &DataType, subscribe: bool) -> Result<()> {
        let id = self
            .config
            .instrument_ids
            .iter()
            .copied()
            .find(|&id| *data_type == CtpTick::data_type(id))
            .context("Expected CtpTick for a configured CTP instrument")?;
        self.change_subscriptions(&[id], subscribe, |requests| requests.set_raw(subscribe))
    }

    pub(super) fn set_book_subscription(
        &self,
        ids: &[InstrumentId],
        channel: BookChannel,
        depth: Option<usize>,
    ) -> Result<()> {
        self.change_subscriptions(ids, depth.is_some(), |requests| requests.set_book(channel, depth))
    }

    fn require_exchange_calendar(&self, id: InstrumentId, period: BarPeriod) -> Result<()> {
        ensure!(self.config.market_data_mode == CtpMarketDataMode::Live,
            "CTP live bar subscriptions require live market data mode");
        let exchange = split_future_id(&id)?.1;
        let calendar = self.config.calendar
            .exchange(exchange)
            .with_context(|| format!("CTP bar calendar has no {exchange} data"))?;
        let instrument = self
            .definitions
            .get(&id)
            .context("CTP bar instrument definition is unavailable")?;
        require_bar_calendar(instrument, calendar, period, self.clock.borrow().timestamp_ns())
    }

    pub(super) fn set_bar_subscription(&self, types: &[BarType], subscribe: bool, custom: bool) -> Result<()> {
        ensure!(!types.is_empty(), "CTP bar subscription has no bar types");
        self.update_intent(subscribe, |requests| {
            for &bar_type in types {
                let id = bar_type.instrument_id();
                ensure!(
                    self.config.instrument_ids.binary_search(&id).is_ok(),
                    "CTP instrument {id} is not configured"
                );
                let period = bars::period(bar_type, id)?;
                let requests = requests.entry(id).or_default();
                if subscribe {
                    self.require_exchange_calendar(id, period)?;
                }
                requests.set_bar(bar_type, period, subscribe, custom)?;
            }
            Ok(())
        })
    }
}

pub(super) fn require_bar_calendar(
    instrument: &FuturesContract,
    calendar: &ExchangeCalendar,
    period: BarPeriod,
    timestamp: UnixNanos,
) -> Result<()> {
    let id = instrument.id;
    let wall_time = jiff::Timestamp::from_nanosecond(i128::from(timestamp.as_u64()))?;
    let date = get_timezone("Asia/Shanghai")?.to_datetime(wall_time).date();
    let product = instrument.underlying.as_str().to_ascii_uppercase();
    calendar
        .validate_coverage(&product, date, date)
        .with_context(|| format!("CTP bar calendar does not cover {id} on {date}"))?;
    if let BarPeriod::Calendar(period) = period {
        let phase = match calendar.session_at(&product, timestamp)? {
            Some(phase) => phase,
            None => calendar.next_session(&product, timestamp)?,
        };
        periods::CalendarWindow::new(period, phase.trading_day, calendar, &product, instrument)
            .with_context(|| format!("CTP calendar cannot plan the current {id} bar window"))?;
    }
    Ok(())
}
