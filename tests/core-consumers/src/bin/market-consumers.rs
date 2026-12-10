//! Independent locked-Core consumer counterexamples; synthetic input, no SDK.
//! These tests establish consumer behavior, not CTP source fidelity.
use anyhow::{Context, Result, ensure};
use nautilus_common::{cache::Cache, clock::VirtualClock, msgbus::Handler};
use nautilus_core::UnixNanos;
use nautilus_data::aggregation::{
    BarAggregator, TickBarAggregator, TickImbalanceBarAggregator, ValueBarAggregator,
    VolumeBarAggregator,
};
use nautilus_data::engine::{DataEngine, book::BookUpdater};
use nautilus_model::{
    data::{Bar, BarSpecification, BarType, BookOrder, InstrumentStatus, OrderBookDelta, OrderBookDeltas, QuoteTick, TradeTick},
    enums::{AggressorSide, AggregationSource, BarAggregation, BookAction, BookType, MarketStatusAction, OrderSide, PriceType, RecordFlag},
    orderbook::OrderBook,
    identifiers::{InstrumentId, TradeId},
    types::{Price, Quantity},
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc};

const BASE: u64 = 1_796_000_000_000_000_000;
fn id() -> InstrumentId { InstrumentId::from("I1.SHFE") }
fn ts(n: u64) -> UnixNanos { (BASE+n).into() }
fn quote(bid: &str, ask: &str, bid_size: u32, ask_size: u32, n: u64) -> QuoteTick {
    QuoteTick::new(id(), Price::from(bid), Price::from(ask),
        Quantity::from(bid_size), Quantity::from(ask_size), ts(n), ts(n))
}
fn trade(price: &str, size: u32, side: AggressorSide, n: u64) -> TradeTick {
    TradeTick::new(id(), Price::from(price), Quantity::from(size), side,
        TradeId::new(format!("T-{n}")), ts(n), ts(n))
}
fn bar_type(step: usize, aggregation: BarAggregation, price: PriceType) -> BarType {
    BarType::new(id(), BarSpecification::new(step,aggregation,price),AggregationSource::Internal)
}
fn record() -> (Rc<RefCell<Vec<Bar>>>, impl FnMut(Bar)+'static) {
    let bars=Rc::new(RefCell::new(Vec::new()));
    let captured=bars.clone();
    (bars,move |bar|captured.borrow_mut().push(bar))
}
fn prices(cache: &Cache) -> Value {
    let price=|kind| cache.price(&id(),kind).map(|p|p.as_decimal().to_string());
    json!({"bid":price(PriceType::Bid),"ask":price(PriceType::Ask),
        "mid":price(PriceType::Mid),"last":price(PriceType::Last),"mark":price(PriceType::Mark),
        "quote_ts":cache.quote(&id()).map(|q|q.ts_event.to_string())})
}
fn quote_last() -> Result<Value> {
    let mut cache=Cache::default();
    let two_sided=quote("3100","3102",20,20,1);
    cache.add_quote(two_sided)?;
    let initial=prices(&cache);
    let initial_ok=cache.price(&id(),PriceType::Last).is_none()
        && cache.price(&id(),PriceType::Mid).map(|p|p.as_decimal())==Some(3101.into());
    let external=Bar::new(BarType::new(id(),BarSpecification::new(1,BarAggregation::Minute,
        PriceType::Last),AggregationSource::External),Price::from("3100"),Price::from("3102"),
        Price::from("3099"),Price::from("3102"),Quantity::from(5),ts(2),ts(2));
    cache.add_bar(external)?;
    let after_bar=prices(&cache);
    let bar_not_last=cache.price(&id(),PriceType::Last).is_none();
    let (mid_bars,mid_handler)=record();
    let mut mid=TickBarAggregator::new(bar_type(1,BarAggregation::Tick,PriceType::Mid),1,1,mid_handler);
    // Model the suppression path: no new QuoteTick is sent when the source loses its ask.
    let suppressed=prices(&cache);
    let suppression_keeps_old=cache.quote(&id())==Some(&two_sided);
    let one_sided=quote("3100","0",20,0,3);
    let direct_mid=one_sided.extract_price(PriceType::Mid)?.as_decimal();
    cache.add_quote(one_sided)?;
    mid.handle_quote(one_sided);
    let one_side=prices(&cache);
    let one_side_ok=cache.price(&id(),PriceType::Ask).map(|p|p.as_decimal())==Some(Decimal::ZERO)
        && cache.price(&id(),PriceType::Mid).map(|p|p.as_decimal())==Some(1550.into())
        && direct_mid==Decimal::from(1550)
        && mid_bars.borrow().len()==1
        && mid_bars.borrow()[0].close.as_decimal()==Decimal::from(1550);
    cache.add_trade(trade("3100",1,AggressorSide::NoAggressor,4))?;
    cache.add_quote(quote("3200","3202",20,20,5))?;
    let after_new_quote=prices(&cache);
    let stale_last=cache.price(&id(),PriceType::Last).map(|p|p.as_decimal())==Some(3100.into())
        && cache.price(&id(),PriceType::Mid).map(|p|p.as_decimal())==Some(3201.into());
    Ok(json!({"case":"quote-last","matched":initial_ok && bar_not_last && suppression_keeps_old && one_side_ok && stale_last,
        "initial":initial,"after_external_last_bar":after_bar,"suppressed_quote":suppressed,
        "one_sided_quote":one_side,"direct_mid":direct_mid.to_string(),"mid_tick_bars":*mid_bars.borrow(),
        "after_trade_and_new_quote":after_new_quote,
        "checks":{"initial":initial_ok,"bar_not_last":bar_not_last,"suppression_keeps_old":suppression_keeps_old,
        "one_side":one_side_ok,"stale_last":stale_last}}))
}
fn aggregate(trades: &[TradeTick], tick_step: usize, volume_step: usize, value_step: usize)
    -> (Vec<Bar>,Vec<Bar>,Vec<Bar>) {
    let (ticks,tick_handler)=record();
    let (volumes,volume_handler)=record();
    let (values,value_handler)=record();
    let mut tick=TickBarAggregator::new(bar_type(tick_step,BarAggregation::Tick,PriceType::Last),0,0,tick_handler);
    let mut volume=VolumeBarAggregator::new(bar_type(volume_step,BarAggregation::Volume,PriceType::Last),0,0,volume_handler);
    let mut value=ValueBarAggregator::new(bar_type(value_step,BarAggregation::Value,PriceType::Last),0,0,value_handler);
    for &t in trades {
        tick.handle_trade(t);
        volume.handle_trade(t);
        value.handle_trade(t);
    }
    let result=(ticks.borrow().clone(),volumes.borrow().clone(),values.borrow().clone());
    result
}
fn shape(bars:&[Bar], expected:[i64;5])->bool {
    bars.len()==1 && [
        bars[0].open.as_decimal(),bars[0].high.as_decimal(),bars[0].low.as_decimal(),
        bars[0].close.as_decimal(),bars[0].volume.as_decimal()
    ]==expected.map(Decimal::from)
}
fn totals(trades:&[TradeTick])->(Decimal,Decimal) {
    trades.iter().fold((Decimal::ZERO,Decimal::ZERO),|(qty,value),t|
        (qty+t.size.as_decimal(),value+t.size.as_decimal()*t.price.as_decimal()))
}
fn trade_bars() -> Result<Value> {
    // Equal observed volume, last price AND turnover, different true price path.
    let original=[trade("3099",1,AggressorSide::NoAggressor,1),
        trade("3101",1,AggressorSide::NoAggressor,2),trade("3100",1,AggressorSide::NoAggressor,3)];
    let collapsed=[trade("3100",3,AggressorSide::NoAggressor,3)];
    let (ot,ov,ow)=aggregate(&original,3,3,9300);
    let (ct,cv,cw)=aggregate(&collapsed,3,3,9300);
    let eq_totals=totals(&original)==(3.into(),9300.into()) && totals(&original)==totals(&collapsed);
    let reference=[3099,3101,3099,3100,3];
    let flat=[3100,3100,3100,3100,3];
    let equal_turnover_case=eq_totals && shape(&ot,reference) && ct.is_empty()
        && shape(&ov,reference) && shape(&cv,flat)
        && shape(&ow,reference) && shape(&cw,flat);
    // With unequal notional even the emission decision of value bars changes.
    let unequal=[trade("3101",4,AggressorSide::NoAggressor,1),trade("3100",1,AggressorSide::NoAggressor,2)];
    let unequal_collapsed=[trade("3100",5,AggressorSide::NoAggressor,2)];
    let (ut,uv,uw)=aggregate(&unequal,2,5,15504);
    let (dt,dv,dw)=aggregate(&unequal_collapsed,2,5,15504);
    let unequal_turnover_case=totals(&unequal)==(5.into(),15504.into())
        && totals(&unequal_collapsed)==(5.into(),15500.into())
        && shape(&uw,[3101,3101,3100,3100,5]) && dw.is_empty();
    Ok(json!({"case":"trade-bars","matched":equal_turnover_case && unequal_turnover_case,
        "equal_turnover":{"matched":equal_turnover_case,
            "reference":{"tick":ot,"volume":ov,"value":ow},"collapsed":{"tick":ct,"volume":cv,"value":cw}},
        "unequal_turnover":{"matched":unequal_turnover_case,
            "reference":{"tick":ut,"volume":uv,"value":uw},"collapsed":{"tick":dt,"volume":dv,"value":dw}}}))
}
fn aggressor() -> Result<Value> {
    let (bars,handler)=record();
    let mut tick=TickImbalanceBarAggregator::new(bar_type(1,BarAggregation::TickImbalance,PriceType::Last),0,0,handler);
    tick.handle_trade(trade("3100",5,AggressorSide::NoAggressor,1));
    let unknown_did_not_trigger=bars.borrow().is_empty();
    tick.handle_trade(trade("3101",1,AggressorSide::Buy,2));
    let includes_unknown=shape(&bars.borrow(),[3100,3101,3100,3101,6]);
    Ok(json!({"case":"aggressor","matched":unknown_did_not_trigger && includes_unknown,
        "unknown_did_not_trigger":unknown_did_not_trigger,"includes_unknown":includes_unknown,"bars":*bars.borrow()}))
}
fn book_status_retention() -> Result<Value> {
    // Standalone native BookUpdater and DataEngine, never a live Cache mutation.
    let cache=Rc::new(RefCell::new(Cache::default()));
    let clock=Rc::new(RefCell::new(VirtualClock::new()));
    let mut engine=DataEngine::new(clock,cache.clone(),None);
    cache.borrow_mut().add_order_book(OrderBook::new(id(),BookType::L2_MBP))?;
    let updater=BookUpdater::new(&id(),cache.clone(),true);
    let bid=BookOrder::new(OrderSide::Buy,Price::from("3100"),Quantity::from(20),1);
    let ask=BookOrder::new(OrderSide::Sell,Price::from("3102"),Quantity::from(20),2);
    let last=RecordFlag::F_LAST as u8;
    let add=|order,flags,seq,n| OrderBookDelta::new(id(),BookAction::Add,order,flags,seq,ts(n),ts(n));
    Handler::<OrderBookDeltas>::handle(&updater,&OrderBookDeltas::new(id(),vec![
        add(bid,0,1,1),add(ask,last,2,1),
    ]));
    engine.process_data(trade("3101",1,AggressorSide::NoAggressor,2).into());
    let original_quote=cache.borrow().quote(&id()).copied().context("derived initial quote missing")?;
    let original_trade=cache.borrow().trade(&id()).copied().context("initial trade missing")?;
    let initial=prices(&cache.borrow());
    let initial_ok=original_quote.bid_price==bid.price && original_quote.ask_price==ask.price;
    let delete=OrderBookDelta::new(id(),BookAction::Delete,ask,last,3,ts(3),ts(3));
    Handler::<OrderBookDeltas>::handle(&updater,&OrderBookDeltas::new(id(),vec![delete]));
    let (one_sided,quote_retained)={
        let c=cache.borrow();
        let b=c.order_book(&id()).context("missing maintained book")?;
        (b.best_bid_price()==Some(bid.price) && b.best_ask_price().is_none(),
            c.quote(&id())==Some(&original_quote))
    };
    let mut clear=OrderBookDelta::clear(id(),4,ts(4),ts(4));
    clear.flags|=last;
    Handler::<OrderBookDeltas>::handle(&updater,&OrderBookDeltas::new(id(),vec![clear]));
    let (empty_book,clear_retained)={
        let c=cache.borrow();
        let b=c.order_book(&id()).context("missing cleared book")?;
        (b.best_bid_price().is_none() && b.best_ask_price().is_none(),
            c.quote(&id())==Some(&original_quote) && c.trade(&id())==Some(&original_trade))
    };
    // A genuine market-close event is not an adapter connectivity notification.
    let status=InstrumentStatus::new(id(),MarketStatusAction::Close,ts(5),ts(5),
        None,None,Some(false),Some(false),None);
    engine.process_data(status.into());
    let (status_applied,status_retained,after_close)={
        let c=cache.borrow();
        (c.instrument_status(&id())==Some(&status),
         c.quote(&id())==Some(&original_quote) && c.trade(&id())==Some(&original_trade),
         prices(&c))
    };
    Handler::<OrderBookDeltas>::handle(&updater,&OrderBookDeltas::new(id(),vec![
        add(BookOrder::new(OrderSide::Buy,Price::from("3200"),Quantity::from(20),3),0,5,6),
        add(BookOrder::new(OrderSide::Sell,Price::from("3202"),Quantity::from(20),4),last,6,6),
    ]));
    let c=cache.borrow();
    let replaced=c.quote(&id()).is_some_and(|q|q.bid_price==Price::from("3200") && q.ask_price==Price::from("3202"))
        && c.trade(&id())==Some(&original_trade);
    Ok(json!({"case":"book-status-retention","matched":initial_ok && one_sided && quote_retained
        && empty_book && clear_retained && status_applied && status_retained && replaced,
        "initial":initial,"after_close":after_close,"after_new_book":prices(&c),
        "checks":{"initial":initial_ok,"one_sided":one_sided,"quote_retained":quote_retained,
            "empty_book":empty_book,"clear_retained":clear_retained,"status_applied":status_applied,
            "status_retained":status_retained,"replaced":replaced}}))
}
fn dispatcher_boundary() -> Result<Value> {
    // A real standalone AsyncRunner -> DataEngine -> Cache path. The test drives
    // the public startup drain, not a manually invoked response callback.
    use nautilus_common::{messages::{DataEvent, data::DataResponseEnvelope}, msgbus::{self, TypedHandler}};
    use nautilus_core::UUID4;
    use nautilus_data::engine::config::DataEngineConfig;
    use nautilus_common::live::runner::get_data_event_sender;
    use nautilus_live::runner::AsyncRunner;
    let cache=Rc::new(RefCell::new(Cache::default()));
    let clock=Rc::new(RefCell::new(VirtualClock::new()));
    let config=DataEngineConfig { validate_data_sequence:true, ..Default::default() };
    let engine=Rc::new(RefCell::new(DataEngine::new(clock,cache.clone(),Some(config))));
    DataEngine::register_msgbus_handlers(&engine);
    let mut runner=AsyncRunner::new();
    runner.bind_senders();
    let sender=get_data_event_sender();
    let ty=BarType::new(id(),BarSpecification::new(1,BarAggregation::Minute,PriceType::Last),AggregationSource::External);
    let make_bar=|n,price:&str| Bar::new(ty,Price::from(price),Price::from(price),
        Price::from(price),Price::from(price),Quantity::from(1),ts(n),ts(n));
    let first=make_bar(10,"3100");
    let rejected=make_bar(9,"2999");
    let latest=make_bar(11,"3200");
    let observed=Rc::new(RefCell::new(Vec::<Value>::new()));
    let one=UUID4::new();
    let two=UUID4::new();
    let abandoned=UUID4::new();
    for (marker,label) in [(one,"first"),(two,"second"),(abandoned,"abandoned")] {
        let captured=observed.clone();
        let cache=cache.clone();
        msgbus::get_message_bus().borrow_mut().register_response_handler(&marker,
            TypedHandler::from(move |envelope:&DataResponseEnvelope| {
                let c=cache.borrow();
                captured.borrow_mut().push(json!({"marker":label,"completed":envelope.completed(),
                    "failure":envelope.failure_reason(),"count":c.bar_count(&ty),
                    "close":c.bar(&ty).map(|b|b.close.as_decimal().to_string())}));
            }))?;
    }
    let removed=msgbus::get_message_bus().borrow_mut().take_response_handler(&abandoned).is_some();
    let send=|event|sender.send(event).map_err(|_|anyhow::anyhow!("data receiver closed"));
    send(DataEvent::Data(first.into()))?;
    send(DataEvent::Data(rejected.into()))?;
    send(DataEvent::ResponseEnvelope(DataResponseEnvelope::terminal(one,None)))?;
    send(DataEvent::Data(latest.into()))?;
    send(DataEvent::ResponseEnvelope(DataResponseEnvelope::terminal(one,None)))?;
    send(DataEvent::ResponseEnvelope(DataResponseEnvelope::terminal(abandoned,None)))?;
    send(DataEvent::ResponseEnvelope(DataResponseEnvelope::terminal(two,None)))?;
    let before_drain=observed.borrow().is_empty() && cache.borrow().bar_count(&ty)==0;
    runner.flush_pending_data();
    let rows=observed.borrow().clone();
    let expected=rows.len()==2 && rows[0]["marker"]=="first" && rows[0]["count"]==1
        && rows[0]["close"].as_str().and_then(|s|s.parse::<Decimal>().ok())==Some(3100.into())
        && rows[1]["marker"]=="second" && rows[1]["count"]==2
        && rows[1]["close"].as_str().and_then(|s|s.parse::<Decimal>().ok())==Some(3200.into())
        && rows.iter().all(|r|r["completed"]==true && r["failure"].is_null());
    let consumed=[one,two,abandoned].into_iter().all(|id|
        msgbus::get_message_bus().borrow_mut().take_response_handler(&id).is_none());
    let final_cache=cache.borrow().bar(&ty)==Some(&latest) && cache.borrow().bar_count(&ty)==2;
    Ok(json!({"case":"dispatcher-boundary","matched":removed && before_drain && expected && consumed && final_cache,
        "before_drain":before_drain,"removed_abandoned":removed,"observed":rows,
        "handlers_consumed":consumed,"final_cache":final_cache,
        "meaning":"terminal marker completed despite preceding out-of-sequence bar rejection"}))
}
fn main()->Result<()> {
    let mut args=std::env::args().skip(1);
    let output=args.next().context("usage: market-consumers <result.json>")?;
    ensure!(args.next().is_none(),"unexpected argument");
    let results=[quote_last()?,trade_bars()?,aggressor()?,book_status_retention()?,dispatcher_boundary()?];
    let passed=results.iter().all(|r|r["matched"]==true);
    let verdict=if passed {"CORE_CONSUMER_COUNTEREXAMPLES_CONFIRMED"} else {"CORE_CONSUMER_EXPECTATIONS_NOT_PROVED"};
    std::fs::write(output,serde_json::to_vec_pretty(&json!({"synthetic":true,"verdict":verdict,"results":results}))?)?;
    println!("{verdict}");
    ensure!(passed,"inspect consumer observations; do not alter oracle to fit implementation");
    Ok(())
}
