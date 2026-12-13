//! Canonical CTP command intent for all six markets. Preparation, not authorization.
//! Core owns order lifecycle and strategy positions; the native intent only
//! supplies transient native command attributes. Core owns persistence.

use anyhow::{Context, Result, bail, ensure};
use nautilus_common::{cache::Cache, messages::execution::SubmitOrder};
use nautilus_model::{
    enums::{OrderSide, OrderStatus, OrderType, TimeInForce},
    events::{OrderEventAny, OrderInitialized},
    orders::Order,
    identifiers::{AccountId, ClientId, ClientOrderId, InstrumentId, OrderListId, PositionId, StrategyId, TraderId},
    instruments::InstrumentAny,
    types::Price,
};
use rust_decimal::{Decimal, prelude::ToPrimitive};

use crate::{common::{enums::{CtpExchange, split_future_id}, exchange_rules::ExchangeRules}, ctp_api::Offset};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SubmitIntent {
    pub trader_id: TraderId,
    pub strategy_id: StrategyId,
    pub client_order_id: ClientOrderId,
    pub instrument_id: InstrumentId,
    pub position_id: Option<PositionId>,
    pub side: OrderSide,
    pub offset: Offset,
    pub quantity: i32,
    pub limit_price: Price,
}

fn offset_from_tags<'a>(tags: impl IntoIterator<Item = &'a str>) -> Result<Offset> {
    let mut offset = None;
    for tag in tags {
        if let Some(value) = tag.strip_prefix("ctp.offset=") {
            ensure!(offset.is_none(), "Duplicate CTP offset tag");
            offset = Some(match value {
                "OPEN" => Offset::Open,
                "CLOSE" => Offset::Close,
                "CLOSE_TODAY" => Offset::CloseToday,
                "CLOSE_YESTERDAY" => Offset::CloseYesterday,
                _ => bail!("Unsupported CTP offset"),
            });
        } else {
            ensure!(!tag.starts_with("ctp."), "Unsupported CTP order tag");
        }
    }
    offset.context("Explicit CTP offset tag required")
}

impl SubmitIntent {
    pub(super) fn from_command(
        command: &SubmitOrder,
        trader: TraderId,
        client: ClientId,
        exchanges: &[CtpExchange],
        instrument: &InstrumentAny,
    ) -> Result<Self> {
        Self::from_list_member(command, trader, client, exchanges, instrument, None)
    }

    pub(super) fn from_list_member(
        command: &SubmitOrder,
        trader: TraderId,
        client: ClientId,
        exchanges: &[CtpExchange],
        instrument: &InstrumentAny,
        list_id: Option<OrderListId>,
    ) -> Result<Self> {
        let init = &command.order_init;
        ensure!(init.order_list_id == list_id, "CTP order list membership mismatch");
        ensure!(
            command.trader_id == trader && init.trader_id == trader
                && command.strategy_id == init.strategy_id
                && command.instrument_id == init.instrument_id
                && command.client_order_id == init.client_order_id
                && command.client_id.is_none_or(|id| id == client),
            "CTP command identity or client route mismatch"
        );
        ensure!(command.exec_algorithm_id.is_none() && command.params.is_none(),
            "Unsupported CTP command attributes");
        Self::from_initialization(init, command.position_id, exchanges, instrument, true)
    }

    /// Recover original command attributes from a retained Core order.
    /// A previously confirmed order must retain its exact venue identity.
    /// This is not permission to send.
    /// Original command-only attributes were checked before identity preparation.
    pub(super) fn from_recovered_order(
        cache: &Cache,
        client_order_id: ClientOrderId,
        trader: TraderId,
        client: ClientId,
        account: AccountId,
        exchanges: &[CtpExchange],
    ) -> Result<Self> {
        Self::from_owned_order(cache, client_order_id, trader, client, account, exchanges, false)
    }

    /// Live projection may observe a Core cancellation in flight. Recovery
    /// remains restricted to the previously verified status subset.
    pub(super) fn from_live_order(
        cache: &Cache, client_order_id: ClientOrderId, trader: TraderId, client: ClientId,
        account: AccountId, exchanges: &[CtpExchange],
    ) -> Result<Self> {
        Self::from_owned_order(cache, client_order_id, trader, client, account, exchanges, true)
    }

    fn from_owned_order(
        cache: &Cache, client_order_id: ClientOrderId, trader: TraderId, client: ClientId,
        account: AccountId, exchanges: &[CtpExchange], live: bool,
    ) -> Result<Self> {
        let order = cache.order(&client_order_id).context("Missing CTP Core order")?;
        ensure!(
            order.client_order_id() == client_order_id && order.trader_id() == trader
                && order.account_id() == Some(account) && cache.client_id(&client_order_id) == Some(&client)
                && !order.strategy_id().is_external(),
            "CTP recovered Core identity or route mismatch"
        );
        match order.status() {
            status if status == OrderStatus::Submitted || (live && status == OrderStatus::Rejected) =>
                ensure!(order.venue_order_id().is_none() && cache.venue_order_id(&client_order_id).is_none()
                    && order.filled_qty().as_decimal() == Decimal::ZERO,
                    "CTP unaccepted order has conflicting venue identity or fills"),
            status if matches!(status, OrderStatus::Accepted | OrderStatus::PartiallyFilled
                | OrderStatus::Filled | OrderStatus::Canceled)
                || (live && status == OrderStatus::PendingCancel) => {
                let venue = order.venue_order_id().context("Missing confirmed Core venue identity")?;
                ensure!(cache.venue_order_id(&client_order_id) == Some(&venue)
                    && cache.client_order_id(&venue) == Some(&client_order_id),
                    "CTP confirmed Core venue index mismatch");
            }
            _ => bail!("Unsupported CTP recovered Core order state"),
        }
        let events = order.events();
        let Some(OrderEventAny::Initialized(init)) = events.first().copied() else {
            bail!("Missing CTP Core initialization");
        };
        ensure!(init.client_order_id == client_order_id && init.trader_id == trader
            && init.strategy_id == order.strategy_id() && init.instrument_id == order.instrument_id()
            && init.order_side == order.order_side() && init.quantity == order.quantity()
            && init.price == order.price() && init.order_type == order.order_type()
            && init.time_in_force == order.time_in_force() && init.reduce_only == order.is_reduce_only(),
            "CTP recovered Core attributes differ from initialization");
        let position_id = cache.position_id(&client_order_id).copied();
        ensure!(order.position_id().is_none_or(|id| Some(id) == position_id),
            "CTP recovered Core position index mismatch");
        // An opening order may acquire a Core position after its first fill.
        // That is not an original close target or a persisted command attribute.
        if !init.reduce_only {
            ensure!(position_id.is_some() == (order.filled_qty().as_decimal() > Decimal::ZERO),
                "CTP recovered opening order position assignment mismatch");
        }
        let instrument = cache.instrument(&init.instrument_id).context("Missing CTP Core contract")?;
        Self::from_initialization(init, if init.reduce_only { position_id } else { None }, exchanges, instrument, false)
    }

    fn from_initialization(
        init: &OrderInitialized,
        position_id: Option<PositionId>,
        exchanges: &[CtpExchange],
        instrument: &InstrumentAny,
        check_current_quantity_limits: bool,
    ) -> Result<Self> {
        let InstrumentAny::FuturesContract(contract) = instrument else {
            bail!("CTP command requires a futures contract");
        };
        let exchange = split_future_id(&contract.id)?.1;
        ensure!(contract.id == init.instrument_id && exchanges.contains(&exchange),
            "CTP command is outside the configured exchange route");
        ensure!(
            init.order_type == OrderType::Limit && init.time_in_force == TimeInForce::Day
                && !init.post_only && !init.quote_quantity && !init.reconciliation
                && init.activation_price.is_none() && init.trigger_price.is_none()
                && init.trigger_type.is_none() && init.limit_offset.is_none()
                && init.trailing_offset.is_none() && init.trailing_offset_type.is_none()
                && init.expire_time.is_none() && init.display_qty.is_none()
                && init.emulation_trigger.is_none() && init.trigger_instrument_id.is_none()
                && init.contingency_type.is_none()
                && init.linked_order_ids.is_none() && init.parent_order_id.is_none()
                && init.exec_algorithm_id.is_none() && init.exec_algorithm_params.is_none()
                && init.exec_spawn_id.is_none(),
            "Unsupported CTP command attributes"
        );
        let offset = offset_from_tags(
            init.tags.iter().flatten().map(|tag| tag.as_str()),
        )?;
        let quantity = init.quantity.as_decimal();
        let increment = contract.size_increment.as_decimal();
        ensure!(
            quantity > Decimal::ZERO && quantity.fract().is_zero()
                && increment > Decimal::ZERO && quantity % increment == Decimal::ZERO,
            "Invalid CTP order quantity"
        );
        let quantity = quantity.to_i32().context("CTP order quantity exceeds native range")?;
        // Current instrument bounds constrain a new command, not the
        // historical quantity of an already submitted/accepted order.
        if check_current_quantity_limits {
            ensure!(contract.min_quantity.is_none_or(|min| init.quantity >= min)
                && contract.max_quantity.is_none_or(|max| init.quantity <= max),
                "CTP order quantity outside instrument bounds");
            // Validate metadata shape, not its unspecified Offset scope.
            // The raw InstrumentField bounds remain observations. A
            // command-specific verified limit or the isolated fixture's
            // conservative gate belongs at native admission.
            let _ = crate::common::parse::CtpOrderQuantityLimits::from_contract(contract)?;
        }
        let price = init.price.context("CTP limit price required")?;
        let decimal = price.as_decimal();
        let tick = contract.price_increment.as_decimal();
        ensure!(
            decimal > Decimal::ZERO && tick > Decimal::ZERO && decimal % tick == Decimal::ZERO
                && contract.min_price.is_none_or(|min| price >= min)
                && contract.max_price.is_none_or(|max| price <= max),
            "CTP order price is outside the instrument grid or limits"
        );
        ensure!(
            init.reduce_only == (offset != Offset::Open),
            "CTP offset conflicts with reduce_only"
        );
        let result = Self {
            trader_id: init.trader_id,
            strategy_id: init.strategy_id,
            client_order_id: init.client_order_id,
            instrument_id: init.instrument_id,
            position_id,
            side: init.order_side,
            offset,
            quantity,
            limit_price: price,
        };
        result.validate()?;
        Ok(result)
    }

    // Structural facts alone do not authorize an SDK call.
    // Current strategy ownership, close availability and funds remain separate.
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            ExchangeRules::new(split_future_id(&self.instrument_id)?.1)
                .accepts_order_offset(self.offset)
                && self.quantity > 0 && self.limit_price.as_decimal() > Decimal::ZERO,
            "Invalid CTP order intent or market offset"
        );
        ensure!(
            match self.offset {
                Offset::Open => self.position_id.is_none(),
                Offset::Close | Offset::CloseToday | Offset::CloseYesterday => self.position_id.is_some(),
            },
            "CTP position identity and offset disagree"
        );
        Ok(())
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::common::parse::{CtpInstrument, parse_future};
    use nautilus_core::{UUID4, UnixNanos};
    use nautilus_model::{events::OrderInitialized, types::Quantity};
    use rstest::rstest;

    pub(in crate::execution) fn contract() -> InstrumentAny {
        parse_future(CtpInstrument {
            instrument_id: "rb2701", exchange_id: "SHFE", product_id: "rb",
            product_class: "1", delivery_year: 2027, delivery_month: 1, open_date: "20260102", expire_date: "20270115",
            volume_multiple: 10, price_tick: Decimal::ONE,
        }, UnixNanos::default(), UnixNanos::default()).unwrap().into()
    }

    pub(in crate::execution) fn command() -> SubmitOrder {
        let trader = TraderId::from("TESTER-001");
        let strategy = StrategyId::from("CTP-001");
        let instrument = "rb2701-XSGE.CTP".parse().unwrap();
        let id = ClientOrderId::new_checked("CTP-ORDER-1").unwrap();
        let init = OrderInitialized {
            trader_id: trader, strategy_id: strategy, instrument_id: instrument, client_order_id: id,
            order_side: OrderSide::Buy, order_type: OrderType::Limit, quantity: Quantity::from(1),
            time_in_force: TimeInForce::Day, post_only: false, reduce_only: false,
            quote_quantity: false, reconciliation: false, event_id: UUID4::new(),
            ts_event: 0.into(), ts_init: 0.into(), price: Some(Price::from("3100")),
            activation_price: None, trigger_price: None, trigger_type: None,
            limit_offset: None, trailing_offset: None, trailing_offset_type: None,
            expire_time: None, display_qty: None, emulation_trigger: None,
            trigger_instrument_id: None, contingency_type: None, order_list_id: None,
            linked_order_ids: None, parent_order_id: None, exec_algorithm_id: None,
            exec_algorithm_params: None, exec_spawn_id: None,
            tags: Some(vec!["ctp.offset=OPEN".into()]), causation_id: None,
        };
        SubmitOrder::new(trader, Some(ClientId::from("CTP")), strategy, instrument, id,
            init, None, None, None, UUID4::new(), 0.into(), None)
    }

    pub(in crate::execution) fn prepare(command: &SubmitOrder) -> Result<SubmitIntent> {
        SubmitIntent::from_command(command, TraderId::from("TESTER-001"), ClientId::from("CTP"),
            &[CtpExchange::Shfe], &contract())
    }

    #[test]
    fn configured_markets_share_the_same_intent_contract() {
        for (market, raw, product) in [
            (CtpExchange::Shfe, "rb2701", "rb"), (CtpExchange::Ine, "sc2701", "sc"),
            (CtpExchange::Dce, "m2701", "m"), (CtpExchange::Czce, "MA701", "MA"),
            (CtpExchange::Cffex, "IF2701", "IF"), (CtpExchange::Gfex, "si2701", "si"),
        ] {
            let mut future = parse_future(CtpInstrument {
                instrument_id: raw, exchange_id: market.as_str(), product_id: product,
                product_class: "1", delivery_year: 2027, delivery_month: 1,
                open_date: "20260102", expire_date: "20270115",
                volume_multiple: 10, price_tick: Decimal::ONE,
            }, UnixNanos::default(), UnixNanos::default()).unwrap();
            // Synthetic identical type bounds do not prove either the
            // opening or closing minimum. This is structural preparation,
            // not evidence that a one-lot order is accepted by a market.
            crate::common::parse::CtpOrderQuantityLimits {
                min_limit_order_volume: Some(5), max_limit_order_volume: Some(100),
                min_market_order_volume: Some(5), max_market_order_volume: Some(100),
            }.apply_to(&mut future).unwrap();
            assert_eq!(future.min_quantity, Some(Quantity::from(1)));
            assert_eq!(future.max_quantity, None);
            let definition: InstrumentAny = future.into();
            let id = match &definition {
                InstrumentAny::FuturesContract(future) => future.id,
                _ => unreachable!(),
            };
            let dated = matches!(market, CtpExchange::Shfe | CtpExchange::Ine);
            for (tag, closing, valid) in [
                ("OPEN", false, true), ("CLOSE", true, !dated),
                ("CLOSE_TODAY", true, dated), ("CLOSE_YESTERDAY", true, dated),
            ] {
                let mut cmd = command();
                cmd.instrument_id = id;
                cmd.order_init.instrument_id = id;
                cmd.order_init.tags = Some(vec![format!("ctp.offset={tag}").as_str().into()]);
                cmd.order_init.reduce_only = closing;
                cmd.position_id = closing.then(|| PositionId::new_checked("P-1").unwrap());
                let actual = SubmitIntent::from_command(&cmd, cmd.trader_id,
                    ClientId::from("CTP"), &[market], &definition);
                assert_eq!(actual.is_ok(), valid, "{market:?}/{tag}: {actual:?}");
                assert!(SubmitIntent::from_command(&cmd, cmd.trader_id,
                    ClientId::from("CTP"), &[], &definition).is_err());
            }
        }
    }

    #[test]
    fn proven_generic_bounds_constrain_new_commands_not_retained_order_facts() {
        let mut definition = contract();
        let InstrumentAny::FuturesContract(future) = &mut definition else { unreachable!() };
        crate::common::parse::CtpOrderQuantityLimits {
            min_limit_order_volume: Some(2), max_limit_order_volume: Some(5),
            min_market_order_volume: Some(1), max_market_order_volume: Some(100),
        }.apply_to(future).unwrap();
        // Explicit generic host constraints, unlike the SDK metadata,
        // are asserted to apply to both opening and closing.
        future.min_quantity = Some(Quantity::from(2));
        future.max_quantity = Some(Quantity::from(5));
        let mut cmd = command();
        let prepare = |cmd: &SubmitOrder| SubmitIntent::from_command(
            cmd, cmd.trader_id, ClientId::from("CTP"), &[CtpExchange::Shfe], &definition);
        assert!(prepare(&cmd).is_err());
        assert!(SubmitIntent::from_initialization(&cmd.order_init, None,
            &[CtpExchange::Shfe], &definition, false).is_ok());
        for (qty, valid) in [(2, true), (5, true), (6, false)] {
            cmd.order_init.quantity = Quantity::from(qty as u64);
            assert_eq!(prepare(&cmd).is_ok(), valid);
        }
        cmd.order_init.reduce_only = true;
        cmd.order_init.tags = Some(vec!["ctp.offset=CLOSE_TODAY".into()]);
        cmd.position_id = Some(PositionId::new_checked("P-1").unwrap());
        assert!(prepare(&cmd).is_err(), "Proven generic bound also applies to close orders");
    }

    #[rstest]
    #[case::open("OPEN", false, false, true)]
    #[case::close_today("CLOSE_TODAY", true, true, true)]
    #[case::close_yesterday("CLOSE_YESTERDAY", true, true, true)]
    #[case::ambiguous("CLOSE", true, true, false)]
    #[case::open_reduce("OPEN", true, false, false)]
    #[case::close_not_reduce("CLOSE_TODAY", false, true, false)]
    #[case::close_unassigned("CLOSE_TODAY", true, false, false)]
    #[case::open_position("OPEN", false, true, false)]
    fn explicit_offset_and_position_contract(
        #[case] offset: &str, #[case] reduce: bool, #[case] position: bool, #[case] valid: bool,
    ) {
        for side in [OrderSide::Buy, OrderSide::Sell] {
            let mut cmd = command();
            cmd.order_init.order_side = side;
            cmd.order_init.tags = Some(vec![format!("ctp.offset={offset}").as_str().into()]);
            cmd.order_init.reduce_only = reduce;
            cmd.position_id = position.then(|| PositionId::new_checked("P-1").unwrap());
            let result = prepare(&cmd);
            assert_eq!(result.is_ok(), valid, "{result:?}");
            if let Ok(intent) = result { assert_eq!(intent.side, side); }
        }
    }

    #[rstest]
    #[case::missing("missing")]
    #[case::duplicate("duplicate")]
    #[case::unsupported_tag("tag")]
    #[case::wrong_client("client")]
    #[case::wrong_strategy("strategy")]
    #[case::wrong_route("route")]
    #[case::fraction("fraction")]
    #[case::overflow("overflow")]
    #[case::off_tick("price")]
    #[case::gtc("gtc")]
    #[case::post_only("post")]
    #[case::market("market")]
    fn unsupported_command_is_not_an_intent(#[case] mutation: &str) {
        let mut cmd = command();
        match mutation {
            "missing" => cmd.order_init.tags = None,
            "duplicate" => cmd.order_init.tags.as_mut().unwrap().push("ctp.offset=OPEN".into()),
            "tag" => cmd.order_init.tags.as_mut().unwrap().push("ctp.hedge=HEDGE".into()),
            "client" => cmd.client_id = Some(ClientId::from("OTHER")),
            "strategy" => cmd.strategy_id = StrategyId::from("OTHER-001"),
            "route" => return assert!(SubmitIntent::from_command(&cmd, cmd.trader_id, ClientId::from("CTP"),
                &[CtpExchange::Dce], &contract()).is_err()),
            "fraction" => cmd.order_init.quantity = Quantity::from("1.5"),
            "overflow" => cmd.order_init.quantity = Quantity::from(i32::MAX as u64 + 1),
            "price" => cmd.order_init.price = Some(Price::from("3100.5")),
            "gtc" => cmd.order_init.time_in_force = TimeInForce::Gtc,
            "post" => cmd.order_init.post_only = true,
            "market" => cmd.order_init.order_type = OrderType::Market,
            _ => unreachable!(),
        }
        assert!(prepare(&cmd).is_err());
    }
}
