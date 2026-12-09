//! Observe the actual Core order-event publication, not enqueue success.
//! The handler stays on the Nautilus thread. It never owns Core or changes
//! order state. A witness is restricted to one event and its original bus.

use std::{cell::RefCell, rc::{Rc, Weak}};

use anyhow::{Result, ensure};
use nautilus_common::msgbus::{self, MStr, MessageBus, Pattern, TypedHandler};
use nautilus_model::events::OrderEventAny;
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
            if event == &expected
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

    // This is the receipt channel for a future asynchronous dispatcher.
    // No retry, timeout policy, or interpretation of missing publication.
    #[cfg(test)]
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
