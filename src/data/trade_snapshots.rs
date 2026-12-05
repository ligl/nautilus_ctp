//! Normalize one CTP cumulative market-data stream into observed trade increments.

use anyhow::{Context, Result, ensure};
use jiff::civil::Date;
use nautilus_model::{instruments::FuturesContract, types::Price};
use rust_decimal::Decimal;

use crate::calendar::Calendar;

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
}

#[derive(Clone, Copy)]
pub(super) enum Activity {
    Rebase,
    NoTrade,
    Trade { price: Price, quantity: u64 },
}

pub(super) enum CalendarInput {
    Verified {
        day: Date,
        observation: Option<Observation>,
    },
    Uncovered(Date),
    OutsideSchedule(Date),
    Ignored,
}

impl CalendarInput {
    #[cfg(test)]
    pub(super) fn observation(self) -> Option<Observation> {
        match self {
            Self::Verified { observation, .. } => observation,
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct TradeSnapshots {
    last: Option<Sample>,
    source_day: String,
    plan: Option<(Date, TradingDay)>,
}

#[derive(Clone, Copy)]
struct Sample {
    session: Session,
    timestamp: u64,
    volume: Option<u64>,
    auction: bool,
}

impl TradeSnapshots {
    pub(super) fn trading_day(&self) -> Option<Date> {
        self.last.map(|sample| sample.session.trading_day)
    }

    pub(super) fn plan(&self) -> Option<&TradingDay> {
        self.plan.as_ref().map(|(_, plan)| plan)
    }

    pub(super) fn reported_day(snapshot: &TimedSnapshot<'_>) -> Result<Date> {
        let day = &snapshot.raw.trading_day;
        ensure!(
            day.len() == 8 && day.bytes().all(|byte| byte.is_ascii_digit()),
            "invalid CTP TradingDay {day:?}"
        );
        Date::strptime("%Y%m%d", day).context("invalid CTP TradingDay")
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
        calendar: &Calendar,
    ) -> Result<CalendarInput> {
        if !self.is_timely(snapshot) {
            return Ok(CalendarInput::Ignored);
        }
        let timestamp = snapshot.timestamp.as_u64();
        let row = snapshot.raw;
        let (session, auction) = if let Some(last) = self.last
            && self.source_day == row.trading_day
            && (last.session.start..last.session.end).contains(&timestamp)
        {
            (last.session, false)
        } else {
            let reported = Self::reported_day(snapshot)?;
            let verified = calendar.segment_at(
                instrument.id.venue.as_str(),
                instrument.id.symbol.as_str(),
                snapshot.local,
            )?;
            let Some((day, segment)) = verified else {
                return Ok(if calendar.covers(reported) {
                    CalendarInput::OutsideSchedule(reported)
                } else {
                    CalendarInput::Uncovered(reported)
                });
            };
            ensure!(
                day == reported,
                "CTP TradingDay {reported} conflicts with calendar business day {day} at {}",
                snapshot.local
            );
            if self.trading_day().is_some_and(|last| day < last) {
                return Ok(CalendarInput::Ignored);
            }
            if self.plan.as_ref().is_none_or(|(cached, _)| *cached != day) {
                self.plan = Some((day, TradingDay::new(calendar, instrument.id, day)?));
            }
            self.plan()
                .and_then(|plan| plan.segment(segment, timestamp))
                .context("published calendar timestamp does not map to its runtime session")?
        };
        Ok(CalendarInput::Verified {
            day: session.trading_day,
            observation: self.ingest_located(snapshot, instrument, session, auction),
        })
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
        let trade_price = || {
            let tick = instrument.price_increment.as_decimal();
            row.last_price
                .filter(|price| *price > Decimal::ZERO && *price % tick == Decimal::ZERO)
                .and_then(|price| Price::from_decimal_dp(price, instrument.price_precision).ok())
        };
        if auction && (volume == Some(0) || trade_price().is_none()) {
            volume = None;
        }
        if self.source_day != row.trading_day {
            self.source_day.clone_from(&row.trading_day);
        }
        let last = self.last.replace(Sample {
            session,
            timestamp,
            volume,
            auction,
        });
        if auction {
            return None;
        }

        let delta = last.and_then(|last| {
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
        Some(Observation {
            session,
            timestamp,
            activity,
        })
    }
}
