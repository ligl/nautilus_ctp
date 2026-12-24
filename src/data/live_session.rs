//! Native MD connection rounds, recovery, subscription adoption and close deadlines.

use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use anyhow::{Context, Result};
use nautilus_common::live::dst::time;
use nautilus_core::{UnixNanos, time::get_atomic_clock_realtime};
use nautilus_model::{identifiers::{ClientId, InstrumentId}, instruments::FuturesContract};
use tokio::sync::watch;

use crate::{
    common::{
        enums::split_future_id,
        reconnect::{FrontSelection, FrontStatus, front_backoff, reset_md_backoff_after_session},
    },
    config::CtpDataClientConfig,
    ctp_api::{MdEvent, MdRecoveryAction, MdSession, NativeFrontSlot},
};

use super::{
    projection::{InstrumentData, MarketCalendar},
    publication::DataPublisher,
    subscriptions::SubscriptionSet,
};

// Bound recovery's wait for the actual dispatcher acknowledgement.
const DISPATCHER_RECOVERY_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Try each eligible endpoint at most once. Only evidence of a front
/// failure advances the cursor. Local/unknown failures return to the caller
/// with the cursor unchanged; fatal failures stop the entire recovery.
pub(super) async fn try_md_fronts<T, F: Future<Output = Result<T>>>(
    fronts: &mut FrontSelection,
    mut attempt: impl FnMut(usize) -> F,
    classify: impl Fn(&anyhow::Error) -> MdRecoveryAction,
) -> Result<T> {
    for remaining in (1..=fronts.count()).rev() {
        match attempt(fronts.index()).await {
            Ok(session) => return Ok(session),
            Err(error) => {
                if classify(&error) != MdRecoveryAction::TryNextFront {
                    return Err(error);
                }
                fronts.advance();
                if remaining == 1 {
                    return Err(error);
                }
            }
        }
    }
    unreachable!("validated nonempty front selection")
}

pub(super) async fn connect_md_round(
    fronts: &mut FrontSelection,
    config: &CtpDataClientConfig,
    native_slot: &NativeFrontSlot,
    client_id: ClientId,
) -> Result<MdSession> {
    try_md_fronts(fronts, |index| async move {
        let started = std::time::Instant::now();
        log::info!("CTP MD front attempt for {client_id}: front_index={index}");
        let result = MdSession::connect(
            &config.front, &config.front.addresses[index], &config.credentials,
            config.connect_timeout, native_slot,
        ).await;
        let elapsed_ms = started.elapsed().as_millis();
        match result {
            Ok((session, timing)) => {
                log::info!("CTP MD login confirmed for {client_id}: front_index={index} bootstrap_ms={elapsed_ms} front_wait_ms={} login_wait_ms={}",
                    timing.front_wait.as_millis(), timing.login_wait.as_millis());
                Ok(session)
            }
            Err(error) => {
                log::warn!("CTP MD connection failed for {client_id}: front_index={index} attempt_ms={elapsed_ms} action={:?}: {error:#}", MdRecoveryAction::for_error(&error));
                Err(error)
            }
        }
    }, MdRecoveryAction::for_error).await
}

#[expect(clippy::too_many_arguments)]
pub(super) async fn run_md(
    mut session: MdSession,
    mut fronts: FrontSelection,
    mut requests: watch::Receiver<Option<SubscriptionSet>>,
    definitions: BTreeMap<InstrumentId, FuturesContract>,
    config: &CtpDataClientConfig,
    native_slot: &NativeFrontSlot,
    connected: &AtomicBool,
    mut publisher: DataPublisher,
    status: &mut FrontStatus,
    shutdown_ack: watch::Sender<bool>,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    let mut backoff = front_backoff()?;
    let calendar = &config.calendar;
    let client_id = status.client_id();
    let mut markets = BTreeMap::new();
    for instrument in definitions.into_values() {
        let exchange = split_future_id(&instrument.id)?.1;
        let exchange_calendar = calendar.exchange(exchange).context("Missing CTP exchange calendar")?;
        let symbol = instrument.raw_symbol.to_string();
        let mut market = InstrumentData::new(instrument, MarketCalendar::Borrowed(exchange_calendar));
        market.recording = publisher.recording.clone();
        markets.insert(symbol, market);
    }
    tokio::pin!(shutdown);
    loop {
        status.update(true);
        publisher.record_socket(true);
        // Reset only after a stable logged-in interval, including idle markets.
        // A subscription ACK alone cannot establish durable recovery.
        let session_started = std::time::Instant::now();
        let result = tokio::select! {
            biased;
            _ = &mut shutdown => Ok(()),
            result = run_md_session(
                &mut session, &mut requests, &mut markets,
                &mut publisher, &shutdown_ack,
            ) => result,
        };
        let session_ended = std::time::Instant::now();
        let session_uptime = session_ended.duration_since(session_started);
        connected.store(false, Ordering::Release);
        status.update(false);
        publisher.record_socket(false);
        for market in markets.values_mut() {
            market.disconnected();
        }
        let release_started = std::time::Instant::now();
        let release = session.close().await;
        let release_ms = release_started.elapsed().as_millis();
        let uptime_ms = session_uptime.as_millis();
        match &release {
            Ok(()) => log::info!("CTP MD session released for {client_id}: front_index={} uptime_ms={uptime_ms} release_ms={release_ms}", fronts.index()),
            Err(error) => log::error!("CTP MD session release failed for {client_id}: front_index={} uptime_ms={uptime_ms} release_ms={release_ms}: {error:#}", fronts.index()),
        }
        release?;
        if requests.borrow().is_none() {
            return Ok(());
        }
        let Err(error) = result else { return Ok(()) };
        let action = MdRecoveryAction::for_error(&error);
        log::warn!("CTP MD session lost for {client_id}: front_index={} uptime_ms={uptime_ms} action={action:?}: {error:#}", fronts.index());
        // At least one maximum-backoff interval without a detected session
        // failure is required before clearing accumulated reconnect pacing.
        reset_md_backoff_after_session(&mut backoff, session_uptime);
        if action == MdRecoveryAction::TryNextFront {
            fronts.advance();
        }
        // A new native generation must not overtake an unmarked tail from
        // the previous one. A stalled dispatcher is not a recoverable feed
        // until the FIFO boundary has actually been observed.
        tokio::select! {
            biased;
            _ = &mut shutdown => return Ok(()),
            result = time::timeout(DISPATCHER_RECOVERY_DRAIN_TIMEOUT, publisher.drain()) => {
                result.context("CTP dispatcher recovery drain timed out")??;
            }
        }
        if action == MdRecoveryAction::Stop {
            return Err(error);
        }
        loop {
            let delay = backoff.next_duration();
            log::info!("CTP MD reconnect backoff for {client_id}: front_index={} delay_ms={}", fronts.index(), delay.as_millis());
            tokio::select! {
                biased;
                _ = &mut shutdown => return Ok(()),
                _ = time::sleep(delay) => {}
            }
            if requests.borrow().is_none() {
                return Ok(());
            }
            let attempt = tokio::select! {
                biased;
                _ = &mut shutdown => {
                    log::info!("CTP MD reconnect cancelled for {client_id}");
                    return Ok(());
                },
                result = connect_md_round(&mut fronts, config, native_slot, client_id) => result,
            };
            match attempt {
                Ok(new_session) => {
                    session = new_session;
                    connected.store(true, Ordering::Release);
                    log::info!("CTP MD login recovered for {client_id}: front_index={} recovery_ms={}", fronts.index(), session_ended.elapsed().as_millis());
                    break;
                }
                Err(error) => {
                    let action = MdRecoveryAction::for_error(&error);
                    if action == MdRecoveryAction::Stop {
                        return Err(error);
                    }
                    log::warn!("CTP MD reconnect failed for {client_id} ({action:?}): {error:#}");
                }
            }
        }
    }
}

// Keep only the earliest deadline and its owner, not a second timer queue.
// If that owner retires or postpones its deadline, rescan the authoritative
// series. Ordinary ticks on other instruments inspect just their own series.
fn earliest_bar_deadline(
    markets: &BTreeMap<String, InstrumentData<'_>>,
) -> Option<(u64, InstrumentId)> {
    markets.values()
        .filter_map(|market| market.next_deadline().map(|at| (at, market.instrument.id)))
        .min_by_key(|(at, _)| *at)
}

pub(super) fn update_bar_deadline(
    current: Option<(u64, InstrumentId)>,
    instrument: InstrumentId,
    next: Option<u64>,
    recompute: impl FnOnce() -> Option<(u64, InstrumentId)>,
) -> Option<(u64, InstrumentId)> {
    match current {
        Some((at, owner)) if owner == instrument => {
            match next {
                Some(next) if next <= at => Some((next, instrument)),
                _ => recompute(),
            }
        }
        Some((at, _)) if next.is_none_or(|next| next >= at) => current,
        _ => next.map(|at| (at, instrument)),
    }
}

async fn run_md_session(
    session: &mut MdSession,
    requests: &mut watch::Receiver<Option<SubscriptionSet>>,
    markets: &mut BTreeMap<String, InstrumentData<'_>>,
    publisher: &mut DataPublisher,
    shutdown_ack: &watch::Sender<bool>,
) -> Result<()> {
    // MdSession owns the one in-flight native subscription and its reply.
    let mut configure = true;
    let mut closing = false;
    // Freeze the eligible deadline horizon together with the FIFO prefix.
    let mut bar_barrier: Option<(UnixNanos, usize)> = None;
    let mut bar_deadline = None;
    loop {
        session.ensure_valid()?;
        if configure {
            let desired = requests.borrow_and_update();
            closing = desired.is_none();
            let adopted_at = std::time::Instant::now();
            for (symbol, market) in markets.iter_mut() {
                market.configure(
                    desired.as_ref()
                        .and_then(|desired| desired.get(&market.instrument.id))
                        .cloned()
                        .unwrap_or_default(),
                    adopted_at,
                );
                if let Some(instance) = market.desired.native_instance {
                    session.subscribe(symbol, instance)?;
                } else {
                    session.unsubscribe(symbol)?;
                }
            }
            bar_deadline = earliest_bar_deadline(markets);
            configure = false;
        }
        if closing && session.is_unsubscribed() {
            shutdown_ack.send_replace(true);
            return Ok(());
        }

        let bar_at = bar_deadline.map(|(at, _)| at);
        tokio::select! {
            biased;
            changed = requests.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
                configure = true;
            }
            () = async {
                if bar_barrier.is_some() {
                    return;
                }
                match bar_at {
                    Some(at) => {
                        let now = get_atomic_clock_realtime().get_time_ns().as_u64();
                        if at > now {
                            time::sleep(Duration::from_nanos(at - now)).await;
                        }
                    }
                    None => std::future::pending().await,
                }
            }, if bar_barrier.is_none_or(|(_, remaining)| remaining == 0) => {
                // Count the bounded FIFO prefix, including reserved callback
                // copies. New callbacks cannot indefinitely extend the prefix.
                let Some((cutoff, _)) = bar_barrier.take() else {
                    let cutoff = get_atomic_clock_realtime().get_time_ns();
                    bar_barrier = Some((cutoff, session.outstanding_callbacks()));
                    continue;
                };
                session.ensure_valid()?;
                let now = get_atomic_clock_realtime().get_time_ns();
                for market in markets.values_mut() {
                    if !market.close_due(cutoff, now, |data| publisher.publish(data))? {
                        return Ok(());
                    }
                }
                bar_deadline = earliest_bar_deadline(markets);
            }
            event = session.next_callback() => {
                let event = event?;
                if let Some((_, remaining)) = bar_barrier.as_mut() {
                    *remaining = remaining.saturating_sub(1);
                }
                let changed = match event {
                    Some(MdEvent::SubscriptionAck { subscribe, error_id, symbol }) => {
                        let market = markets.get_mut(&symbol).context("CTP MD acknowledgement for unknown instrument")?;
                        if !subscribe || error_id != 0 {
                            market.interrupt_streams();
                        }
                        if error_id == 0 {
                            log::info!("CTP MD subscription confirmed for {}: {subscribe}", market.instrument.id);
                        } else {
                            log::warn!("CTP MD subscription rejected for {}: {error_id}", market.instrument.id);
                        }
                        Some((market.instrument.id, market.next_deadline()))
                    }
                    Some(MdEvent::Quote(raw)) => {
                        if let Some(market) = markets.get_mut(raw.sdk_instrument_id.as_str())
                            && market.desired.requires_market_data()
                        {
                            if !market.process(raw, publisher)? {
                                return Ok(());
                            }
                            Some((market.instrument.id, market.next_deadline()))
                        } else {
                            None
                        }
                    }
                    None => None,
                };
                if let Some((instrument, next)) = changed {
                    bar_deadline = update_bar_deadline(bar_deadline, instrument, next,
                        || earliest_bar_deadline(markets));
                }
            },
        }
    }
}
