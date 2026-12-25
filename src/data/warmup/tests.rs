use super::*;
use crate::instruments::{CtpInstrument, parse_shfe_future};
use nautilus_common::messages::data::CustomDataResponse;
use nautilus_model::{
    data::Bar,
    types::{Price, Quantity},
};

fn at(s: &str) -> UnixNanos {
    let ts: jiff::Timestamp = format!("2026-10-08T{s}+08:00").parse().unwrap();
    (ts.as_nanosecond() as u64).into()
}
fn history(period: &str, start: &str, end: &str) -> CtpBarHistory {
    let contract = parse_shfe_future(
        CtpInstrument {
            instrument_id: "rb2701",
            exchange_id: "SHFE",
            product_id: "rb",
            product_class: "1",
            delivery_year: 2027,
            delivery_month: 1,
            open_date: "20260102",
            expire_date: "20270115",
            volume_multiple: 10,
            price_tick: "1".parse().unwrap(),
        },
        0.into(),
        0.into(),
    )
    .unwrap();
    CtpBarHistory {
        bar_type: format!("{}-{period}-LAST-EXTERNAL", contract.id)
            .parse()
            .unwrap(),
        contract,
        start: at(start),
        end: at(end),
    }
}
fn session(requests: Vec<CtpBarHistory>, cap: usize) -> Result<CtpBarSession> {
    let cal = TradingCalendar::load(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("test_data/trading-calendar")
            .as_path(),
    )?;
    CtpBarSession::new("CTP".into(), Arc::new(cal), requests, cap)
}
fn bar(kind: BarType, at: UnixNanos, oi: u32) -> CtpBar {
    let price = Price::from("3100");
    CtpBar::new(
        Bar::new(kind, price, price, price, price, Quantity::from(1), at, at),
        Quantity::from(oi),
    )
    .unwrap()
}
fn event(bar: CtpBar) -> CustomData {
    CustomData::new(Arc::new(bar), CtpBar::data_type(bar.bar_type))
}
fn response(id: UUID4, kind: BarType, rows: &[CtpBar]) -> DataResponseEnvelope {
    DataResponseEnvelope::new(
        DataResponse::Data(CustomDataResponse::new(
            id,
            "CTP".into(),
            None,
            CtpBar::data_type(kind),
            rows.iter().copied().map(event).collect::<Vec<_>>(),
            None,
            None,
            at("09:02:01"),
            None,
        )),
        true,
        None,
    )
}
fn single(cap: usize) -> (CtpBarSession, BarType, UUID4, [CtpBar; 2]) {
    let req = history("1-MINUTE", "09:01:00", "09:02:00");
    let kind = req.bar_type;
    let mut gate = session(vec![req], cap).unwrap();
    gate.begin(at("09:02:01")).unwrap();
    let id = UUID4::new();
    gate.pending.insert(id, kind);
    (
        gate,
        kind,
        id,
        [bar(kind, at("09:01:00"), 0), bar(kind, at("09:02:00"), 10)],
    )
}

#[test]
fn reversed_responses_validate_all_streams_before_releasing_overlap() {
    let one = history("1-MINUTE", "09:01:00", "09:02:00");
    let two = history("2-MINUTE", "09:02:00", "09:02:00");
    let (a, b) = (one.bar_type, two.bar_type);
    let mut gate = session(vec![one, two], 4).unwrap();
    gate.begin(at("09:02:01")).unwrap();
    let (ra, rb) = (UUID4::new(), UUID4::new());
    gate.pending.insert(ra, a);
    gate.pending.insert(rb, b);
    let rows = [bar(a, at("09:01:00"), 10), bar(a, at("09:02:00"), 0)];
    let second = bar(b, at("09:02:00"), 5);
    let live = bar(a, at("09:03:00"), 7);
    assert!(gate.accept_data(&event(rows[1])).unwrap().is_none());
    assert!(gate.accept_data(&event(live)).unwrap().is_none());
    assert!(
        gate.response(&response(rb, b, &[second]))
            .unwrap()
            .is_none()
    );
    assert!(!gate.is_live());
    let mut expected = vec![rows[0], rows[1], second, live];
    expected.sort_by_key(|r| (r.ts_init, r.bar_type, r.ts_event));
    assert_eq!(
        gate.response(&response(ra, a, &rows)).unwrap(),
        Some(expected)
    );
    assert!(gate.is_live() && gate.buffered.is_empty());
    assert_eq!(gate.accept_data(&event(live)).unwrap(), None);
    let continuing = bar(a, at("09:04:00"), 8);
    assert_eq!(
        gate.accept_data(&event(continuing)).unwrap(),
        Some(continuing)
    );
}
#[test]
fn failed_partial_wrong_window_or_future_availability_never_release() {
    let (mut gate, k, id, rows) = single(4);
    let failed = response(id, k, &rows[..1]).with_failure("no data".into());
    assert!(gate.response(&failed).is_err() && !gate.is_live());
    let (mut gate, k, id, mut rows) = single(4);
    rows[0].ts_event = at("09:00:01");
    assert!(gate.response(&response(id, k, &rows)).is_err() && !gate.is_live());
    let (mut gate, k, id, mut rows) = single(4);
    rows[1].ts_init = at("09:02:02");
    assert!(gate.response(&response(id, k, &rows)).is_err() && !gate.is_live());
}
#[test]
fn overflowing_buffer_conflicting_overlap_and_live_duplicate_are_rejected() {
    let (mut gate, k, _, rows) = single(1);
    gate.accept_data(&event(rows[0])).unwrap();
    assert!(gate.accept_data(&event(bar(k, at("09:03:00"), 2))).is_err());
    let (mut gate, k, id, rows) = single(2);
    gate.accept_data(&event(bar(k, rows[1].ts_event, 9)))
        .unwrap();
    assert!(gate.response(&response(id, k, &rows)).is_err());
    let (mut gate, k, id, rows) = single(2);
    gate.response(&response(id, k, &rows)).unwrap();
    assert!(
        gate.accept_data(&event(bar(k, rows[1].ts_event, 9)))
            .is_err()
    );
}
#[test]
fn forecast_gap_is_distinguished_from_scheduled_recess_and_unordered_windows() {
    let (mut gate, k, id, rows) = single(4);
    gate.response(&response(id, k, &rows)).unwrap();
    assert!(gate.accept_data(&event(bar(k, at("09:04:00"), 2))).is_err());
    let req = history("1-MINUTE", "10:15:00", "10:15:00");
    let kind = req.bar_type;
    let mut gate = session(vec![req], 4).unwrap();
    gate.begin(at("10:20:00")).unwrap();
    let id = UUID4::new();
    gate.pending.insert(id, kind);
    gate.response(&response(id, kind, &[bar(kind, at("10:15:00"), 0)]))
        .unwrap();
    let first = bar(kind, at("10:31:00"), 0);
    assert_eq!(gate.accept_data(&event(first)).unwrap(), Some(first));
    assert!(
        gate.accept_data(&event(bar(kind, at("10:14:00"), 0)))
            .is_err()
    );
}
#[test]
fn invalid_range_late_cutoff_and_mismatched_data_identity_are_rejected() {
    assert!(session(vec![history("1-MINUTE", "09:01:05", "09:02:00")], 3).is_err());
    let (mut gate, k, _, rows) = single(3);
    let mut wrong = event(rows[0]);
    wrong.data_type = CtpBar::data_type(history("5-MINUTE", "09:05:00", "09:05:00").bar_type);
    assert!(gate.accept_data(&wrong).is_err());
    let mut gate = session(vec![history("1-MINUTE", "09:01:00", "09:02:00")], 3).unwrap();
    assert!(gate.begin(at("09:03:00")).is_err());
    assert_eq!(gate.bar_types(), [k]);
}

#[cfg(all(feature = "md-store", any(feature = "ctp", feature = "openctp")))]
#[path = "core.rs"]
mod core_delivery;

#[test]
fn unrelated_custom_stream_does_not_poison_an_actor_session_but_forged_topic_does() {
    let (mut gate, kind, request, rows) = single(4);
    let other = history("5-MINUTE", "09:05:00", "09:05:00").bar_type;
    let mut unrelated = event(bar(other, at("09:05:00"), 30));
    assert!(gate.accept_data(&unrelated).unwrap().is_none());
    unrelated.data_type = CtpBar::data_type(kind);
    assert!(gate.accept_data(&unrelated).is_err());
    // An unrelated historical request on the same actor is not ours either.
    assert!(
        gate.response(&response(UUID4::new(), kind, &rows))
            .unwrap()
            .is_none()
    );
    assert_eq!(gate.pending.get(&request), Some(&kind));
}
