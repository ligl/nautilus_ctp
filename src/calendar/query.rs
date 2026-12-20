use jiff::civil::Date;
use nautilus_core::UnixNanos;

use super::{
    CLOSED, CalendarQueryError, CivilDayEntry, DAY_NS, ExchangeCalendar, ProductCalendar,
    SessionRange, TimeIndex, TradingSession, UNKNOWN, compile::day_distance,
};

use CalendarQueryError::{InvalidDateRange, OutOfCoverage, UnknownProduct};

type Result<T> = std::result::Result<T, CalendarQueryError>;

impl ExchangeCalendar {
    #[cfg(any(feature = "ctp", feature = "openctp"))]
    pub(crate) fn trading_days_with_phases(
        &self,
        product: &str,
        start: UnixNanos,
        end: UnixNanos,
    ) -> Result<std::collections::BTreeSet<Date>> {
        let product = self.product(product)?;
        let mut days = std::collections::BTreeSet::new();
        for index in self.timestamp_index(start)?..=self.timestamp_index(end)? {
            for range in self.session_ranges_for_date(product, index)?.into_iter().flatten() {
                days.extend(self.slice(range).iter()
                    .filter(|phase| phase.start <= end && phase.end >= start)
                    .map(|phase| phase.trading_day));
            }
        }
        Ok(days)
    }

    /// Return whether the exchange opens on a covered trading date.
    pub fn is_trading_day(&self, date: Date) -> Result<bool> {
        Ok(self.trading_day_index(date)? != CLOSED)
    }

    /// Find the strictly earlier trading date without crossing an unknown date.
    pub fn previous_trading_day(&self, date: Date) -> Result<Date> {
        self.search_trading_day(date, -1)
    }

    /// Find the strictly later trading date without crossing an unknown date.
    pub fn next_trading_day(&self, date: Date) -> Result<Date> {
        self.search_trading_day(date, 1)
    }

    /// Return exchange trading dates in a completely covered inclusive range.
    pub fn trading_days(&self, start: Date, end: Date) -> Result<&[Date]> {
        let indices = self.date_range(start, end)?;
        if self.civil_days[indices]
            .iter()
            .any(|entry| entry.day == UNKNOWN)
        {
            return Err(OutOfCoverage);
        }
        let from = self.trading_days.partition_point(|date| *date < start);
        let to = self.trading_days.partition_point(|date| *date <= end);
        Ok(&self.trading_days[from..to])
    }

    /// Return all phases for a normalized product code on one trading date.
    /// A covered non-trading date has an empty phase list.
    pub fn sessions(&self, product: &str, trading_day: Date) -> Result<&[TradingSession]> {
        let product = self.product(product)?;
        let day = self.trading_day_index(trading_day)?;
        if day == CLOSED {
            return Ok(&[]);
        }
        Ok(self.slice(Self::product_range(product, day)?))
    }

    /// Query the fully covered natural date containing the timestamp.
    /// An empty result means the product is closed at that instant.
    pub fn session_at(
        &self,
        product: &str,
        timestamp: UnixNanos,
    ) -> Result<Option<&TradingSession>> {
        let product = self.product(product)?;
        let date = self.timestamp_index(timestamp)?;
        let ranges = self.session_ranges_for_date(product, date)?;
        Ok(ranges
            .into_iter()
            .flatten()
            .flat_map(|range| self.slice(range))
            .find(|session| session.contains(timestamp)))
    }

    /// Find the most recent phase with an end at or before the timestamp.
    pub fn previous_session(&self, product: &str, timestamp: UnixNanos) -> Result<&TradingSession> {
        self.search_session(product, timestamp, false)
    }

    /// Find the first phase starting strictly after the timestamp.
    pub fn next_session(&self, product: &str, timestamp: UnixNanos) -> Result<&TradingSession> {
        self.search_session(product, timestamp, true)
    }

    /// Verify that all product phases are known for an inclusive natural-date range.
    pub fn validate_coverage(&self, product: &str, start: Date, end: Date) -> Result<()> {
        let indices = self.date_range(start, end)?;
        let product = self.product(product)?;
        for date in indices {
            self.session_ranges_for_date(product, date)?;
        }
        Ok(())
    }

    fn date_range(&self, start: Date, end: Date) -> Result<std::ops::RangeInclusive<usize>> {
        if start > end {
            return Err(InvalidDateRange);
        }
        Ok(self.civil_index(start)?..=self.civil_index(end)?)
    }

    fn civil_index(&self, date: Date) -> Result<usize> {
        if date < self.civil_start {
            return Err(OutOfCoverage);
        }
        let index = day_distance(self.civil_start, date);
        self.civil_days
            .get(index)
            .map(|_| index)
            .ok_or(OutOfCoverage)
    }

    fn timestamp_index(&self, timestamp: UnixNanos) -> Result<usize> {
        let timestamp = i128::from(timestamp.as_u64());
        let index = match &self.time_index {
            TimeIndex::Fixed { first_midnight } => {
                usize::try_from((timestamp - first_midnight).div_euclid(DAY_NS)).ok()
            }
            TimeIndex::Variable { midnights } => midnights
                .partition_point(|midnight| *midnight <= timestamp)
                .checked_sub(1),
        };
        index
            .filter(|&index| index < self.civil_days.len())
            .ok_or(OutOfCoverage)
    }

    fn midnight(&self, index: usize) -> i128 {
        match &self.time_index {
            TimeIndex::Fixed { first_midnight } => first_midnight + index as i128 * DAY_NS,
            TimeIndex::Variable { midnights } => midnights[index],
        }
    }

    fn trading_day_index(&self, date: Date) -> Result<u32> {
        let index = self.civil_days[self.civil_index(date)?].day;
        if index == UNKNOWN {
            Err(OutOfCoverage)
        } else {
            Ok(index)
        }
    }

    fn search_trading_day(&self, input: Date, direction: isize) -> Result<Date> {
        self.trading_day_index(input)?;
        let mut index = self.civil_index(input)?;
        loop {
            index = index.checked_add_signed(direction).ok_or(OutOfCoverage)?;
            match self.civil_days.get(index).map(|entry| entry.day) {
                None | Some(UNKNOWN) => return Err(OutOfCoverage),
                Some(CLOSED) => {}
                Some(day) => return Ok(self.trading_days[day as usize]),
            }
        }
    }

    fn product(&self, name: &str) -> Result<&ProductCalendar> {
        self.product_lookup
            .get(name)
            .map(|&index| &self.products[index])
            .ok_or(UnknownProduct)
    }

    fn product_range(product: &ProductCalendar, day: u32) -> Result<SessionRange> {
        let range = product.session_ranges[day as usize];
        if range.start == UNKNOWN {
            Err(OutOfCoverage)
        } else {
            Ok(range)
        }
    }

    fn slice(&self, range: SessionRange) -> &[TradingSession] {
        &self.sessions[range.start as usize..range.end as usize]
    }

    fn session_ranges_for_date(
        &self,
        product: &ProductCalendar,
        index: usize,
    ) -> Result<[Option<SessionRange>; 3]> {
        let previous = index.checked_sub(1).ok_or(OutOfCoverage)?;
        let CivilDayEntry { day, night } = self.civil_days[index];
        let candidates = [self.civil_days[previous].night, day, night];
        let mut ranges = [None; 3];
        for (slot, candidate) in candidates.into_iter().enumerate() {
            match candidate {
                UNKNOWN => return Err(OutOfCoverage),
                CLOSED => {}
                _ if !candidates[..slot].contains(&candidate) => {
                    ranges[slot] = Some(Self::product_range(product, candidate)?);
                }
                _ => {}
            }
        }
        Ok(ranges)
    }

    fn search_session(
        &self,
        name: &str,
        timestamp: UnixNanos,
        forward: bool,
    ) -> Result<&TradingSession> {
        let product = self.product(name)?;
        let mut index = self.timestamp_index(timestamp)?;
        let direction = if forward { 1 } else { -1 };
        loop {
            let ranges = self.session_ranges_for_date(product, index)?;
            let midnight = self.midnight(index);
            let next_midnight = self.midnight(index + 1);
            let sessions = ranges
                .into_iter()
                .flatten()
                .flat_map(|range| self.slice(range));
            let found = if forward {
                sessions
                    .filter(|session| {
                        session.start > timestamp
                            && (midnight..next_midnight)
                                .contains(&i128::from(session.start.as_u64()))
                    })
                    .min_by_key(|session| session.start)
            } else {
                sessions
                    .filter(|session| {
                        session.end <= timestamp
                            && (midnight..next_midnight)
                                .contains(&(i128::from(session.end.as_u64()) - 1))
                    })
                    .max_by_key(|session| session.end)
            };
            if let Some(found) = found {
                return Ok(found);
            }
            index = index
                .checked_add_signed(direction)
                .filter(|&index| index < self.civil_days.len())
                .ok_or(OutOfCoverage)?;
        }
    }
}
