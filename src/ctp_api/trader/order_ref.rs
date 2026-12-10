//! Native numeric reference allocation, scoped by the owning TraderSession.
//! Login metadata and native order identities remain the session's responsibility.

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
    high_water: u64,
}

impl OrderRefAllocator {
    /// A missing or nonnumeric MaxOrderRef does not authorize a fresh sequence.
    pub(super) fn new(max_order_ref: &str) -> Result<Self> {
        Ok(Self { high_water: numeric_ref(max_order_ref)? })
    }

    pub(super) fn observe(&mut self, order_ref: &str) -> Result<()> {
        let value = numeric_ref(order_ref)?;
        ensure!(value > 0, "Zero CTP observed order reference");
        self.high_water = self.high_water.max(value);
        Ok(())
    }

    /// Consume a number even if subsequent preparation fails. Never wrap or recycle.
    pub(super) fn allocate(&mut self) -> Result<String> {
        ensure!(self.high_water < MAX_REF, "CTP numeric order reference exhausted");
        self.high_water += 1;
        Ok(self.high_water.to_string())
    }
}

impl TraderLogin {
    /// Login metadata is a lower bound, not a proof of account-wide exclusivity.
    pub(super) fn order_ref_allocator(&self) -> Result<OrderRefAllocator> {
        ensure!(
            self.front_id != 0 && self.session_id != 0
                && self.trading_day.len() == 8
                && self.trading_day.bytes().all(|b| b.is_ascii_digit())
                && Date::strptime("%Y%m%d", &self.trading_day).is_ok(),
            "Incomplete CTP command session identity"
        );
        OrderRefAllocator::new(&self.max_order_ref)
    }

    /// Only orders from this native session can raise its numeric reference floor.
    pub(super) fn observe_order_ref(
        &self,
        allocator: &mut OrderRefAllocator,
        day: &str,
        local: &LocalOrderIdentity,
    ) -> Result<()> {
        if local.front_id != self.front_id || local.session_id != self.session_id {
            return Ok(());
        }
        ensure!(day == self.trading_day, "CTP order reference session/day conflict");
        allocator.observe(&local.order_ref)
    }

    pub(super) fn local_order_identity(&self, order_ref: String) -> LocalOrderIdentity {
        LocalOrderIdentity {
            front_id: self.front_id,
            session_id: self.session_id,
            order_ref,
        }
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
        let login = login("000007");
        let mut allocator = login.order_ref_allocator().unwrap();
        login.observe_order_ref(&mut allocator, "20261209", &key(7, -42, "000012")).unwrap();
        login.observe_order_ref(&mut allocator, "20261209", &key(7, -42, "9")).unwrap();
        login.observe_order_ref(&mut allocator, "20261209", &key(8, -42, "999")).unwrap();
        login.observe_order_ref(&mut allocator, "20261209", &key(7, -41, "999")).unwrap();
        assert_eq!(login.local_order_identity(allocator.allocate().unwrap()), key(7, -42, "13"));
        assert_eq!(allocator.allocate().unwrap(), "14");
        login.observe_order_ref(&mut allocator, "20261209", &key(7, -42, "13")).unwrap();
        assert_eq!(allocator.allocate().unwrap(), "15");
    }

    #[test]
    fn invalid_login_and_matching_session_facts_fail_closed() {
        for value in ["", " ", "-1", "+1", "abc", "1000000000000", "1 2"] {
            assert!(login(value).order_ref_allocator().is_err());
        }
        let mut row = login("0");
        row.front_id = 0;
        assert!(row.order_ref_allocator().is_err());
        row.front_id = 7;
        row.session_id = 0;
        assert!(row.order_ref_allocator().is_err());
        row.session_id = -42;
        row.trading_day = "20260230".into();
        assert!(row.order_ref_allocator().is_err());
        let login = login("0");
        let mut allocator = login.order_ref_allocator().unwrap();
        for value in ["", "0", "abc", "1000000000000"] {
            assert!(login.observe_order_ref(&mut allocator, "20261209", &key(7, -42, value)).is_err());
        }
        assert!(login.observe_order_ref(&mut allocator, "20261208", &key(7, -42, "1")).is_err());
        assert_eq!(allocator.allocate().unwrap(), "1");
    }

    #[test]
    fn zero_floor_and_exhaustion_do_not_wrap() {
        let mut empty = OrderRefAllocator::new("0").unwrap();
        assert_eq!(empty.allocate().unwrap(), "1");
        let mut allocator = OrderRefAllocator::new("999999999998").unwrap();
        assert_eq!(allocator.allocate().unwrap(), "999999999999");
        assert!(allocator.allocate().is_err());
        assert!(allocator.allocate().is_err());
    }

    #[test]
    fn independent_sessions_can_allocate_the_same_numeric_reference() {
        let first = login("0");
        let mut second = login("0");
        second.session_id = -43;
        let a = first.local_order_identity(first.order_ref_allocator().unwrap().allocate().unwrap());
        let b = second.local_order_identity(second.order_ref_allocator().unwrap().allocate().unwrap());
        assert_eq!(a.order_ref, b.order_ref);
        assert_ne!(a, b);
    }
}
