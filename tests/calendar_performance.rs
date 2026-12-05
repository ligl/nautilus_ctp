//! Synthetic comparison of natural-date lookup and a shared-session binary index.

use std::{
    collections::HashMap,
    fmt::Write,
    fs,
    hint::black_box,
    time::{Duration, Instant},
};

use jiff::{
    Span, Timestamp,
    civil::{Date, Weekday},
};
use nautilus_core::UnixNanos;
use nautilus_ctp::{calendar::TradingCalendar, exchange::CtpExchange};

#[test]
#[ignore = "synthetic performance comparison"]
fn compare_calendar_indices() {
    for (years, product_count) in [(1, 20), (5, 50), (10, 100), (30, 100)] {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("SHFE");
        fs::create_dir(&directory).unwrap();
        let products: Vec<_> = (0..product_count).map(|i| format!("P{i:03}")).collect();
        let mut days = Vec::new();
        for year in 1995..1995 + years {
            let start = Date::new(year, 1, 1).unwrap();
            let end = Date::new(year, 12, 31).unwrap();
            let mut annual = format!(
                "schema_version = 1\nexchange = \"SHFE\"\ncoverage_start = {start}\ncoverage_end = {end}\ndays = [\n"
            );
            for date in start
                .series(Span::new().days(1))
                .take_while(|date| *date <= end)
            {
                if !matches!(date.weekday(), Weekday::Saturday | Weekday::Sunday) {
                    writeln!(annual, "{{date = {date}}},").unwrap();
                    days.push(date);
                }
            }
            annual.push(']');
            fs::write(directory.join(format!("{year}.toml")), annual).unwrap();
        }
        fs::write(
            directory.join("schedule.toml"),
            format!(
                r#"
schema_version = 1
exchange = "SHFE"
timezone = "Asia/Shanghai"
[schedules.DAY]
day = [
    {{start = 08:59:00, end = 09:00:00, phase = "auction_matching"}},
    {{start = 09:00:00, end = 10:15:00, phase = "continuous"}},
    {{start = 10:30:00, end = 11:30:00, phase = "continuous"}},
    {{start = 13:30:00, end = 15:00:00, phase = "continuous"}},
]
[[assignments]]
schedule = "DAY"
products = {products:?}
valid_from = 1995-01-01
valid_until = 2026-01-01
"#
            ),
        )
        .unwrap();

        let start = Instant::now();
        let calendar = TradingCalendar::load(root.path()).unwrap();
        let elapsed = start.elapsed();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        exchange
            .validate_coverage(&products[0], days[0], days[days.len() - 2])
            .unwrap();

        let sessions: Vec<_> = days
            .iter()
            .flat_map(|&day| exchange.sessions(&products[0], day).unwrap())
            .collect();
        let sorted: HashMap<_, Vec<u32>> = products
            .iter()
            .map(|name| {
                (
                    name.as_str(),
                    (0..u32::try_from(sessions.len()).unwrap()).collect(),
                )
            })
            .collect();
        let binary_lookup = |product: &str, t| {
            let index = &sorted[product];
            let match_at = index
                .partition_point(|i| sessions[*i as usize].start <= t)
                .checked_sub(1)?;
            Some(sessions[index[match_at] as usize]).filter(|phase| phase.contains(t))
        };

        let morning: Vec<UnixNanos> = days[..days.len() - 1]
            .iter()
            .map(|day| {
                let timestamp: Timestamp = format!("{day}T09:00:00+08:00").parse().unwrap();
                UnixNanos::new(u64::try_from(timestamp.as_nanosecond()).unwrap())
            })
            .collect();
        let mut seed = 13_u64;
        let random: Vec<_> = (0..100_000)
            .map(|_| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let start = morning[(seed >> 32) as usize % morning.len()].as_u64();
                UnixNanos::new(start + seed % (6 * 3_600_000_000_000))
            })
            .collect();
        let sequential: Vec<_> = (0..100_000)
            .map(|i| UnixNanos::new(morning[0].as_u64() + i * 1_000_000))
            .collect();

        println!("{years} years, {product_count} products: compiled in {elapsed:?}");
        for (name, probes, alternate_product) in [
            ("sequential", &sequential, false),
            ("random", &random, false),
            ("alternating products", &random, true),
        ] {
            let inputs = probes.iter().enumerate().map(|(index, &t)| {
                let product = if alternate_product {
                    index % product_count
                } else {
                    0
                };
                (products[product].as_str(), t)
            });
            for (product, t) in inputs.clone() {
                assert_eq!(
                    exchange.session_at(product, t).unwrap(),
                    binary_lookup(product, t)
                );
            }
            let rate = |elapsed: Duration| elapsed.as_secs_f64() * 1e9 / probes.len() as f64;
            let start = Instant::now();
            for (product, t) in inputs.clone() {
                black_box(
                    exchange
                        .session_at(black_box(product), black_box(t))
                        .unwrap(),
                );
            }
            let direct = rate(start.elapsed());
            let start = Instant::now();
            for (product, t) in inputs {
                black_box(binary_lookup(black_box(product), black_box(t)));
            }
            let binary = rate(start.elapsed());
            println!(
                "  {name}: {direct:.0} ns/query direct, {binary:.0} ns/query binary (prevalidated range)"
            );
        }
    }
}
