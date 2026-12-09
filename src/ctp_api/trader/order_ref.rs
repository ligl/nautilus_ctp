//! Candidate native order reference allocation; no SDK command is enabled.
//! The execution owner must initialize exactly once for a validated generation
//! from current account coverage, and retain it through all allocations.

use anyhow::{Result, ensure};
use jiff::civil::Date;

use super::{LocalOrderIdentity, TraderLogin};

// CTP OrderRef is a 13-byte C string, leaving at most 12 decimal digits.
const MAX_REF: u64 = 999_999_999_999;

fn numeric_ref(value: &str) -> Result<u64> {
    ensure!(
        !value.is_empty() && value.len() <= 12 && value.bytes().all(|b| b.is_ascii_digit()),
        "Unsupported CTP numeric order reference"
    );
    Ok(value.parse()?)
}

pub(super) struct OrderRefAllocator {
    trading_day: String,
    front_id: i32,
    session_id: i32,
    high_water: u64,
}

impl OrderRefAllocator {
    /// Login metadata is a lower bound, not a proof of account-wide exclusivity.
    /// A missing or nonnumeric MaxOrderRef does not authorize a fresh sequence.
    pub(super) fn from_login(login: &TraderLogin) -> Result<Self> {
        ensure!(
            login.front_id != 0 && login.session_id != 0
                && login.trading_day.len() == 8
                && login.trading_day.bytes().all(|b| b.is_ascii_digit())
                && Date::strptime("%Y%m%d", &login.trading_day).is_ok(),
            "Incomplete CTP command session identity"
        );
        let high_water = numeric_ref(&login.max_order_ref)?;
        Ok(Self {
            trading_day: login.trading_day.clone(),
            front_id: login.front_id,
            session_id: login.session_id,
            high_water,
        })
    }

    /// Raise the floor using every observed order belonging to this exact
    /// native session. Other sessions have different local correlation keys.
    /// This does not replace complete account reconciliation or ownership.
    pub(super) fn observe(&mut self, day: &str, local: &LocalOrderIdentity) -> Result<()> {
        if local.front_id != self.front_id || local.session_id != self.session_id {
            return Ok(());
        }
        ensure!(day == self.trading_day, "CTP order reference session/day conflict");
        let value = numeric_ref(&local.order_ref)?;
        ensure!(value > 0, "Zero CTP observed order reference");
        self.high_water = self.high_water.max(value);
        Ok(())
    }

    /// Allocation consumes a reference even if preparation subsequently fails.
    /// No wrapping or recycling. A returned key is not permission to send.
    pub(super) fn allocate(&mut self) -> Result<LocalOrderIdentity> {
        ensure!(self.high_water < MAX_REF, "CTP numeric order reference exhausted");
        self.high_water += 1;
        Ok(LocalOrderIdentity {
            front_id: self.front_id,
            session_id: self.session_id,
            order_ref: self.high_water.to_string(),
        })
    }

    pub(super) fn trading_day(&self) -> &str {
        &self.trading_day
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login(max_order_ref: &str) -> TraderLogin {
        TraderLogin {
            broker_id: "0000".into(),
            user_id: "investor".into(),
            trading_day: "20261209".into(),
            front_id: 7,
            session_id: -42,
            max_order_ref: max_order_ref.into(),
        }
    }

    fn key(front_id: i32, session_id: i32, order_ref: &str) -> LocalOrderIdentity {
        LocalOrderIdentity { front_id, session_id, order_ref: order_ref.into() }
    }

    #[test]
    fn login_and_current_session_observations_raise_the_monotonic_floor() {
        let mut allocator = OrderRefAllocator::from_login(&login("000007")).unwrap();
        assert_eq!(allocator.trading_day(), "20261209");
        allocator.observe("20261209", &key(7, -42, "000012")).unwrap();
        allocator.observe("20261209", &key(7, -42, "9")).unwrap();
        allocator.observe("20261209", &key(8, -42, "999")).unwrap();
        allocator.observe("20261209", &key(7, -41, "999")).unwrap();
        assert_eq!(allocator.allocate().unwrap(), key(7, -42, "13"));
        assert_eq!(allocator.allocate().unwrap(), key(7, -42, "14"));
        allocator.observe("20261209", &key(7, -42, "13")).unwrap();
        assert_eq!(allocator.allocate().unwrap(), key(7, -42, "15"));
    }

    #[test]
    fn invalid_login_and_matching_session_facts_fail_closed() {
        for value in ["", " ", "-1", "+1", "abc", "1000000000000", "1 2"] {
            assert!(OrderRefAllocator::from_login(&login(value)).is_err());
        }
        let mut row = login("0");
        row.front_id = 0;
        assert!(OrderRefAllocator::from_login(&row).is_err());
        row.front_id = 7;
        row.session_id = 0;
        assert!(OrderRefAllocator::from_login(&row).is_err());
        row.session_id = -42;
        row.trading_day = "20260230".into();
        assert!(OrderRefAllocator::from_login(&row).is_err());
        let mut allocator = OrderRefAllocator::from_login(&login("0")).unwrap();
        for value in ["", "0", "abc", "1000000000000"] {
            assert!(allocator.observe("20261209", &key(7, -42, value)).is_err());
        }
        assert!(allocator.observe("20261208", &key(7, -42, "1")).is_err());
    }

    #[test]
    fn zero_floor_and_exhaustion_do_not_wrap() {
        let mut empty = OrderRefAllocator::from_login(&login("0")).unwrap();
        assert_eq!(empty.allocate().unwrap(), key(7, -42, "1"));
        let mut allocator = OrderRefAllocator::from_login(&login("999999999998")).unwrap();
        assert_eq!(allocator.allocate().unwrap(), key(7, -42, "999999999999"));
        assert!(allocator.allocate().is_err());
        assert!(allocator.allocate().is_err());
    }
}
