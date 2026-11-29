//! Minimal experiment-only persistence backing. Receives Core writes, never a Cache handle.
#![allow(unused_variables)]
use ahash::AHashMap;
use anyhow::{Result, ensure};
use bytes::Bytes;
use nautilus_common::{
    cache::{
        CacheConfig,
        database::{
            CacheDatabaseAdapter, CacheDatabaseFactory, CacheMap, register_loaded_currencies,
        },
    },
    signal::Signal,
};
use nautilus_core::{UUID4, UnixNanos};
use nautilus_model::{
    accounts::AccountAny,
    data::{Bar, CustomData, DataType, FundingRateUpdate, InstrumentClose, QuoteTick, TradeTick},
    events::{OrderEventAny, OrderSnapshot, position::snapshot::PositionSnapshot},
    identifiers::{
        AccountId, ActorId, ClientId, ClientOrderId, InstrumentId, PositionId, StrategyId, TradeId,
        TraderId, VenueOrderId,
    },
    instruments::{Instrument, InstrumentAny, SyntheticInstrument},
    orderbook::OrderBook,
    orders::{Order, OrderAny},
    position::Position,
    types::{Currency, Money},
};
use serde_json::{Value, json};
use std::{
    fmt, fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::Mutex,
};
use ustr::Ustr;
#[derive(Debug)]
pub(super) struct FileFactory {
    pub path: PathBuf,
    pub pause_after_fill: Option<(TradeId, PathBuf)>,
}
impl FileFactory {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            pause_after_fill: None,
        }
    }
}
struct FileDatabase {
    path: PathBuf,
    document: Mutex<Value>,
    pause_after_fill: Option<(TradeId, PathBuf)>,
}
impl fmt::Debug for FileDatabase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProbeFileDatabase")
    }
}
#[async_trait::async_trait]
impl CacheDatabaseFactory for FileFactory {
    async fn create(
        &self,
        trader_id: TraderId,
        instance_id: UUID4,
        config: CacheConfig,
    ) -> Result<Box<dyn CacheDatabaseAdapter>> {
        let document = if self.path.exists() {
            serde_json::from_slice(&fs::read(&self.path)?)?
        } else {
            json!({"schema":1,"trader_id":trader_id,"general":{},"currencies":{},"instruments":{},"instrument_closes":{},"synthetics":{},"accounts":{},"orders":{},"positions":{},"index_position":{},"index_client":{},"index_venue":{},"order_snapshots":{},"position_snapshots":{},"calls":[]})
        };
        ensure!(
            document["schema"] == 1 && document["trader_id"] == json!(trader_id),
            "Invalid schema or trader binding"
        );
        Ok(Box::new(FileDatabase {
            path: self.path.clone(),
            document: Mutex::new(document),
            pause_after_fill: self.pause_after_fill.clone(),
        }))
    }
}
impl FileDatabase {
    fn persist(&self, doc: &Value) -> Result<()> {
        let pending = self.path.with_extension("pending");
        let mut f = fs::File::options()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&pending)?;
        f.write_all(&serde_json::to_vec_pretty(doc)?)?;
        f.sync_all()?;
        fs::rename(pending, &self.path)?;
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    }
    fn note(&self, method: &str) -> Result<()> {
        let mut doc = self.document.lock().unwrap();
        doc["calls"].as_array_mut().unwrap().push(json!(method));
        self.persist(&doc)
    }
    fn put(&self, space: &str, key: String, value: Value) -> Result<()> {
        let mut doc = self.document.lock().unwrap();
        doc[space][key] = value;
        doc["calls"]
            .as_array_mut()
            .unwrap()
            .push(json!(format!("put:{space}")));
        self.persist(&doc)
    }
    fn append_order(&self, event: &OrderEventAny) -> Result<()> {
        let mut doc = self.document.lock().unwrap();
        let key = event.client_order_id().to_string();
        let events = doc["orders"][key]
            .as_array_mut()
            .ok_or_else(|| anyhow::anyhow!("Order initialization missing before event"))?;
        events.push(json!(event));
        doc["calls"]
            .as_array_mut()
            .unwrap()
            .push(json!("update_order"));
        self.persist(&doc)?;
        if let (Some((target, ready)), OrderEventAny::Filled(fill)) =
            (&self.pause_after_fill, event)
            && fill.trade_id == *target
        {
            let pending = ready.with_extension("pending");
            fs::write(&pending, b"order fill persisted")?;
            fs::rename(pending, ready)?;
            loop {
                std::thread::park();
            }
        }
        Ok(())
    }
    fn map(&self) -> Result<CacheMap> {
        let doc = self.document.lock().unwrap().clone();
        let mut map = CacheMap::default();
        map.currencies = serde_json::from_value(doc["currencies"].clone())?;
        register_loaded_currencies(&mut map.currencies)?;
        map.instruments = serde_json::from_value(doc["instruments"].clone())?;
        map.instrument_closes = serde_json::from_value(doc["instrument_closes"].clone())?;
        map.accounts = serde_json::from_value(doc["accounts"].clone())?;
        map.positions = serde_json::from_value(doc["positions"].clone())?;
        for (id, events) in doc["orders"].as_object().unwrap() {
            let order = OrderAny::from_events(serde_json::from_value(events.clone())?)?;
            ensure!(
                order.client_order_id().as_str() == id,
                "Order identity mismatch"
            );
            map.orders.insert(order.client_order_id(), order);
        }
        Ok(map)
    }
}
#[async_trait::async_trait]
impl CacheDatabaseAdapter for FileDatabase {
    fn close(&mut self) -> anyhow::Result<()> {
        Ok(())
    }
    fn flush(&mut self) -> anyhow::Result<()> {
        self.note("UNSUPPORTED:flush")?;
        anyhow::bail!("Probe backing does not implement flush")
    }
    async fn load_all(&self) -> anyhow::Result<CacheMap> {
        self.note("load_all")?;
        self.map()
    }
    fn load(&self) -> anyhow::Result<AHashMap<String, Bytes>> {
        self.note("load_general")?;
        Ok(serde_json::from_value(
            self.document.lock().unwrap()["general"].clone(),
        )?)
    }
    async fn load_currencies(&self) -> anyhow::Result<AHashMap<Ustr, Currency>> {
        Ok(self.map()?.currencies)
    }
    async fn load_instruments(&self) -> anyhow::Result<AHashMap<InstrumentId, InstrumentAny>> {
        Ok(self.map()?.instruments)
    }
    async fn load_instrument_closes(
        &self,
    ) -> anyhow::Result<AHashMap<InstrumentId, InstrumentClose>> {
        Ok(self.map()?.instrument_closes)
    }
    async fn load_synthetics(&self) -> anyhow::Result<AHashMap<InstrumentId, SyntheticInstrument>> {
        Ok(self.map()?.synthetics)
    }
    async fn load_accounts(&self) -> anyhow::Result<AHashMap<AccountId, AccountAny>> {
        Ok(self.map()?.accounts)
    }
    async fn load_orders(&self) -> anyhow::Result<AHashMap<ClientOrderId, OrderAny>> {
        Ok(self.map()?.orders)
    }
    async fn load_positions(&self) -> anyhow::Result<AHashMap<PositionId, Position>> {
        Ok(self.map()?.positions)
    }
    fn load_index_order_position(&self) -> anyhow::Result<AHashMap<ClientOrderId, PositionId>> {
        self.note("load_index_order_position")?;
        Ok(serde_json::from_value(
            self.document.lock().unwrap()["index_position"].clone(),
        )?)
    }
    fn load_index_order_client(&self) -> anyhow::Result<AHashMap<ClientOrderId, ClientId>> {
        self.note("load_index_order_client")?;
        Ok(serde_json::from_value(
            self.document.lock().unwrap()["index_client"].clone(),
        )?)
    }
    async fn load_currency(&self, code: &Ustr) -> anyhow::Result<Option<Currency>> {
        Ok(self.map()?.currencies.remove(code))
    }
    async fn load_instrument(
        &self,
        instrument_id: &InstrumentId,
    ) -> anyhow::Result<Option<InstrumentAny>> {
        Ok(self.map()?.instruments.remove(instrument_id))
    }
    async fn load_synthetic(
        &self,
        instrument_id: &InstrumentId,
    ) -> anyhow::Result<Option<SyntheticInstrument>> {
        Ok(self.map()?.synthetics.remove(instrument_id))
    }
    async fn load_account(&self, account_id: &AccountId) -> anyhow::Result<Option<AccountAny>> {
        Ok(self.map()?.accounts.remove(account_id))
    }
    async fn load_order(
        &self,
        client_order_id: &ClientOrderId,
    ) -> anyhow::Result<Option<OrderAny>> {
        Ok(self.map()?.orders.remove(client_order_id))
    }
    async fn load_position(&self, position_id: &PositionId) -> anyhow::Result<Option<Position>> {
        Ok(self.map()?.positions.remove(position_id))
    }
    fn load_actor(&self, actor_id: &ActorId) -> anyhow::Result<AHashMap<String, Bytes>> {
        Ok(AHashMap::new())
    }
    fn load_strategy(&self, strategy_id: &StrategyId) -> anyhow::Result<AHashMap<String, Bytes>> {
        Ok(AHashMap::new())
    }
    fn load_signals(&self, name: &str) -> anyhow::Result<Vec<Signal>> {
        self.note("UNSUPPORTED:load_signals")?;
        anyhow::bail!("Probe backing does not implement load_signals")
    }
    fn load_custom_data(&self, data_type: &DataType) -> anyhow::Result<Vec<CustomData>> {
        self.note("UNSUPPORTED:load_custom_data")?;
        anyhow::bail!("Probe backing does not implement load_custom_data")
    }
    fn load_order_snapshot(
        &self,
        client_order_id: &ClientOrderId,
    ) -> anyhow::Result<Option<OrderSnapshot>> {
        self.note("UNSUPPORTED:load_order_snapshot")?;
        anyhow::bail!("Probe backing does not implement load_order_snapshot")
    }
    fn load_position_snapshot(
        &self,
        position_id: &PositionId,
    ) -> anyhow::Result<Option<PositionSnapshot>> {
        self.note("UNSUPPORTED:load_position_snapshot")?;
        anyhow::bail!("Probe backing does not implement load_position_snapshot")
    }
    fn load_quotes(&self, instrument_id: &InstrumentId) -> anyhow::Result<Vec<QuoteTick>> {
        self.note("UNSUPPORTED:load_quotes")?;
        anyhow::bail!("Probe backing does not implement load_quotes")
    }
    fn load_trades(&self, instrument_id: &InstrumentId) -> anyhow::Result<Vec<TradeTick>> {
        self.note("UNSUPPORTED:load_trades")?;
        anyhow::bail!("Probe backing does not implement load_trades")
    }
    fn load_funding_rates(
        &self,
        instrument_id: &InstrumentId,
    ) -> anyhow::Result<Vec<FundingRateUpdate>> {
        self.note("UNSUPPORTED:load_funding_rates")?;
        anyhow::bail!("Probe backing does not implement load_funding_rates")
    }
    fn load_bars(&self, instrument_id: &InstrumentId) -> anyhow::Result<Vec<Bar>> {
        self.note("UNSUPPORTED:load_bars")?;
        anyhow::bail!("Probe backing does not implement load_bars")
    }
    fn add(&self, key: String, value: Bytes) -> anyhow::Result<()> {
        self.put("general", key, json!(value))
    }
    fn add_currency(&self, currency: &Currency) -> anyhow::Result<()> {
        self.put("currencies", currency.code.to_string(), json!(currency))
    }
    fn add_instrument(&self, instrument: &InstrumentAny) -> anyhow::Result<()> {
        self.put(
            "instruments",
            instrument.id().to_string(),
            json!(instrument),
        )
    }
    fn add_instrument_close(&self, close: &InstrumentClose) -> anyhow::Result<()> {
        self.put(
            "instrument_closes",
            close.instrument_id.to_string(),
            json!(close),
        )
    }
    fn add_synthetic(&self, synthetic: &SyntheticInstrument) -> anyhow::Result<()> {
        self.note("UNSUPPORTED:add_synthetic")?;
        anyhow::bail!("Probe backing does not implement add_synthetic")
    }
    fn add_account(&self, account: &AccountAny) -> anyhow::Result<()> {
        self.put("accounts", account.id().to_string(), json!(account))
    }
    fn add_order(&self, order: &OrderAny, client_id: Option<ClientId>) -> anyhow::Result<()> {
        self.put(
            "orders",
            order.client_order_id().to_string(),
            json!(order.events()),
        )?;
        if let Some(id) = client_id {
            self.put(
                "index_client",
                order.client_order_id().to_string(),
                json!(id),
            )?;
        }
        Ok(())
    }
    fn add_order_snapshot(&self, snapshot: &OrderSnapshot) -> anyhow::Result<()> {
        self.note("UNSUPPORTED:add_order_snapshot")?;
        anyhow::bail!("Probe backing does not implement add_order_snapshot")
    }
    fn add_position(&self, position: &Position) -> anyhow::Result<()> {
        self.put("positions", position.id.to_string(), json!(position))
    }
    fn add_position_snapshot(&self, snapshot: &PositionSnapshot) -> anyhow::Result<()> {
        self.note("UNSUPPORTED:add_position_snapshot")?;
        anyhow::bail!("Probe backing does not implement add_position_snapshot")
    }
    fn add_order_book(&self, order_book: &OrderBook) -> anyhow::Result<()> {
        self.note("UNSUPPORTED:add_order_book")?;
        anyhow::bail!("Probe backing does not implement add_order_book")
    }
    fn add_signal(&self, signal: &Signal) -> anyhow::Result<()> {
        self.note("UNSUPPORTED:add_signal")?;
        anyhow::bail!("Probe backing does not implement add_signal")
    }
    fn add_custom_data(&self, data: &CustomData) -> anyhow::Result<()> {
        self.note("UNSUPPORTED:add_custom_data")?;
        anyhow::bail!("Probe backing does not implement add_custom_data")
    }
    fn add_quote(&self, quote: &QuoteTick) -> anyhow::Result<()> {
        self.note("UNSUPPORTED:add_quote")?;
        anyhow::bail!("Probe backing does not implement add_quote")
    }
    fn add_trade(&self, trade: &TradeTick) -> anyhow::Result<()> {
        self.note("UNSUPPORTED:add_trade")?;
        anyhow::bail!("Probe backing does not implement add_trade")
    }
    fn add_funding_rate(&self, funding_rate: &FundingRateUpdate) -> anyhow::Result<()> {
        self.note("UNSUPPORTED:add_funding_rate")?;
        anyhow::bail!("Probe backing does not implement add_funding_rate")
    }
    fn add_bar(&self, bar: &Bar) -> anyhow::Result<()> {
        self.note("UNSUPPORTED:add_bar")?;
        anyhow::bail!("Probe backing does not implement add_bar")
    }
    fn delete_actor(&self, actor_id: &ActorId) -> anyhow::Result<()> {
        self.note("UNSUPPORTED:delete_actor")?;
        anyhow::bail!("Probe backing does not implement delete_actor")
    }
    fn delete_strategy(&self, component_id: &StrategyId) -> anyhow::Result<()> {
        self.note("UNSUPPORTED:delete_strategy")?;
        anyhow::bail!("Probe backing does not implement delete_strategy")
    }
    fn delete_order(&self, client_order_id: &ClientOrderId) -> anyhow::Result<()> {
        self.note("UNSUPPORTED:delete_order")?;
        anyhow::bail!("Probe backing does not implement delete_order")
    }
    fn delete_position(&self, position_id: &PositionId) -> anyhow::Result<()> {
        self.note("UNSUPPORTED:delete_position")?;
        anyhow::bail!("Probe backing does not implement delete_position")
    }
    fn delete_account_event(&self, account_id: &AccountId, event_id: &str) -> anyhow::Result<()> {
        self.note("UNSUPPORTED:delete_account_event")?;
        anyhow::bail!("Probe backing does not implement delete_account_event")
    }
    fn index_venue_order_id(
        &self,
        client_order_id: ClientOrderId,
        venue_order_id: VenueOrderId,
    ) -> anyhow::Result<()> {
        self.put(
            "index_venue",
            client_order_id.to_string(),
            json!(venue_order_id),
        )
    }
    fn index_order_position(
        &self,
        client_order_id: ClientOrderId,
        position_id: PositionId,
    ) -> anyhow::Result<()> {
        self.put(
            "index_position",
            client_order_id.to_string(),
            json!(position_id),
        )
    }
    fn update_actor(
        &self,
        actor_id: &ActorId,
        state: &AHashMap<String, Bytes>,
    ) -> anyhow::Result<()> {
        self.note("UNSUPPORTED:index_order_clients")?;
        anyhow::bail!("Probe backing does not implement index_order_clients")
    }
    fn update_strategy(
        &self,
        strategy_id: &StrategyId,
        state: &AHashMap<String, Bytes>,
    ) -> anyhow::Result<()> {
        self.note("UNSUPPORTED:update_strategy")?;
        anyhow::bail!("Probe backing does not implement update_strategy")
    }
    fn update_account(&self, account: &AccountAny) -> anyhow::Result<()> {
        self.put("accounts", account.id().to_string(), json!(account))
    }
    fn update_order(&self, order_event: &OrderEventAny) -> anyhow::Result<()> {
        self.append_order(order_event)
    }
    fn update_position(&self, position: &Position) -> anyhow::Result<()> {
        self.put("positions", position.id.to_string(), json!(position))
    }
    fn snapshot_order_state(&self, order: &OrderAny) -> anyhow::Result<()> {
        self.put(
            "order_snapshots",
            order.client_order_id().to_string(),
            json!(order),
        )
    }
    fn snapshot_position_state(
        &self,
        position: &Position,
        ts_snapshot: UnixNanos,
        unrealized_pnl: Option<Money>,
    ) -> anyhow::Result<()> {
        self.put(
            "position_snapshots",
            position.id.to_string(),
            json!(position),
        )
    }
    fn heartbeat(&self, timestamp: UnixNanos) -> anyhow::Result<()> {
        self.note("heartbeat")
    }
    fn index_order_clients(&self, claims: &[(ClientOrderId, ClientId)]) -> Result<()> {
        for (order, client) in claims {
            self.put("index_client", order.to_string(), json!(client))?;
        }
        Ok(())
    }
}
