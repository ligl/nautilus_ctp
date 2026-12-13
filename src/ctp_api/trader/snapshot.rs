//! Owned snapshots at the Trader SPI boundary.

use anyhow::{Result, ensure};

use ctp2rs::v1alpha1::*;
use rust_decimal::Decimal;

use crate::common::enums::{CtpExchange, UnknownCtpExchange};

use super::{InvestorRow, TraderHealth};
use super::super::protocol::{sdk_decimal, text};

/// Identity of the native account actually bound by this Trader generation.
/// Not a deployment namespace or a Nautilus account identifier.
pub(super) struct CoverageAccount {
    pub(super) broker_id: String,
    pub(super) investor_id: String,
    pub(super) funds_account_id: String,
}

pub(crate) struct ExecutionCoverage {
    pub(super) account: Option<CoverageAccount>,
    pub login_trading_day: String,
    pub positions: Vec<PositionSnapshot>,
    // Preserve the scoped native row, including original OrderSysID bytes.
    pub orders: Vec<InvestorRow<OrderSnapshot>>,
    pub trades: Vec<InvestorRow<TradeSnapshot>>,
    pub(super) health: TraderHealth,
    pub(super) revision: (u64, u64),
    pub collected_from: nautilus_core::UnixNanos,
}

impl ExecutionCoverage {
    /// A query batch is usable only while its native generation and private
    /// execution facts are still current.
    pub(crate) fn ensure_current(&self) -> Result<()> {
        ensure!(
            self.health.session_valid.is_valid(),
            "CTP Trader disconnected before reconciliation"
        );
        ensure!(
            self.health.activity_revision() == self.revision,
            "CTP private execution state changed before reconciliation"
        );
        Ok(())
    }

    /// The account must be checked even if all query collections are empty.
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

pub(crate) use crate::common::enums::Offset;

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

#[derive(Clone, PartialEq, Eq)]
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

impl OrderSnapshot {
    /// The observed rejection shape is not an accepted order with a venue ID.
    /// It does not, by itself, identify a particular Core submission.
    pub(crate) fn is_unaccepted_rejection(&self) -> bool {
        self.order_status == b'5' as i8 && self.order_submit_status == b'4' as i8
            && self.system_id.is_empty() && self.traded == 0
    }

    /// OrderStatus describes the order; OrderSubmitStatus describes a command.
    /// A working order can be reported independently of a pending/rejected
    /// cancel. These two shapes are a report-only interpretation, not native
    /// command admission or proof of the result of a particular cancel attempt.
    #[allow(non_upper_case_globals, reason = "The patterns use the vendor's protocol names")]
    pub(crate) fn report_state(&self) -> Option<OrderState> {
        self.state.or_else(|| {
            if self.system_id.is_empty() { return None; }
            match (self.order_status as u8, self.order_submit_status as u8) {
                (THOST_FTDC_OST_NoTradeQueueing, THOST_FTDC_OSS_CancelSubmitted | THOST_FTDC_OSS_CancelRejected) => Some(OrderState::Resting),
                (THOST_FTDC_OST_PartTradedQueueing, THOST_FTDC_OSS_CancelSubmitted | THOST_FTDC_OSS_CancelRejected) => Some(OrderState::Partial),
                _ => None,
            }
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
#[allow(dead_code)] // raw native trade fields retained for standard reporting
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
#[allow(dead_code)] // raw native facts retained for standard reporting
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
#[allow(dead_code)] // raw native facts retained for standard reporting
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
    impl ExecutionCoverage {
        pub(crate) fn with_account_for_test(mut self, broker: &str, investor: &str, funds: &str) -> Self {
            self.account = Some(CoverageAccount {
                broker_id: broker.into(),
                investor_id: investor.into(),
                funds_account_id: funds.into(),
            });
            self
        }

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
                orders: orders.into_iter().map(|row| {
                    let raw = row.system_id.clone();
                    InvestorRow::order_for_test(row, "test", "investor", "funds", &raw)
                }).collect(),
                trades: trades.into_iter().map(|row| InvestorRow::new(&[], &[], &[], row)).collect(),
                health,
                revision: (0, 0),
                collected_from: nautilus_core::time::get_atomic_clock_realtime().get_time_ns(),
            }
        }
    }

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
