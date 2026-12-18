//! Fixed input A/B/C/D measurements. Run timing and allocation builds separately.
use std::{hint::black_box, time::Instant};

use nautilus_common::{
    cache::{Cache, CacheConfig},
    clock::VirtualClock,
};
use nautilus_data::engine::DataEngine;

use super::*;

fn demand(kind: BarType, period: BarPeriod, profile: &str) -> Subscriptions {
    let mut desired = Subscriptions::default();
    if profile != "C" {
        desired.set_bar(kind, period, true, false).unwrap();
    }
    if matches!(profile, "C" | "D") {
        desired.set_bar(kind, period, true, true).unwrap();
    }
    desired
}

#[cfg(not(feature = "hotpath-alloc"))]
fn percentile(samples: &mut [u128], percent: usize) -> u128 {
    samples.sort_unstable();
    samples[(samples.len() - 1) * percent / 100]
}

#[test]
#[ignore = "controlled CtpBar performance comparison"]
fn benchmark_ctp_bar_profiles() {
    const FRAMES: usize = 3600;
    let day = "20261008";
    let profiles = std::env::var("CTP_BAR_BENCH_PROFILE").unwrap_or_else(|_| "B,C,D".into());
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    nautilus_common::msgbus::MessageBus::new(
        nautilus_model::identifiers::TraderId::from("TRADER-001"),
        nautilus_core::UUID4::new(),
        None,
        None,
    )
    .register_message_bus();
    for profile in profiles.split(',') {
        for core in [false, true] {
            for trial in 1..=3 {
                let instrument = instrument();
                let kind = test_bar_type(instrument.id, "1-MINUTE");
                let mut market = InstrumentData::<u64>::new(
                    instrument.clone(),
                    MarketCalendar::Borrowed(exchange),
                );
                market.configure(
                    demand(kind, bars::period(kind, instrument.id).unwrap(), profile),
                    0,
                );
                let cache = Rc::new(RefCell::new(Cache::new(
                    Some(CacheConfig {
                        bar_capacity: 32,
                        data_capacity: 32,
                        ..Default::default()
                    }),
                    None,
                )));
                let mut engine = DataEngine::new(
                    Rc::new(RefCell::new(VirtualClock::new())),
                    cache.clone(),
                    None,
                );
                engine.process_data(InstrumentAny::from(instrument).into());
                let sequence = 1;
                let auction = worker_test_frame(day, "08:59:00", 0, sequence);
                assert!(market.process_frame(auction, |_| Ok(true)).unwrap());
                let inputs = (0..FRAMES)
                    .map(|i| {
                        let time = format!("09:{:02}:{:02}", i / 60, i % 60);
                        let mut input =
                            worker_test_frame(day, &time, (i + 1) as i32, sequence + i as u64 + 1);
                        input.open_interest = (i % 600 != 599).then_some(100_000.0 - i as f64);
                        input
                    })
                    .collect::<Vec<_>>();
                let mut counts = [0; 2];
                let mut sink = |data| {
                    match black_box(&data) {
                        Data::Bar(_) => counts[0] += 1,
                        Data::Custom(_) => counts[1] += 1,
                        other => panic!("unexpected {other:?}"),
                    }
                    if core {
                        engine.process_data(data);
                    }
                    Ok(true)
                };
                #[cfg(not(feature = "hotpath-alloc"))]
                let mut ingest_ns = Vec::with_capacity(FRAMES);
                #[cfg(not(feature = "hotpath-alloc"))]
                let mut close_ns = Vec::with_capacity(60);
                #[cfg(feature = "hotpath-alloc")]
                let mut ingest_alloc = crate::hotpath_alloc::Counts::default();
                #[cfg(feature = "hotpath-alloc")]
                let mut close_alloc = crate::hotpath_alloc::Counts::default();
                let start = Instant::now();
                let mut max_pending = 0;
                for input in inputs {
                    let at = input.ts_init;
                    #[cfg(not(feature = "hotpath-alloc"))]
                    {
                        let begin = Instant::now();
                        assert!(market.process_frame(input, &mut sink).unwrap());
                        ingest_ns.push(begin.elapsed().as_nanos());
                    }
                    #[cfg(feature = "hotpath-alloc")]
                    {
                        let (accepted, allocation) = crate::hotpath_alloc::measure(|| {
                            market.process_frame(input, &mut sink).unwrap()
                        });
                        assert!(accepted);
                        ingest_alloc.add(allocation);
                    }
                    max_pending = max_pending.max(market.bars[&kind].1.pending_storage().0);
                    if market
                        .next_deadline()
                        .is_some_and(|deadline| deadline <= at.as_u64())
                    {
                        #[cfg(not(feature = "hotpath-alloc"))]
                        {
                            let begin = Instant::now();
                            assert!(market.close_due(at, at, &mut sink).unwrap());
                            close_ns.push(begin.elapsed().as_nanos());
                        }
                        #[cfg(feature = "hotpath-alloc")]
                        {
                            let (accepted, allocation) = crate::hotpath_alloc::measure(|| {
                                market.close_due(at, at, &mut sink).unwrap()
                            });
                            assert!(accepted);
                            close_alloc.add(allocation);
                        }
                    }
                }
                let at = trade_snapshot(day, day, "10:00:02", 0, 3100).received;
                #[cfg(not(feature = "hotpath-alloc"))]
                {
                    let begin = Instant::now();
                    assert!(market.close_due(at, at, &mut sink).unwrap());
                    close_ns.push(begin.elapsed().as_nanos());
                }
                #[cfg(feature = "hotpath-alloc")]
                {
                    let (accepted, allocation) = crate::hotpath_alloc::measure(|| {
                        market.close_due(at, at, &mut sink).unwrap()
                    });
                    assert!(accepted);
                    close_alloc.add(allocation);
                }
                let elapsed = start.elapsed();
                assert_eq!(
                    counts,
                    [60, if matches!(profile, "C" | "D") { 54 } else { 0 }]
                );
                assert_eq!(market.bars[&kind].1.pending_storage().0, 0);
                let cache = cache.borrow();
                let cache_bars = cache.bars(&kind).map_or(0, |bars| bars.len());
                let cache_custom: usize = cache
                    .custom_data_types()
                    .map(|key| cache.custom_data_count(key))
                    .sum();
                assert_eq!(cache_bars, if core { 32 } else { 0 });
                assert_eq!(
                    cache_custom,
                    if core && matches!(profile, "C" | "D") {
                        32
                    } else {
                        0
                    }
                );
                let rss = std::fs::read_to_string("/proc/self/status")
                    .ok()
                    .and_then(|status| {
                        status.lines().find_map(|line| {
                            line.strip_prefix("VmRSS:")
                                .map(str::trim)
                                .map(str::to_owned)
                        })
                    });
                #[cfg(not(feature = "hotpath-alloc"))]
                println!(
                    "CTP_BAR_TIMING profile={profile} core={core} trial={trial} day={day} frames={FRAMES} elapsed_ns={} frames_s={:.0} ingest_p50={} ingest_p99={} close_p50={} close_p99={} standard={} extended={} pending_max={max_pending} cache_bars={cache_bars} cache_custom={cache_custom} rss={rss:?}",
                    elapsed.as_nanos(),
                    FRAMES as f64 / elapsed.as_secs_f64(),
                    percentile(&mut ingest_ns, 50),
                    percentile(&mut ingest_ns, 99),
                    percentile(&mut close_ns, 50),
                    percentile(&mut close_ns, 99),
                    counts[0],
                    counts[1]
                );
                #[cfg(feature = "hotpath-alloc")]
                println!(
                    "CTP_BAR_ALLOC profile={profile} core={core} trial={trial} day={day} frames={FRAMES} elapsed_ns={} ingest={} close={} standard={} extended={} pending_max={max_pending} cache_bars={cache_bars} cache_custom={cache_custom} rss={rss:?}",
                    elapsed.as_nanos(),
                    serde_json::to_string(&ingest_alloc).unwrap(),
                    serde_json::to_string(&close_alloc).unwrap(),
                    counts[0],
                    counts[1]
                );
            }
        }
    }
}
