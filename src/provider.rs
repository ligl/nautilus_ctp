//! Native CTP futures instrument discovery, independent of MD and execution sessions.
use std::{cell::RefCell, collections::{HashMap, HashSet}, rc::Rc, time::Duration};

use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use nautilus_common::{
    clock::Clock,
    providers::{InstrumentProvider, InstrumentStore},
};
use nautilus_core::UnixNanos;
use nautilus_model::{
    identifiers::InstrumentId,
    instruments::{FuturesContract, InstrumentAny},
    types::{Currency, Quantity},
};
use rust_decimal::Decimal;

use crate::{
    common::{enums::{CtpExchange, future_id, split_future_id}, parse::{CtpInstrument, CtpOrderQuantityLimits, parse_future}},
    config::CtpTraderConfig,
    ctp_api::{InstrumentDefinition, NativeFrontSlot, discover_instruments, query_instruments},
};

/// Loads supported futures definitions through a temporary, read-only Trader
/// query session. The host owns the Core Cache and publication of definitions.
/// No persistent native connection, execution account or market subscription
/// is owned by this provider.
pub struct CtpInstrumentProvider {
    query: CtpTraderConfig,
    timeout: Duration,
    clock: Rc<RefCell<dyn Clock>>,
    slot: NativeFrontSlot,
    store: InstrumentStore,
}

impl CtpInstrumentProvider {
    /// Construct a provider without loading a library or connecting to a front.
    /// Timeout applies to login and each query, including full discovery.
    /// Full discovery can require tens of seconds; choose a suitable timeout.
    pub fn new(
        query: CtpTraderConfig,
        timeout: Duration,
        clock: Rc<RefCell<dyn Clock>>,
    ) -> Result<Self> {
        query.front.single_address()?;
        ensure!(!timeout.is_zero(), "CTP instrument query timeout must be positive");
        Ok(Self {
            query,
            timeout,
            clock,
            slot: NativeFrontSlot::default(),
            store: InstrumentStore::new(),
        })
    }

    /// A cancelled loading future may have started asynchronous SDK release.
    /// Await confirmed cleanup with the existing bounded native release budget.
    /// Timeout never forcibly releases the resource slot.
    pub async fn wait_idle(&self) -> Result<()> {
        self.slot.wait_idle(Duration::from_secs(2)).await
    }
}

fn validate_ids(ids: &[InstrumentId]) -> Result<()> {
    let mut unique = HashSet::with_capacity(ids.len());
    for id in ids {
        split_future_id(id)?;
        ensure!(unique.insert(*id), "Duplicate CTP instrument query ID {id}");
    }
    Ok(())
}

fn reject_filters(filters: Option<&HashMap<String, String>>) -> Result<()> {
    ensure!(filters.is_none_or(HashMap::is_empty), "CTP instrument query filters are not supported");
    Ok(())
}

pub(crate) fn checked_batch(
    ids: &[InstrumentId],
    rows: Vec<InstrumentDefinition>,
    timestamp: UnixNanos,
) -> Result<Vec<InstrumentAny>> {
    ensure!(rows.len() == ids.len(), "Incomplete CTP instrument query");
    ids.iter().copied().zip(rows).map(|(id, row)| {
        let product_class = char::from(row.product_class as u8).to_string();
        let mut instrument = parse_future(CtpInstrument {
            instrument_id: &row.instrument_id,
            exchange_id: row.exchange.as_str(),
            product_id: &row.product_id,
            product_class: &product_class,
            delivery_year: row.delivery_year,
            delivery_month: row.delivery_month,
            open_date: &row.open_date,
            expire_date: &row.expire_date,
            volume_multiple: row.volume_multiple,
            price_tick: row.price_tick.context("invalid CTP PriceTick")?,
        }, timestamp, timestamp)?;
        row.quantity_limits.apply_to(&mut instrument)?;
        ensure!(instrument.id == id, "CTP instrument definition differs from {id}");
        validate_definition(id, &instrument)?;
        Ok(InstrumentAny::from(instrument))
    }).collect()
}

fn complete_discovery(rows: Vec<InstrumentDefinition>, timestamp: UnixNanos) -> Result<InstrumentStore> {
    ensure!(!rows.is_empty(), "CTP instrument discovery returned no supported futures");
    let ids: Vec<_> = rows.iter().map(|row| {
        future_id(row.exchange, &row.product_id, row.delivery_year, row.delivery_month)
    }).collect::<Result<_>>()?;
    validate_ids(&ids)?;
    let instruments = checked_batch(&ids, rows, timestamp)?;
    let mut store = InstrumentStore::new();
    store.add_bulk(instruments);
    store.set_initialized();
    Ok(store)
}

#[async_trait(?Send)]
impl InstrumentProvider for CtpInstrumentProvider {
    fn store(&self) -> &InstrumentStore {
        &self.store
    }

    fn store_mut(&mut self) -> &mut InstrumentStore {
        &mut self.store
    }

    async fn load_all(&mut self, filters: Option<&HashMap<String, String>>) -> Result<()> {
        reject_filters(filters)?;
        self.wait_idle().await?;
        let rows = discover_instruments(&self.query, self.timeout, &self.slot).await?;
        let timestamp = self.clock.try_borrow().context("CTP provider clock unavailable")?.timestamp_ns();
        // Successful discovery replaces the previous complete snapshot.
        // Failure or cancellation never mutates the previous Store.
        self.store = complete_discovery(rows, timestamp)?;
        Ok(())
    }

    async fn load_ids(&mut self, ids: &[InstrumentId],
                      filters: Option<&HashMap<String, String>>) -> Result<()> {
        reject_filters(filters)?;
        validate_ids(ids)?;
        if ids.is_empty() {
            return Ok(());
        }
        self.wait_idle().await?;
        // query_instruments completes every requested query and confirms
        // native Release before yielding the rows. No partial Store mutation.
        let rows = query_instruments(&self.query, ids, self.timeout, &self.slot).await?;
        let timestamp = self.clock.try_borrow().context("CTP provider clock unavailable")?.timestamp_ns();
        let instruments = checked_batch(ids, rows, timestamp)?;
        self.store.add_bulk(instruments);
        // A targeted batch is not proof of complete venue initialization.
        Ok(())
    }

    async fn load(&mut self, id: &InstrumentId,
                  filters: Option<&HashMap<String, String>>) -> Result<()> {
        self.load_ids(std::slice::from_ref(id), filters).await
    }
}

pub(crate) fn validate_definition(id: InstrumentId, instrument: &FuturesContract) -> Result<()> {
    ensure!(
        instrument.id == id,
        "CTP instrument identity mismatch for {id}"
    );
    let (contract, market) = split_future_id(&id)?;
    let raw = instrument.raw_symbol.as_str();
    let expected = if market == CtpExchange::Czce {
        let (product, yymm) = contract.split_at(contract.len() - 4);
        format!("{product}{}", &yymm[1..])
    } else { contract.to_owned() };
    ensure!(raw == expected, "CTP raw symbol mismatch for {id}");
    ensure!(
        instrument.exchange.as_ref().is_some_and(|exchange| exchange.as_str() == market.mic())
            && instrument.currency == Currency::CNY(),
        "Invalid CTP instrument exchange or currency for {id}"
    );
    ensure!(
        instrument.price_increment.as_decimal() > Decimal::ZERO
            && instrument.price_precision == instrument.price_increment.precision
            && instrument.size_precision == 0
            && instrument.size_increment == Quantity::from(1)
            && instrument.lot_size == Quantity::from(1)
            && instrument.multiplier.as_decimal() > Decimal::ZERO
            && instrument.multiplier.as_decimal().fract().is_zero()
            && instrument.tick_scheme.is_none()
            && instrument.activation_ns <= instrument.expiration_ns,
        "Invalid CTP futures metadata for {id}"
    );
    for quantity in [instrument.min_quantity, instrument.max_quantity].into_iter().flatten() {
        ensure!(quantity.as_decimal() > Decimal::ZERO && quantity.as_decimal().fract().is_zero(),
            "Invalid CTP instrument quantity bounds for {id}");
    }
    ensure!(!matches!((instrument.min_quantity, instrument.max_quantity),
        (Some(min), Some(max)) if min > max), "Inconsistent CTP instrument quantity bounds for {id}");
    // A host may supply other metadata or stricter bounds. Validate only
    // the shape of CTP's own evidence; absent observations stay absent.
    let _ = CtpOrderQuantityLimits::from_contract(instrument)?;
    Ok(())
}

pub(crate) fn cached_future(id: InstrumentId, instrument: &InstrumentAny) -> Result<FuturesContract> {
    let InstrumentAny::FuturesContract(future) = instrument else {
        anyhow::bail!("CTP cached instrument is not a futures contract: {id}");
    };
    validate_definition(id, future)?;
    Ok(future.clone())
}

/// FuturesContract equality is identity-based; compare the market facts instead.
pub(crate) fn same_market_definition(a: &FuturesContract, b: &FuturesContract) -> bool {
    a.id == b.id
        && a.raw_symbol == b.raw_symbol
        && a.exchange == b.exchange
        && a.asset_class == b.asset_class
        && a.underlying == b.underlying
        && a.currency == b.currency
        && a.price_precision == b.price_precision
        && a.price_increment == b.price_increment
        && a.size_precision == b.size_precision
        && a.size_increment == b.size_increment
        && a.lot_size == b.lot_size
        && a.min_quantity == b.min_quantity
        && a.max_quantity == b.max_quantity
        && matches!((CtpOrderQuantityLimits::from_contract(a), CtpOrderQuantityLimits::from_contract(b)),
            (Ok(left), Ok(right)) if left == right)
        && a.multiplier == b.multiplier
        && a.tick_scheme == b.tick_scheme
        && a.activation_ns == b.activation_ns
        && a.expiration_ns == b.expiration_ns
}


#[cfg(test)]
mod tests {
    use super::*;
    use nautilus_common::clock::VirtualClock;
    use crate::config::{CtpFrontConfig, CtpCredentials};

    fn provider() -> CtpInstrumentProvider {
        CtpInstrumentProvider::new(CtpTraderConfig {
            front: CtpFrontConfig {
                library: "must-not-load-sdk".into(),
                addresses: vec!["tcp://127.0.0.1:1".into()],
                production_mode: false,
            },
            credentials: CtpCredentials {
                broker_id: "test".into(), user_id: "test".into(), password: "test".into(),
            },
            authentication: None,
        }, Duration::from_secs(1), Rc::new(RefCell::new(VirtualClock::new()))).unwrap()
    }

    fn row(symbol: &str) -> InstrumentDefinition {
        InstrumentDefinition {
            instrument_id: symbol.into(),
            exchange: CtpExchange::Shfe,
            product_id: symbol.trim_end_matches(|c: char| c.is_ascii_digit()).into(),
            product_class: b'1' as i8,
            delivery_year: 2027,
            delivery_month: 1,
            open_date: "20260116".into(),
            expire_date: "20270115".into(),
            volume_multiple: 10,
            price_tick: Some(Decimal::ONE),
            quantity_limits: CtpOrderQuantityLimits::default(),
        }
    }

    #[test]
    fn batch_validation_is_complete_and_identity_checked() {
        let ids = ["rb2701-XSGE.CTP".parse().unwrap(), "hc2701-XSGE.CTP".parse().unwrap()];
        let mut provider = provider();
        let batch = checked_batch(&ids, vec![row("rb2701"), row("hc2701")], 10.into()).unwrap();
        provider.store_mut().add_bulk(batch);
        assert_eq!(provider.store().count(), 2);
        assert!(!provider.store().is_initialized());
        assert!(checked_batch(&ids, vec![row("rb2701")], 11.into()).is_err());
        assert!(checked_batch(&ids, vec![row("hc2701"), row("rb2701")], 11.into()).is_err());
        let mut invalid = row("hc2701");
        invalid.price_tick = None;
        assert!(checked_batch(&ids, vec![row("rb2701"), invalid], 11.into()).is_err());
        assert_eq!(provider.store().count(), 2);
    }

    #[test]
    fn native_quantity_limits_are_published_and_compared_as_market_facts() {
        let id = "rb2701-XSGE.CTP".parse().unwrap();
        let mut native = row("rb2701");
        native.quantity_limits = CtpOrderQuantityLimits {
            min_limit_order_volume: Some(2), max_limit_order_volume: Some(100),
            min_market_order_volume: Some(2), max_market_order_volume: Some(100),
        };
        let batch = checked_batch(&[id], vec![native], 10.into()).unwrap();
        let bounded = cached_future(id, &batch[0]).unwrap();
        assert_eq!(bounded.min_quantity, Some(Quantity::from(1)));
        assert_eq!(bounded.max_quantity, None);
        assert_eq!(CtpOrderQuantityLimits::from_contract(&bounded).unwrap(), Some(CtpOrderQuantityLimits {
            min_limit_order_volume: Some(2), max_limit_order_volume: Some(100),
            min_market_order_volume: Some(2), max_market_order_volume: Some(100),
        }));
        let mut changed = bounded.clone();
        changed.max_quantity = Some(Quantity::from(101));
        assert!(!same_market_definition(&bounded, &changed));
        changed = bounded.clone();
        changed.info = None;
        assert!(!same_market_definition(&bounded, &changed));
        assert!(same_market_definition(&bounded, &bounded));
    }

    #[test]
    fn full_discovery_requires_nonempty_unique_valid_futures() {
        let store = complete_discovery(vec![row("rb2701"), row("hc2701")], 10.into()).unwrap();
        assert!(store.is_initialized());
        assert_eq!(store.count(), 2);
        assert!(complete_discovery(vec![], 10.into()).is_err());
        assert!(complete_discovery(vec![row("rb2701"), row("rb2701")], 10.into()).is_err());
        let mut invalid = row("hc2701");
        invalid.product_class = b'?' as i8;
        assert!(complete_discovery(vec![row("rb2701"), invalid], 10.into()).is_err());
    }

    #[tokio::test]
    async fn rejects_unsupported_operations_without_native_io() {
        let mut provider = provider();
        let id = "rb2701-XSGE.CTP".parse().unwrap();
        provider.load_ids(&[], None).await.unwrap();
        assert!(provider.load_ids(&[id, id], None).await.unwrap_err().to_string().contains("Duplicate"));
        let filters = HashMap::from([("product".into(), "rb".into())]);
        assert!(provider.load(&id, Some(&filters)).await.unwrap_err().to_string().contains("filters"));
        assert!(provider.load_all(Some(&filters)).await.unwrap_err().to_string().contains("filters"));
        assert!(provider.store().is_empty());
        assert!(!provider.store().is_initialized());
        provider.wait_idle().await.unwrap();
    }
}
