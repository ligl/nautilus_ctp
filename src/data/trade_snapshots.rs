//! Normalize one CTP cumulative market-data stream into observed trade increments.

use anyhow::{Context, Result, ensure};
use jiff::civil::Date;
use nautilus_core::UnixNanos;
use nautilus_model::{
    data::TradeTick,
    enums::AggressorSide,
    identifiers::TradeId,
    instruments::FuturesContract,
    types::{Price, Quantity},
};
use rust_decimal::Decimal;

use crate::calendar::{ExchangeCalendar, TradingPhase};

use super::{
    TimedSnapshot,
    sessions::{MINUTE, SECOND, Session, TradingDay},
};

pub(super) const CLOSE_DELAY: u64 = 2 * SECOND;
pub(super) const MAX_SNAPSHOT_GAP: u64 = MINUTE;

#[derive(Clone, Copy)]
pub(super) struct Observation {
    pub session: Session,
    pub timestamp: u64,
    pub activity: Activity,
    pub opening_auction: Option<AuctionTrade>,
    pub day_extrema: Option<(Price, Price)>,
}

#[derive(Clone, Copy)]
pub(super) struct AuctionTrade {
    pub price: Price,
    pub quantity: u64,
}

#[derive(Clone, Copy)]
pub(super) enum Activity {
    Rebase,
    NoTrade,
    Trade { price: Price, quantity: u64 },
}

#[derive(Default)]
pub(super) struct TradeTicks {
    watermark: Option<(Date, UnixNanos, u64)>,
}

impl TradeTicks {
    pub(super) fn ingest(
        &mut self,
        snapshot: &TimedSnapshot<'_>,
        observation: Observation,
        instrument: &FuturesContract,
    ) -> Result<Option<TradeTick>> {
        let Ok(volume) = u64::try_from(snapshot.raw.volume) else {
            return Ok(None);
        };
        let day = observation.session.trading_day;
        let timestamp = snapshot.timestamp;
        let mut previous_volume = 0;
        if let Some((previous_day, previous_time, seen_volume)) = self.watermark {
            if day < previous_day || timestamp < previous_time {
                return Ok(None);
            }
            if day == previous_day {
                if volume < seen_volume {
                    return Ok(None);
                }
                previous_volume = seen_volume;
            }
        }
        self.watermark = Some((day, timestamp, volume));

        let Activity::Trade { price, quantity } = observation.activity else {
            return Ok(None);
        };
        // A reconnect or counter regression can reintroduce volume already seen
        // in this business day. Drop overlapping increments without repricing them.
        if volume
            .checked_sub(quantity)
            .is_none_or(|base| base < previous_volume)
        {
            return Ok(None);
        }
        let size = Quantity::from_decimal_dp(quantity.into(), instrument.size_precision)?;
        let id = TradeId::new_checked(format!("CTP-{:x}-{volume:x}", timestamp.as_u64()))?;
        Ok(Some(TradeTick::new_checked(
            instrument.id,
            price,
            size,
            AggressorSide::NoAggressor,
            id,
            timestamp,
            snapshot.raw.received,
        )?))
    }
}

#[derive(Default)]
pub(super) struct TradeSnapshots {
    last: Option<Sample>,
    source_day: String,
    plan: Option<(Date, TradingDay)>,
    disconnected: bool,
}

#[derive(Clone, Copy)]
struct Sample {
    session: Session,
    timestamp: u64,
    volume: Option<u64>,
    auction: bool,
    opening_auction: Option<AuctionTrade>,
}

impl TradeSnapshots {
    pub(super) fn disconnected(&mut self, now: UnixNanos) -> bool {
        self.disconnected = true;
        self.last
            .is_some_and(|last| (last.session.start..last.session.end).contains(&now.as_u64()))
    }

    pub(super) fn trading_day(&self) -> Option<Date> {
        self.last.map(|sample| sample.session.trading_day)
    }

    pub(super) fn plan(&self) -> Option<&TradingDay> {
        self.plan.as_ref().map(|(_, plan)| plan)
    }

    fn is_timely(&self, snapshot: &TimedSnapshot<'_>) -> bool {
        let timestamp = snapshot.timestamp.as_u64();
        let received = snapshot.raw.received.as_u64();
        let minute_end = (timestamp / MINUTE + 1) * MINUTE;
        received < minute_end + CLOSE_DELAY
            && timestamp <= received.saturating_add(CLOSE_DELAY)
            && self.last.is_none_or(|last| timestamp >= last.timestamp)
    }

    #[cfg(test)]
    pub(super) fn ingest(
        &mut self,
        snapshot: &TimedSnapshot<'_>,
        instrument: &FuturesContract,
    ) -> Result<Option<Observation>> {
        if !self.is_timely(snapshot) {
            return Ok(None);
        }
        let located = super::sessions::locate_legacy_fixture(
            snapshot.local,
            snapshot.timestamp.as_u64(),
            &snapshot.raw.trading_day,
        )?;
        Ok(located.and_then(|(session, auction)| {
            self.ingest_located(snapshot, instrument, session, auction)
        }))
    }

    pub(super) fn ingest_with_calendar(
        &mut self,
        snapshot: &TimedSnapshot<'_>,
        instrument: &FuturesContract,
        calendar: &ExchangeCalendar,
        product: &str,
    ) -> Result<Option<Observation>> {
        if !self.is_timely(snapshot)
            || snapshot.timestamp < instrument.activation_ns
            || snapshot.timestamp > instrument.expiration_ns
        {
            return Ok(None);
        }
        let current = calendar.session_at(product, snapshot.timestamp);
        let phase = match current {
            Ok(Some(phase))
                if phase.is_continuous() || phase.phase == TradingPhase::AuctionMatching =>
            {
                Some(phase)
            }
            // A close belongs to the covered interval on its left, even when
            // the instant itself starts an uncovered natural day.
            _ => snapshot
                .timestamp
                .as_u64()
                .checked_sub(1)
                .and_then(|before| {
                    calendar
                        .session_at(product, UnixNanos::new(before))
                        .ok()
                        .flatten()
                        .filter(|phase| phase.is_continuous() && phase.end == snapshot.timestamp)
                }),
        };
        let Some(phase) = phase else {
            current.with_context(|| format!("calendar for {product} at {}", snapshot.local))?;
            return Ok(None);
        };
        let source_day = &snapshot.raw.trading_day;
        // The last observed CTP label already passed validation on this trading day.
        let reported = if let Some(last) = self.last.filter(|_| self.source_day == *source_day) {
            last.session.trading_day
        } else {
            ensure!(
                source_day.len() == 8 && source_day.bytes().all(|byte| byte.is_ascii_digit()),
                "invalid CTP TradingDay {source_day:?}"
            );
            Date::strptime("%Y%m%d", source_day).context("invalid CTP TradingDay")?
        };

        ensure!(
            phase.trading_day == reported,
            "CTP TradingDay {reported} conflicts with calendar business day {} at {}",
            phase.trading_day,
            snapshot.local
        );
        if self.trading_day().is_some_and(|last| reported < last) {
            return Ok(None);
        }
        if self
            .plan
            .as_ref()
            .is_none_or(|(cached, _)| *cached != reported)
        {
            let sessions = calendar.sessions(product, reported)?;
            self.plan = Some((reported, TradingDay::new(sessions)));
        }
        let located = self.plan().and_then(|plan| plan.session_for_phase(phase));
        Ok(located.and_then(|(session, auction)| {
            self.ingest_located(snapshot, instrument, session, auction)
        }))
    }

    fn ingest_located(
        &mut self,
        snapshot: &TimedSnapshot<'_>,
        instrument: &FuturesContract,
        session: Session,
        auction: bool,
    ) -> Option<Observation> {
        let timestamp = snapshot.timestamp.as_u64();
        let row = snapshot.raw;
        if timestamp == session.end && row.received.as_u64() >= session.end + CLOSE_DELAY {
            return None;
        }
        // The current SHFE bar path uses only the last auction minute as a baseline.
        if auction && timestamp < session.start.saturating_sub(MINUTE) {
            return None;
        }
        if self
            .last
            .is_some_and(|last| session.trading_day < last.session.trading_day)
        {
            return None;
        }

        let mut volume = u64::try_from(row.volume).ok();
        let checked_price = |value: Option<Decimal>| {
            let tick = instrument.price_increment.as_decimal();
            value
                .filter(|price| *price > Decimal::ZERO && *price % tick == Decimal::ZERO)
                .and_then(|price| Price::from_decimal_dp(price, instrument.price_precision).ok())
        };
        let trade_price = || checked_price(row.last_price);
        if auction && (volume == Some(0) || trade_price().is_none()) {
            volume = None;
        }
        if self.source_day != row.trading_day {
            self.source_day.clone_from(&row.trading_day);
        }
        let opening_auction = if auction && self.plan().is_some_and(|plan| plan.is_first(session)) {
            volume.zip(trade_price()).and_then(|(quantity, price)| {
                let amount = price
                    .as_decimal()
                    .checked_mul(Decimal::from(quantity))?
                    .checked_mul(instrument.multiplier.as_decimal())?;
                (quantity > 0 && row.turnover == Some(amount))
                    .then_some(AuctionTrade { price, quantity })
            })
        } else {
            None
        };
        let last = self.last.replace(Sample {
            session,
            timestamp,
            volume,
            auction,
            opening_auction,
        });
        let disconnected = std::mem::take(&mut self.disconnected);
        if auction {
            return None;
        }

        let delta = last.and_then(|last| {
            if disconnected
                && (last.session == session
                    || last.timestamp < last.session.end.saturating_sub(SECOND))
            {
                return None;
            }
            let continuous = if last.session == session {
                if last.auction {
                    timestamp < session.start + SECOND
                } else {
                    timestamp - last.timestamp <= MAX_SNAPSHOT_GAP
                }
            } else {
                self.plan().is_some_and(|plan| {
                    !last.auction
                        && plan.adjacent(last.session, session)
                        && last.timestamp >= last.session.end.saturating_sub(MAX_SNAPSHOT_GAP)
                        && timestamp < session.start + SECOND
                })
            };
            continuous
                .then_some(())
                .and_then(|()| volume?.checked_sub(last.volume?))
        });
        let activity = match delta {
            Some(0) => Activity::NoTrade,
            Some(quantity) => trade_price().map_or(Activity::Rebase, |price| Activity::Trade {
                price,
                quantity,
            }),
            None => Activity::Rebase,
        };
        // The exchange reports business-day extrema, including trades whose prices
        // never appeared as LastPrice in a sampled quote.
        let day_extrema = (|| {
            if volume? == 0 || matches!(activity, Activity::Rebase) {
                return None;
            }
            let low = checked_price(row.day_low)?;
            let high = checked_price(row.day_high)?;
            let last_price = match activity {
                Activity::Trade { price, .. } => price,
                _ => trade_price()?,
            };
            (low <= last_price && last_price <= high).then_some((low, high))
        })();
        Some(Observation {
            session,
            timestamp,
            activity,
            day_extrema,
            opening_auction: last
                .filter(|last| last.session == session && timestamp < session.start + SECOND)
                .and_then(|last| last.opening_auction),
        })
    }
}
