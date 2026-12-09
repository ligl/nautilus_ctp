//! Owned snapshots at the Trader SPI boundary.

use anyhow::{Result, ensure};

use ctp2rs::v1alpha1::*;
use rust_decimal::Decimal;

use crate::common::enums::{CtpExchange, UnknownCtpExchange};

use super::TraderHealth;
#[cfg(test)]
use std::sync::atomic::Ordering;
use super::super::protocol::{sdk_decimal, text};

/// Identity of the native account actually bound by this Trader generation.
/// Not a deployment namespace or a Nautilus account identifier.
pub(super) struct CoverageAccount {
    pub(super) broker_id: String,
    pub(super) investor_id: String,
    pub(super) funds_account_id: String,
}

/// A local, quiescent execution cut. Counters never reset; a new cut
/// cannot resurrect an older one. Not a remote atomic snapshot.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CoverageCut {
    private_revision: u64,
    command_revision: u64,
}

#[cfg(test)]
impl CoverageCut {
    pub(super) fn capture(health: &TraderHealth) -> Result<Self> {
        ensure!(health.is_transport_valid(), "CTP coverage session invalid");
        let private_revision = health.private_revision();
        ensure!(private_revision == health.resolved_revision.load(Ordering::Acquire),
            "CTP unresolved private observations prevent coverage refresh");
        let cut = Self { private_revision, command_revision: health.command_revision.load(Ordering::Acquire) };
        cut.ensure_current(health)?;
        Ok(cut)
    }

    pub(super) fn claim(&self, health: &TraderHealth) -> Result<()> {
        self.ensure_current(health)?;
        let next = self.command_revision.checked_add(1).ok_or_else(|| anyhow::anyhow!("CTP command revision exhausted"))?;
        ensure!(health.command_revision.compare_exchange(self.command_revision, next, Ordering::AcqRel, Ordering::Acquire).is_ok(),
            "CTP execution cut already consumed");
        self.ensure_claimed(health)
    }

    pub(super) fn ensure_claimed(&self, health: &TraderHealth) -> Result<()> {
        ensure!(health.is_transport_valid()
            && health.private_revision() == self.private_revision
            && health.resolved_revision.load(Ordering::Acquire) == self.private_revision
            && self.command_revision.checked_add(1) == Some(health.command_revision.load(Ordering::Acquire)),
            "CTP claimed execution cut expired");
        Ok(())
    }

    fn ensure_current(&self, health: &TraderHealth) -> Result<()> {
        ensure!(health.is_transport_valid()
            && health.private_revision() == self.private_revision
            && health.resolved_revision.load(Ordering::Acquire) == self.private_revision
            && health.command_revision.load(Ordering::Acquire) == self.command_revision,
            "CTP execution cut expired");
        Ok(())
    }
}

/// Read-only observation witness. Pending observations and attempts are
/// expected. There is deliberately no claim operation.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ObservationCut {
    private_revision: u64,
    resolved_revision: u64,
    command_revision: u64,
}

#[cfg(test)]
impl ObservationCut {
    pub(super) fn capture(health: &TraderHealth, batch: &super::PrivateBatch) -> Result<Self> {
        batch.ensure_current(health)?;
        let cut = Self { private_revision: batch.revision,
            resolved_revision: batch.resolved_revision,
            command_revision: health.command_revision.load(Ordering::Acquire) };
        ensure!(cut.private_revision.checked_sub(cut.resolved_revision) == Some(u64::try_from(batch.len())?)
            && batch.len() > 0, "CTP observation cut requires complete retained facts");
        cut.ensure_current(health)?;
        Ok(cut)
    }

    fn ensure_current(&self, health: &TraderHealth) -> Result<()> {
        ensure!(health.is_transport_valid()
            && health.private_revision() == self.private_revision
            && health.resolved_revision.load(Ordering::Acquire) == self.resolved_revision
            && health.command_revision.load(Ordering::Acquire) == self.command_revision,
            "CTP observation cut expired");
        Ok(())
    }
}

/// Owns the raw query and exact retained group. No owned execution coverage
/// or command permission is obtainable from this read-only witness.
#[cfg(test)]
pub(crate) struct ObservationCoverage {
    coverage: ExecutionCoverage,
    batch: super::PrivateBatch,
}

#[cfg(test)]
impl ObservationCoverage {
    pub(super) fn new(mut coverage: ExecutionCoverage, cut: ObservationCut,
        batch: super::PrivateBatch,
    ) -> Result<Self> {
        ensure!(coverage.refreshed_cut.is_none() && coverage.observation_cut.is_none()
            && ObservationCut::capture(&coverage.health, &batch)? == cut,
            "CTP observation cut changed before construction");
        coverage.observation_cut = Some(cut);
        let observed = Self { coverage, batch };
        observed.verify_group(&observed.batch)?;
        Ok(observed)
    }

    /// Synthetic query construction for domain tests only. The actual SDK
    /// path captures all attempts and raw observations around the queries.
    #[cfg(unix)]
    pub(crate) fn from_retained_for_test(coverage: ExecutionCoverage, batch: &super::PrivateBatch) -> Result<Self> {
        let cut = ObservationCut::capture(&coverage.health, batch)?;
        let groups = batch.order_groups()?;
        ensure!(groups.len() == 1 && groups[0].same_events(batch),
            "CTP observation test requires complete group");
        let retained = super::PrivateBatch {
            health: batch.health.clone(), resolved_revision: batch.resolved_revision,
            revision: batch.revision, events: batch.events.iter().map(super::Event::clone_private).collect(),
            attempts: batch.attempts.clone(),
        };
        Self::new(coverage, cut, retained)
    }

    /// Deliberately restricted to one complete order group. Query-only
    /// fills or different latest order projections cannot resolve it.
    /// Queries were scope-validated before projecting snapshots; equality
    /// does not claim equality of unprojected SDK fields or raw ID padding.
    pub(crate) fn verify_group(&self, batch: &super::PrivateBatch) -> Result<()> {
        self.coverage.ensure_current()?;
        batch.ensure_current(&self.coverage.health)?;
        ensure!(self.batch.same_events(batch), "CTP observation group changed");
        let (_, observation) = batch.order_trade_progression()?;
        let row = observation.order();
        let account = self.coverage.account.as_ref().ok_or_else(|| anyhow::anyhow!("Missing CTP observation account"))?;
        observation.ensure_scope(&account.broker_id, &account.investor_id, &account.funds_account_id)?;
        ensure!(row.trading_day == self.coverage.login_trading_day && !row.system_id.is_empty(),
            "CTP observation order not exchange identified on login day");
        let mut orders = self.coverage.orders.iter().filter(|query|
            query.local == row.local || (query.exchange == row.exchange && query.instrument == row.instrument
                && query.system_id == row.system_id));
        ensure!(orders.next() == Some(row) && orders.next().is_none(),
            "CTP observation query order differs from retained latest order");
        let mut retained = std::collections::HashMap::new();
        for index in 0..batch.len() {
            let Some((_, fact)) = batch.trade_at(index) else { continue };
            let trade = fact.trade();
            if let Some(previous) = retained.insert(trade.trade_id.as_str(), trade) {
                ensure!(previous == trade, "CTP retained trade conflict");
            }
        }
        for trade in self.coverage.trades.iter().filter(|trade| trade.exchange == row.exchange
            && trade.instrument == row.instrument && trade.system_id == row.system_id)
        {
            ensure!(retained.remove(trade.trade_id.as_str()) == Some(trade),
                "CTP observation query contains unmatched or duplicate trade");
        }
        ensure!(retained.is_empty(), "CTP observation query omitted retained trade");
        self.coverage.ensure_current()
    }

    /// Borrow the stable observation for economic validation only.
    /// The view carries a distinct non-admission marker.
    pub(crate) fn inspect<T>(&self, batch: &super::PrivateBatch,
        f: impl FnOnce(&ExecutionCoverage) -> Result<T>,
    ) -> Result<T> {
        self.verify_group(batch)?;
        let result = f(&self.coverage)?;
        self.verify_group(batch)?;
        Ok(result)
    }
}

pub(crate) struct ExecutionCoverage {
    pub(super) account: Option<CoverageAccount>,
    pub login_trading_day: String,
    pub positions: Vec<PositionSnapshot>,
    pub position_details: Vec<PositionDetailSnapshot>,
    pub orders: Vec<OrderSnapshot>,
    pub trades: Vec<TradeSnapshot>,
    pub(super) health: TraderHealth,
    #[cfg(test)]
    pub(super) refreshed_cut: Option<CoverageCut>,
    #[cfg(test)]
    pub(super) observation_cut: Option<ObservationCut>,
}

impl ExecutionCoverage {
    /// A query batch is usable only while its native generation and private
    /// execution facts are still current.
    pub(crate) fn ensure_current(&self) -> Result<()> {
        ensure!(
            self.health.session_valid.is_valid(),
            "CTP Trader disconnected before reconciliation"
        );
        #[cfg(test)]
        if let Some(cut) = self.observation_cut {
            return cut.ensure_current(&self.health);
        }
        #[cfg(test)]
        if let Some(cut) = self.refreshed_cut {
            return cut.ensure_current(&self.health);
        }
        ensure!(
            self.health.is_current(),
            "CTP private execution state changed before reconciliation"
        );
        Ok(())
    }

    /// Stable observation does not establish quiescent execution evidence.
    pub(crate) fn ensure_admission(&self) -> Result<()> {
        #[cfg(test)]
        ensure!(self.observation_cut.is_none(), "CTP observation coverage cannot authorize admission");
        self.ensure_current()
    }

    /// The account must be checked even if all four query collections are empty.
    pub(crate) fn ensure_account(&self, broker: &str, investor: &str, funds: &str) -> Result<()> {
        self.ensure_current()?;
        ensure!(
            self.account.as_ref().is_some_and(|account|
                account.broker_id == broker
                    && account.investor_id == investor
                    && account.funds_account_id == funds
            ),
            "CTP execution coverage native account mismatch or missing identity"
        );
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn with_account_for_test(mut self, broker: &str, investor: &str, funds: &str) -> Self {
        self.account = Some(CoverageAccount {
            broker_id: broker.into(),
            investor_id: investor.into(),
            funds_account_id: funds.into(),
        });
        self
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        login_trading_day: String,
        positions: Vec<PositionSnapshot>,
        orders: Vec<OrderSnapshot>,
        trades: Vec<TradeSnapshot>,
        health: TraderHealth,
    ) -> Self {
        Self {
            account: None,
            login_trading_day,
            positions,
            position_details: Vec::new(),
            orders,
            trades,
            health,
            refreshed_cut: None,
            observation_cut: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OrderSide {
    Buy,
    Sell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OrderState {
    Resting,
    Partial,
    Filled,
    Canceled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Offset {
    Open,
    Close,
    CloseToday,
    CloseYesterday,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum PositionSide {
    Long,
    Short,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum PositionBucket {
    Today,
    Yesterday,
}

/// Native submit-side correlation. A query can omit this identity; a future
/// command may not substitute an exchange ID or a request ID for it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LocalOrderIdentity {
    pub front_id: i32,
    pub session_id: i32,
    pub order_ref: String,
}

impl LocalOrderIdentity {
    pub(crate) fn is_complete(&self) -> bool {
        self.front_id != 0 && self.session_id != 0 && !self.order_ref.is_empty()
    }
}

#[derive(PartialEq, Eq)]
#[cfg_attr(test, derive(Clone))]
pub(crate) struct OrderSnapshot {
    pub local: LocalOrderIdentity,
    pub order_status: i8,
    pub order_submit_status: i8,
    pub exchange: Result<CtpExchange, UnknownCtpExchange>,
    pub instrument: String,
    pub system_id: String,
    pub side: Option<OrderSide>,
    pub state: Option<OrderState>,
    pub offset: Option<Offset>,
    pub is_speculative_limit_day: bool,
    pub quantity: i32,
    pub traded: i32,
    pub remaining: i32,
    pub price: Option<Decimal>,
    pub insert_date: String,
    pub insert_time: String,
    pub cancel_time: String,
    pub trading_day: String,
}

#[derive(PartialEq, Eq)]
#[cfg_attr(test, derive(Clone))]
pub(crate) struct TradeSnapshot {
    pub order_ref: String,
    pub exchange: Result<CtpExchange, UnknownCtpExchange>,
    pub instrument: String,
    pub system_id: String,
    pub trade_id: String,
    pub side: Option<OrderSide>,
    pub offset: Option<Offset>,
    pub speculative: bool,
    pub quantity: i32,
    pub price: Option<Decimal>,
    pub date: String,
    pub time: String,
    pub trading_day: String,
}

#[cfg_attr(test, derive(Clone))]
pub(crate) struct PositionSnapshot {
    pub exchange: Result<CtpExchange, UnknownCtpExchange>,
    pub instrument: String,
    pub side: Option<PositionSide>,
    pub bucket: Option<PositionBucket>,
    pub speculative: bool,
    pub quantity: i32,
    pub today: i32,
    pub long_frozen: i32,
    pub short_frozen: i32,
    pub trading_day: String,
}

/// Native opening-lot observation. Volume is current remaining quantity,
/// not original fill size; a closed historical lot can still be returned.
#[cfg_attr(test, derive(Clone))]
pub(crate) struct PositionDetailSnapshot {
    pub exchange: Result<CtpExchange, UnknownCtpExchange>,
    pub instrument: String,
    pub side: Option<OrderSide>,
    pub speculative: bool,
    pub trade_type: i8,
    pub spec_posi_type: i8,
    pub combination: String,
    pub trade_id: String,
    pub open_date: String,
    pub trading_day: String,
    pub remaining: i32,
    pub closed: i32,
    pub open_price: Option<Decimal>,
}

impl From<&CThostFtdcInvestorPositionDetailField> for PositionDetailSnapshot {
    fn from(row: &CThostFtdcInvestorPositionDetailField) -> Self {
        Self {
            exchange: text(&row.ExchangeID).parse(),
            instrument: text(&row.InstrumentID),
            side: order_side(row.Direction),
            speculative: row.HedgeFlag as u8 == THOST_FTDC_HF_Speculation,
            trade_type: row.TradeType,
            spec_posi_type: row.SpecPosiType,
            combination: text(&row.CombInstrumentID),
            trade_id: text(&row.TradeID).trim().to_owned(),
            open_date: text(&row.OpenDate),
            trading_day: text(&row.TradingDay),
            remaining: row.Volume,
            closed: row.CloseVolume,
            open_price: sdk_decimal(row.OpenPrice),
        }
    }
}

impl PositionSnapshot {
    pub fn has_exposure(&self) -> bool {
        self.quantity != 0 || self.today != 0 || self.long_frozen != 0 || self.short_frozen != 0
    }
}

fn order_side(code: i8) -> Option<OrderSide> {
    let code = code as u8;
    if code == THOST_FTDC_D_Buy {
        Some(OrderSide::Buy)
    } else if code == THOST_FTDC_D_Sell {
        Some(OrderSide::Sell)
    } else {
        None
    }
}

#[allow(
    non_upper_case_globals,
    reason = "The patterns use the vendor's protocol names"
)]
fn offset(code: i8) -> Option<Offset> {
    match code as u8 {
        THOST_FTDC_OF_Open => Some(Offset::Open),
        THOST_FTDC_OF_Close => Some(Offset::Close),
        THOST_FTDC_OF_CloseToday => Some(Offset::CloseToday),
        THOST_FTDC_OF_CloseYesterday => Some(Offset::CloseYesterday),
        _ => None,
    }
}

#[allow(
    non_upper_case_globals,
    reason = "The patterns use the vendor's protocol names"
)]
fn order_state(row: &CThostFtdcOrderField, exchange: Option<&CtpExchange>) -> Option<OrderState> {
    match (row.OrderStatus as u8, row.OrderSubmitStatus as u8) {
        (THOST_FTDC_OST_NoTradeQueueing, THOST_FTDC_OSS_Accepted) => Some(OrderState::Resting),
        (THOST_FTDC_OST_PartTradedQueueing, THOST_FTDC_OSS_Accepted) => Some(OrderState::Partial),
        (THOST_FTDC_OST_AllTraded, THOST_FTDC_OSS_Accepted) => Some(OrderState::Filled),
        // SimNow can retain InsertSubmitted after a complete SHFE fill. Reconciliation
        // still requires the venue order ID and every trade covering the full volume.
        (THOST_FTDC_OST_AllTraded, THOST_FTDC_OSS_InsertSubmitted)
            if exchange == Some(&CtpExchange::Shfe) =>
        {
            Some(OrderState::Filled)
        }
        (THOST_FTDC_OST_Canceled, THOST_FTDC_OSS_Accepted) => Some(OrderState::Canceled),
        _ => None,
    }
}

impl From<&CThostFtdcOrderField> for OrderSnapshot {
    fn from(row: &CThostFtdcOrderField) -> Self {
        let exchange = text(&row.ExchangeID).parse();
        let state = order_state(row, exchange.as_ref().ok());
        Self {
            local: LocalOrderIdentity {
                front_id: row.FrontID,
                session_id: row.SessionID,
                order_ref: text(&row.OrderRef).trim().to_owned(),
            },
            order_status: row.OrderStatus,
            order_submit_status: row.OrderSubmitStatus,
            exchange,
            instrument: text(&row.InstrumentID),
            system_id: text(&row.OrderSysID).trim().to_owned(),
            side: order_side(row.Direction),
            state,
            offset: offset(row.CombOffsetFlag[0]),
            is_speculative_limit_day: row.OrderPriceType as u8 == THOST_FTDC_OPT_LimitPrice
                && row.TimeCondition as u8 == THOST_FTDC_TC_GFD
                && row.VolumeCondition as u8 == THOST_FTDC_VC_AV
                && row.ContingentCondition as u8 == THOST_FTDC_CC_Immediately
                && row.ForceCloseReason as u8 == THOST_FTDC_FCC_NotForceClose
                && row.IsAutoSuspend == 0
                && row.UserForceClose == 0
                && row.IsSwapOrder == 0
                && row.CombHedgeFlag[0] as u8 == THOST_FTDC_HF_Speculation
                && row.CombOffsetFlag[1..].iter().all(|flag| *flag == 0)
                && row.CombHedgeFlag[1..].iter().all(|flag| *flag == 0),
            quantity: row.VolumeTotalOriginal,
            traded: row.VolumeTraded,
            remaining: row.VolumeTotal,
            price: sdk_decimal(row.LimitPrice),
            insert_date: text(&row.InsertDate),
            insert_time: text(&row.InsertTime),
            cancel_time: text(&row.CancelTime),
            trading_day: text(&row.TradingDay),
        }
    }
}

impl From<&CThostFtdcTradeField> for TradeSnapshot {
    fn from(row: &CThostFtdcTradeField) -> Self {
        Self {
            exchange: text(&row.ExchangeID).parse(),
            instrument: text(&row.InstrumentID),
            system_id: text(&row.OrderSysID).trim().to_owned(),
            trade_id: text(&row.TradeID).trim().to_owned(),
            order_ref: text(&row.OrderRef).trim().to_owned(),
            side: order_side(row.Direction),
            offset: offset(row.OffsetFlag),
            speculative: row.HedgeFlag as u8 == THOST_FTDC_HF_Speculation,
            quantity: row.Volume,
            price: sdk_decimal(row.Price),
            date: text(&row.TradeDate),
            time: text(&row.TradeTime),
            trading_day: text(&row.TradingDay),
        }
    }
}

impl From<&CThostFtdcInvestorPositionField> for PositionSnapshot {
    #[allow(
        non_upper_case_globals,
        reason = "The patterns use the vendor's protocol names"
    )]
    fn from(row: &CThostFtdcInvestorPositionField) -> Self {
        Self {
            exchange: text(&row.ExchangeID).parse(),
            instrument: text(&row.InstrumentID),
            side: match row.PosiDirection as u8 {
                THOST_FTDC_PD_Long => Some(PositionSide::Long),
                THOST_FTDC_PD_Short => Some(PositionSide::Short),
                _ => None,
            },
            bucket: match row.PositionDate as u8 {
                THOST_FTDC_PSD_Today => Some(PositionBucket::Today),
                THOST_FTDC_PSD_History => Some(PositionBucket::Yesterday),
                _ => None,
            },
            speculative: row.HedgeFlag as u8 == THOST_FTDC_HF_Speculation,
            quantity: row.Position,
            today: row.TodayPosition,
            long_frozen: row.LongFrozen,
            short_frozen: row.ShortFrozen,
            trading_day: text(&row.TradingDay),
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::simnow_fill(
        CtpExchange::Shfe,
        THOST_FTDC_OST_AllTraded,
        THOST_FTDC_OSS_InsertSubmitted,
        Some(OrderState::Filled)
    )]
    #[case::still_pending(
        CtpExchange::Shfe,
        THOST_FTDC_OST_NoTradeQueueing,
        THOST_FTDC_OSS_InsertSubmitted,
        None
    )]
    #[case::rejected(
        CtpExchange::Shfe,
        THOST_FTDC_OST_AllTraded,
        THOST_FTDC_OSS_InsertRejected,
        None
    )]
    #[case::other_exchange(
        CtpExchange::Dce,
        THOST_FTDC_OST_AllTraded,
        THOST_FTDC_OSS_InsertSubmitted,
        None
    )]
    fn order_state_uses_the_shfe_terminal_status_only_for_the_observed_combination(
        #[case] exchange: CtpExchange,
        #[case] status: u8,
        #[case] submit_status: u8,
        #[case] expected: Option<OrderState>,
    ) {
        let row = CThostFtdcOrderField {
            OrderStatus: status as i8,
            OrderSubmitStatus: submit_status as i8,
            ..Default::default()
        };
        assert_eq!(order_state(&row, Some(&exchange)), expected);
    }
}
