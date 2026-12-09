//! Observe the actual Core order-event publication, not enqueue success.
//! The handler stays on the Nautilus thread. It never owns Core or changes
//! order state. A witness is restricted to one event and its original bus.

use std::{cell::RefCell, rc::{Rc, Weak}};

use anyhow::{Result, ensure};
use nautilus_common::msgbus::{self, MStr, MessageBus, Pattern, TypedHandler};
use nautilus_model::events::{OrderEventAny, OrderFilled};
use nautilus_common::cache::Cache;
use nautilus_model::{enums::OmsType, orders::Order};

/// Core assigns the strategy position for an opening fill. All other
/// fields (including UUID, economic data and time) must remain exact.
pub(super) fn same_applied_event(expected: &OrderEventAny, actual: &OrderEventAny) -> bool {
    match (expected, actual) {
        (OrderEventAny::Filled(expected), OrderEventAny::Filled(actual)) => {
            if actual.position_id.is_none() { return false; }
            let mut normalized = actual.clone();
            if expected.position_id.is_none() {
                normalized.position_id = None;
            }
            expected == &normalized
        }
        _ => expected == actual,
    }
}

/// Validate the actual Core order and position histories for a fill. A
/// published event alone is insufficient, even when its UUID matches.
pub(super) fn verify_fill_history(cache: &Cache, expected: &OrderFilled) -> Result<()> {
    use anyhow::Context;
    let order = cache.order(&expected.client_order_id).context("Missing applied CTP fill order")?;
    let id = cache.position_id(&expected.client_order_id).context("Missing CTP fill position index")?;
    let position = cache.position(id).context("Missing applied CTP fill position")?;
    let same = |actual: &OrderFilled| same_applied_event(
        &OrderEventAny::Filled(expected.clone()), &OrderEventAny::Filled(actual.clone()));
    ensure!(order.trader_id() == expected.trader_id && order.strategy_id() == expected.strategy_id
        && order.instrument_id() == expected.instrument_id && order.account_id() == Some(expected.account_id)
        && order.venue_order_id() == Some(expected.venue_order_id)
        && cache.venue_order_id(&expected.client_order_id) == Some(&expected.venue_order_id)
        && cache.client_order_id(&expected.venue_order_id) == Some(&expected.client_order_id)
        && position.id == *id && position.account_id == expected.account_id
        && position.instrument_id == expected.instrument_id && position.strategy_id == expected.strategy_id
        && position.trader_id == expected.trader_id && cache.oms_type(id) == Some(OmsType::Hedging)
        && order.events().iter().filter(|event| matches!(event, OrderEventAny::Filled(fill)
            if fill.position_id == Some(*id) && same(fill))).count() == 1
        && position.events.iter().filter(|fill| fill.position_id == Some(*id) && same(fill)).count() == 1,
        "CTP fill has no matching Core order and position application receipt");
    Ok(())
}
use tokio::sync::oneshot;

pub(super) struct OrderApplication {
    bus: Weak<RefCell<MessageBus>>,
    pattern: MStr<Pattern>,
    handler: TypedHandler<OrderEventAny>,
    receiver: oneshot::Receiver<()>,
}

impl OrderApplication {
    pub(super) fn watch(expected: &OrderEventAny) -> Self {
        let bus = msgbus::get_message_bus();
        let pattern = MStr::<Pattern>::from("events.order.*");
        let expected = expected.clone();
        let (sender, receiver) = oneshot::channel();
        let sender = RefCell::new(Some(sender));
        let handler = TypedHandler::from(move |event: &OrderEventAny| {
            // The event UUID is also checked by the caller against actual
            // Cache history; publication alone is not a durable receipt.
            if same_applied_event(&expected, event)
                && let Some(sender) = sender.borrow_mut().take()
            {
                let _ = sender.send(());
            }
        });
        msgbus::subscribe_order_events(pattern, handler.clone(), None);
        Self { bus: Rc::downgrade(&bus), pattern, handler, receiver }
    }

    /// A synchronous dispatch must already have applied and published.
    /// Never wait while holding a Core borrow or confuse enqueue with apply.
    pub(super) fn ensure_published(&mut self) -> Result<()> {
        ensure!(self.bus.upgrade().is_some_and(|bus| Rc::ptr_eq(&bus, &msgbus::get_message_bus())),
            "CTP Core message bus changed during order application");
        ensure!(self.receiver.try_recv().is_ok(), "CTP order event was not published by Core");
        Ok(())
    }

    /// Await the actual publication on the host thread. The caller supplies
    /// a bounded deadline; a timeout is uncertainty, never order rejection.
    pub(super) async fn wait(&mut self) -> Result<()> {
        (&mut self.receiver).await?;
        ensure!(self.bus.upgrade().is_some_and(|bus| Rc::ptr_eq(&bus, &msgbus::get_message_bus())),
            "CTP Core message bus changed during order application");
        Ok(())
    }
}

impl Drop for OrderApplication {
    fn drop(&mut self) {
        // The public unsubscribe API is thread-local. Never unregister
        // another bus's handler if a host replaced the bus.
        if self.bus.upgrade().is_some_and(|bus| Rc::ptr_eq(&bus, &msgbus::get_message_bus())) {
            msgbus::unsubscribe_order_events(self.pattern, &self.handler);
        }
    }
}
