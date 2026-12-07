use std::{fs, path::Path, process::Command};

use jiff::{Span, Timestamp, civil::Date};
use nautilus_core::UnixNanos;
use nautilus_ctp::{
    calendar::{CalendarQueryError, TradingCalendar, TradingPhase, TradingSession},
    exchange::CtpExchange,
};

use CalendarQueryError::{InvalidDateRange, OutOfCoverage, UnknownProduct};

const FIXTURE: &str = "test_data/trading-calendar";
const HEADER: &str = "schema_version = 1\nexchange = \"SHFE\"\n";
const SCHEDULE: &str = r#"
timezone = "Asia/Shanghai"

[schedules.DAY]
day = [{start = 09:00:00, end = 15:00:00, phase = "continuous"}]

[schedules.NIGHT]
day = [{start = 09:00:00, end = 15:00:00, phase = "continuous"}]
day_without_night = [
    {start = 08:59:00, end = 09:00:00, phase = "auction_matching"},
    {start = 09:00:00, end = 15:00:00, phase = "continuous"},
]
night = [
    {start = 21:00:00, end = 00:00:00, end_day_offset = 1, phase = "continuous"},
    {start = 00:00:00, end = 02:30:00, start_day_offset = 1, end_day_offset = 1, phase = "continuous"},
]

[[assignments]]
schedule = "NIGHT"
products = ["AU", "AG"]
valid_from = 1980-01-01
valid_until = 2027-01-05

[[assignments]]
schedule = "DAY"
products = ["AU", "AG"]
valid_from = 2027-01-05
valid_until = 2028-01-01
"#;
const DECEMBER: &str = r#"
coverage_start = 2026-12-30
coverage_end = 2026-12-31
days = [{date = 2026-12-31}]
"#;
const JANUARY: &str = r#"
coverage_start = 2027-01-01
coverage_end = 2027-01-07
days = [
    {date = 2027-01-04, night = 2026-12-31},
    {date = 2027-01-05, night = 2027-01-04},
    {date = 2027-01-07},
]
"#;

fn date(input: &str) -> Date {
    input.parse().unwrap()
}

fn ts(input: &str) -> UnixNanos {
    let timestamp: Timestamp = input.parse().unwrap();
    UnixNanos::new(timestamp.as_nanosecond().try_into().unwrap())
}

fn write(root: &Path, name: &str, contents: &str) {
    let exchange = root.join("SHFE");
    fs::create_dir_all(&exchange).unwrap();
    fs::write(exchange.join(name), format!("{HEADER}{contents}")).unwrap();
}

fn fixture(schedule: &str) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "schedule.toml", schedule);
    root
}

#[test]
fn dates_and_product_queries_distinguish_closed_from_unknown() {
    let calendar = TradingCalendar::load(Path::new(FIXTURE)).unwrap();
    assert!(calendar.exchange(CtpExchange::Dce).is_none());
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    assert_eq!(exchange.is_trading_day(date("2026-10-01")), Ok(false));
    assert_eq!(
        exchange.is_trading_day(date("2026-09-29")),
        Err(OutOfCoverage)
    );
    assert_eq!(
        exchange.previous_trading_day(date("2026-10-05")),
        Ok(date("2026-09-30"))
    );
    assert_eq!(
        exchange.next_trading_day(date("2026-10-09")),
        Ok(date("2026-10-12"))
    );
    assert_eq!(
        exchange.next_trading_day(date("2026-10-13")),
        Err(OutOfCoverage)
    );
    assert_eq!(
        exchange.previous_trading_day(date("2026-09-30")),
        Err(OutOfCoverage)
    );
    assert_eq!(
        exchange.trading_days(date("2026-10-01"), date("2026-10-08")),
        Ok(&[date("2026-10-08")][..])
    );
    assert_eq!(
        exchange.trading_days(date("2026-10-09"), date("2026-10-08")),
        Err(InvalidDateRange)
    );
    assert_eq!(exchange.sessions("RB", date("2026-10-01")), Ok(&[][..]));
    assert_eq!(
        exchange.sessions("rb2701", date("2026-10-08")),
        Err(UnknownProduct)
    );
    assert_eq!(
        exchange.sessions("RB", date("2026-10-13")).unwrap().len(),
        8
    );
    assert_eq!(
        exchange.validate_coverage("RB", date("2026-10-12"), date("2026-10-13")),
        Err(OutOfCoverage)
    );
    assert_eq!(
        exchange.session_at("RB", ts("2026-09-30T21:00:00+08:00")),
        Ok(None)
    );
    assert_eq!(
        exchange
            .session_at("RB", ts("2026-10-08T08:59:00+08:00"))
            .unwrap()
            .unwrap()
            .phase,
        TradingPhase::AuctionMatching
    );
    let friday = exchange
        .session_at("RB", ts("2026-10-09T21:30:00+08:00"))
        .unwrap()
        .unwrap();
    assert_eq!(friday.trading_day, date("2026-10-12"));
}

#[test]
fn year_boundaries_rule_switch_and_shared_phases() {
    let root = fixture(SCHEDULE);
    // Create files in reverse year order.
    write(root.path(), "2027.toml", JANUARY);
    write(root.path(), "2026.toml", DECEMBER);
    let calendar = TradingCalendar::load(root.path()).unwrap();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let day = date("2027-01-04");
    let sessions = exchange.sessions("AU", day).unwrap();
    assert!(std::ptr::eq(
        sessions,
        exchange.sessions("AG", day).unwrap()
    ));
    assert_eq!(sessions.len(), 3);
    let midnight = ts("2027-01-01T00:00:00+08:00");
    assert!(std::ptr::eq(
        exchange.session_at("AU", midnight).unwrap().unwrap(),
        &sessions[1]
    ));
    assert!(std::ptr::eq(
        exchange.previous_session("AU", midnight).unwrap(),
        &sessions[0]
    ));
    assert!(std::ptr::eq(
        exchange.next_session("AU", midnight).unwrap(),
        &sessions[2]
    ));
    assert_eq!(
        exchange.sessions("AU", date("2027-01-05")).unwrap().len(),
        1
    );
    assert_eq!(
        exchange.session_at("AU", ts("2027-01-04T21:00:00+08:00")),
        Ok(None)
    );
    assert_eq!(
        exchange.previous_session("AU", ts("2026-12-31T08:58:59+08:00")),
        Err(OutOfCoverage)
    );
    assert_eq!(
        exchange.next_session("AU", ts("2027-01-06T00:00:00+08:00")),
        Err(OutOfCoverage)
    );

    // A second load with fewer facts is independent from the first.
    let other = fixture(SCHEDULE);
    write(other.path(), "2027.toml", JANUARY);
    let other = TradingCalendar::load(other.path()).unwrap();
    let other = other.exchange(CtpExchange::Shfe).unwrap();
    assert_eq!(other.is_trading_day(date("2026-12-31")), Err(OutOfCoverage));
    assert_eq!(
        other.session_at("AU", midnight).unwrap().unwrap(),
        &sessions[1]
    );
}

#[test]
fn positive_night_crosses_a_gap_but_negative_facts_and_search_do_not() {
    let root = fixture(SCHEDULE);
    write(
        root.path(),
        "2027.toml",
        &JANUARY.replace("2026-12-31", "2026-12-30"),
    );
    write(
        root.path(),
        "2026.toml",
        &DECEMBER.replace(
            "coverage_end = 2026-12-31\ndays = [{date = 2026-12-31}]",
            "coverage_end = 2026-12-30\ndays = [{date = 2026-12-30}]",
        ),
    );
    let calendar = TradingCalendar::load(root.path()).unwrap();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    assert_eq!(
        exchange
            .session_at("AU", ts("2026-12-30T21:00:00+08:00"))
            .unwrap()
            .unwrap()
            .trading_day,
        date("2027-01-04")
    );
    assert_eq!(
        exchange.session_at("AU", ts("2026-12-31T01:00:00+08:00")),
        Err(OutOfCoverage)
    );
    assert_eq!(
        exchange.next_trading_day(date("2026-12-30")),
        Err(OutOfCoverage)
    );
    assert_eq!(
        exchange.previous_trading_day(date("2027-01-04")),
        Err(OutOfCoverage)
    );
    assert_eq!(
        exchange.trading_days(date("2026-12-30"), date("2027-01-04")),
        Err(OutOfCoverage)
    );
    assert_eq!(
        exchange.next_session("AU", ts("2026-12-30T23:59:59+08:00")),
        Err(OutOfCoverage)
    );
    assert_eq!(
        exchange.previous_session("AU", ts("2027-01-01T00:00:00+08:00")),
        Err(OutOfCoverage)
    );

    write(root.path(), "2026.toml", DECEMBER);
    let message = TradingCalendar::load(root.path()).unwrap_err().to_string();
    assert!(
        message.contains("skips known trading day 2026-12-31"),
        "{message}"
    );
}

#[test]
fn unknown_candidates_include_missing_product_rules_even_when_the_night_is_elsewhere() {
    let root = fixture(&SCHEDULE.replace("valid_until = 2027-01-05", "valid_until = 2027-01-04"));
    write(root.path(), "2026.toml", DECEMBER);
    write(root.path(), "2027.toml", JANUARY);
    let calendar = TradingCalendar::load(root.path()).unwrap();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    assert_eq!(exchange.is_trading_day(date("2027-01-04")), Ok(true));
    assert_eq!(
        exchange.sessions("AU", date("2027-01-04")),
        Err(OutOfCoverage)
    );
    assert_eq!(
        exchange.session_at("AU", ts("2027-01-01T01:00:00+08:00")),
        Err(OutOfCoverage)
    );
    assert_eq!(
        exchange.session_at("AU", ts("2026-12-31T13:00:00+08:00")),
        Err(OutOfCoverage)
    );
    assert_eq!(
        exchange
            .session_at("AU", ts("2027-01-05T13:00:00+08:00"))
            .unwrap()
            .unwrap()
            .trading_day,
        date("2027-01-05")
    );
}

#[test]
fn shanghai_history_changes_absolute_boundaries_and_rejects_nonexistent_endpoints() {
    let root = fixture(SCHEDULE);
    write(
        root.path(),
        "1991.toml",
        r#"
coverage_start = 1991-04-12
coverage_end = 1991-04-16
days = [{date = 1991-04-12}, {date = 1991-04-15}, {date = 1991-04-16}]
"#,
    );
    let calendar = TradingCalendar::load(root.path()).unwrap();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    assert_eq!(
        exchange.sessions("AU", date("1991-04-12")).unwrap()[1].start,
        ts("1991-04-12T09:00:00+08:00")
    );
    assert_eq!(
        exchange.sessions("AU", date("1991-04-15")).unwrap()[1].start,
        ts("1991-04-15T09:00:00+09:00")
    );
    assert_eq!(
        exchange.session_at("AU", ts("1991-04-14T23:59:59+09:00")),
        Ok(None)
    );
    assert_eq!(
        exchange
            .session_at("AU", ts("1991-04-15T09:00:00+09:00"))
            .unwrap()
            .unwrap()
            .trading_day,
        date("1991-04-15")
    );

    write(
        root.path(),
        "1991.toml",
        r#"
coverage_start = 1991-04-12
coverage_end = 1991-04-16
days = [{date = 1991-04-15, night = 1991-04-13}, {date = 1991-04-16}]
"#,
    );
    let message = TradingCalendar::load(root.path()).unwrap_err().to_string();
    assert!(
        message.contains("cannot resolve local phase endpoint 1991-04-14T02:30:00"),
        "{message}"
    );
}

#[test]
fn ctp_product_ids_allow_internal_hyphens() {
    let schedule = SCHEDULE.replace(r#"products = ["AU", "AG"]"#, r#"products = ["L-F", "AG"]"#);
    let root = fixture(&schedule);
    write(root.path(), "2026.toml", DECEMBER);
    write(root.path(), "2027.toml", JANUARY);

    let calendar = TradingCalendar::load(root.path()).unwrap();
    assert_eq!(
        calendar
            .exchange(CtpExchange::Shfe)
            .unwrap()
            .sessions("L-F", date("2026-12-31"))
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn strict_validation_rejects_invalid_facts() {
    for (bad, expected) in [
        (
            SCHEDULE.replace(r#"products = ["AU", "AG"]"#, r#"products = ["-AU", "AG"]"#),
            "invalid normalized product",
        ),
        (
            SCHEDULE.replace(
                r#"products = ["AU", "AG"]"#,
                r#"products = ["AU--X", "AG"]"#,
            ),
            "invalid normalized product",
        ),
        (
            SCHEDULE.replace("day_without_night", "day_with_night"),
            "unknown field",
        ),
        (
            SCHEDULE.replace("valid_until = 2027-01-05", "valid_until = 2027-01-06"),
            "overlapping assignments",
        ),
        (
            SCHEDULE.replace("schedule = \"NIGHT\"", "schedule = \"MISSING\""),
            "unknown schedule",
        ),
        (
            SCHEDULE.replace("end = 15:00:00", "end = 15:00:00, end_day_offset = 1"),
            "day offset",
        ),
        (
            SCHEDULE.replace("02:30:00", "00:00:00"),
            "overlapping phase",
        ),
        (SCHEDULE.replace("02:30:00", "10:00:00"), "night ends after"),
        (
            SCHEDULE.replace("phase = \"continuous\"", "phase = \"closed\""),
            "unknown variant",
        ),
        (
            SCHEDULE.replace("09:00:00", "\"09:00:00\""),
            "TOML datetime",
        ),
    ] {
        let root = fixture(&bad);
        write(root.path(), "2026.toml", DECEMBER);
        write(
            root.path(),
            "2027.toml",
            &JANUARY.replace("night = 2026-12-31", "night = 2027-01-03"),
        );
        let error = TradingCalendar::load(root.path()).unwrap_err().to_string();
        assert!(
            error.contains("schedule.toml") && error.contains(expected),
            "{expected}: {error}"
        );
    }
    for (bad, expected) in [
        (JANUARY.replace("night =", "nigth ="), "unknown field"),
        (
            JANUARY.replace("2027-01-07", "2028-01-07"),
            "invalid coverage",
        ),
        (
            JANUARY.replace("2027-01-05", "2027-01-04"),
            "unique and increasing",
        ),
        (
            JANUARY.replace("night = 2027-01-04", "night = 2026-12-31"),
            "multiple trading days",
        ),
        (
            JANUARY.replace("night = 2027-01-04", "night = 2027-01-05"),
            "must precede",
        ),
    ] {
        let root = fixture(SCHEDULE);
        write(root.path(), "2027.toml", &bad);
        let error = TradingCalendar::load(root.path()).unwrap_err().to_string();
        assert!(error.contains(expected), "{expected}: {error}");
    }
}

#[test]
fn cli_checks_and_queries_the_same_files_as_the_adapter() {
    let binary = env!("CARGO_BIN_EXE_ctp-calendar");
    let run = |args: &[&str]| {
        Command::new(binary)
            .args(["--root", FIXTURE])
            .args(args)
            .output()
            .unwrap()
    };
    assert!(
        run(&[
            "check",
            "--coverage",
            "SHFE",
            "RB",
            "2026-10-08",
            "2026-10-12"
        ])
        .status
        .success()
    );
    assert!(
        !run(&[
            "check",
            "--coverage",
            "SHFE",
            "RB",
            "2026-10-12",
            "2026-10-13"
        ])
        .status
        .success()
    );
    let result = run(&["at", "SHFE", "RB", "2026-10-09T21:00:00+08:00"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let output = String::from_utf8(result.stdout).unwrap();
    assert!(
        output.contains("2026-10-12") && output.contains("Continuous"),
        "{output}"
    );
}

// Reference reads the synthetic dates, assignment switch and phase definitions
// directly. It builds no civil candidate index and never calls the compiler.
fn reference_phases(days: &[(Date, Option<Date>)]) -> Vec<TradingSession> {
    let mut phases = Vec::new();
    for &(day, night) in days {
        let mut phase = |start_date, start, end_date, end, kind| {
            phases.push(TradingSession {
                trading_day: day,
                start: ts(&format!("{start_date}T{start}+08:00")),
                end: ts(&format!("{end_date}T{end}+08:00")),
                phase: kind,
            });
        };
        if day < date("2027-01-05") {
            if let Some(night) = night {
                let tomorrow = night.checked_add(Span::new().days(1)).unwrap();
                phase(
                    night,
                    "21:00:00",
                    tomorrow,
                    "00:00:00",
                    TradingPhase::Continuous,
                );
                phase(
                    tomorrow,
                    "00:00:00",
                    tomorrow,
                    "02:30:00",
                    TradingPhase::Continuous,
                );
            } else {
                phase(
                    day,
                    "08:59:00",
                    day,
                    "09:00:00",
                    TradingPhase::AuctionMatching,
                );
            }
        }
        phase(day, "09:00:00", day, "15:00:00", TradingPhase::Continuous);
    }
    phases
}

#[test]
fn compiled_queries_match_linear_reference_at_boundaries_and_random_times() {
    let start = date("2026-12-30");
    let end = date("2027-01-07");
    let days = [
        (date("2026-12-31"), None),
        (date("2027-01-04"), Some(date("2026-12-31"))),
        (date("2027-01-05"), Some(date("2027-01-04"))),
        (date("2027-01-07"), None),
    ];
    let root = fixture(SCHEDULE);
    write(root.path(), "2026.toml", DECEMBER);
    write(root.path(), "2027.toml", JANUARY);
    let calendar = TradingCalendar::load(root.path()).unwrap();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let reference = reference_phases(&days);
    let midnight = |day| ts(&format!("{day}T00:00:00+08:00")).as_u64();
    let known = |day: Date| {
        (start..=end).contains(&day)
            && [day.checked_sub(Span::new().days(1)).unwrap(), day]
                .into_iter()
                .all(|night| {
                    days.iter().any(|&(trading_day, origin)| {
                        origin == Some(night)
                            || (trading_day > night
                                && night.checked_add(Span::new().days(1)).unwrap() >= start)
                    })
                })
    };
    let natural_date = |timestamp: u64| {
        Timestamp::from_nanosecond(i128::from(timestamp))
            .unwrap()
            .to_zoned(jiff::tz::TimeZone::fixed(
                jiff::tz::Offset::from_hours(8).unwrap(),
            ))
            .date()
    };
    let covered_between = |from: Date, to: Date| {
        from.series(Span::new().days(1))
            .take_while(|&day| day <= to)
            .all(known)
    };

    let mut probes = Vec::new();
    for phase in &reference {
        for endpoint in [phase.start, phase.end] {
            probes.extend([
                endpoint.as_u64() - 1,
                endpoint.as_u64(),
                endpoint.as_u64() + 1,
            ]);
        }
    }
    let mut seed = 23_u64;
    let from = midnight(date("2026-12-29"));
    let width = midnight(date("2027-01-09")) - from;
    for _ in 0..1000 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        probes.push(from + seed % width);
    }
    probes.reverse();
    for number in probes {
        let t = UnixNanos::new(number);
        let day = natural_date(number);
        let lookup = exchange.session_at("AU", t);
        let previous = exchange.previous_session("AU", t);
        let next = exchange.next_session("AU", t);
        if !known(day) {
            assert_eq!(lookup, Err(OutOfCoverage), "{t}");
            assert_eq!(previous, Err(OutOfCoverage), "{t}");
            assert_eq!(next, Err(OutOfCoverage), "{t}");
            continue;
        }
        let expected = reference
            .iter()
            .find(|phase| phase.start <= t && t < phase.end);
        assert_eq!(lookup, Ok(expected), "{t}");
        let expected_previous = reference
            .iter()
            .filter(|phase| {
                phase.end <= t && covered_between(natural_date(phase.end.as_u64() - 1), day)
            })
            .max_by_key(|phase| phase.end);
        let expected_next = reference
            .iter()
            .filter(|phase| {
                phase.start > t && covered_between(day, natural_date(phase.start.as_u64()))
            })
            .min_by_key(|phase| phase.start);
        assert_eq!(previous, expected_previous.ok_or(OutOfCoverage), "{t}");
        assert_eq!(next, expected_next.ok_or(OutOfCoverage), "{t}");
        if let Some(phase) = lookup.unwrap() {
            assert!(
                exchange
                    .sessions("AU", phase.trading_day)
                    .unwrap()
                    .iter()
                    .any(|candidate| std::ptr::eq(phase, candidate))
            );
        }
    }
}

#[test]
fn production_2026_covers_all_six_ctp_exchanges() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("config/calendar");
    let calendar = TradingCalendar::load(&root).unwrap();
    let cases = [
        (CtpExchange::Shfe, "RB", 8),
        (CtpExchange::Ine, "SC", 8),
        (CtpExchange::Dce, "L-F", 8),
        (CtpExchange::Czce, "UR", 5),
        (CtpExchange::Cffex, "T", 4),
        (CtpExchange::Gfex, "SI", 5),
    ];

    for (venue, product, expected_sessions) in cases {
        let exchange = calendar.exchange(venue).unwrap();
        assert_eq!(
            exchange
                .trading_days(date("2026-01-01"), date("2026-12-31"))
                .unwrap()
                .len(),
            242,
            "{venue}"
        );
        assert_eq!(
            exchange
                .sessions(product, date("2026-10-27"))
                .unwrap()
                .len(),
            expected_sessions,
            "{venue} {product}"
        );
    }
}

#[test]
fn production_2026_auction_phases_are_cross_exchange_and_at_boundaries() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("config/calendar");
    let calendar = TradingCalendar::load(&root).unwrap();
    let day_auctions = [
        (CtpExchange::Shfe, "RB"),
        (CtpExchange::Ine, "EC"),
        (CtpExchange::Dce, "JD"),
        (CtpExchange::Czce, "UR"),
        (CtpExchange::Gfex, "SI"),
    ];
    for (venue, product) in day_auctions {
        let exchange = calendar.exchange(venue).unwrap();
        let opening = exchange
            .session_at(product, ts("2026-10-27T08:55:00+08:00"))
            .unwrap()
            .unwrap();
        assert_eq!(
            opening.phase,
            TradingPhase::AuctionOrdering,
            "{venue} {product}"
        );
        assert_eq!(opening.trading_day, date("2026-10-27"));
        let matching = exchange
            .session_at(product, ts("2026-10-27T08:59:00+08:00"))
            .unwrap()
            .unwrap();
        assert_eq!(
            matching.phase,
            TradingPhase::AuctionMatching,
            "{venue} {product}"
        );
        assert_eq!(matching.end, ts("2026-10-27T09:00:00+08:00"));
    }

    let cffex = calendar.exchange(CtpExchange::Cffex).unwrap();
    let opening = cffex
        .session_at("IF", ts("2026-10-27T09:25:00+08:00"))
        .unwrap()
        .unwrap();
    assert_eq!(opening.phase, TradingPhase::AuctionOrdering);
    assert_eq!(opening.end, ts("2026-10-27T09:29:00+08:00"));
    let matching = cffex
        .session_at("IF", ts("2026-10-27T09:29:00+08:00"))
        .unwrap()
        .unwrap();
    assert_eq!(matching.phase, TradingPhase::AuctionMatching);
    assert_eq!(matching.end, ts("2026-10-27T09:30:00+08:00"));

    let night_auctions = [
        (CtpExchange::Shfe, "RB"),
        (CtpExchange::Ine, "SC"),
        (CtpExchange::Dce, "A"),
        (CtpExchange::Czce, "CF"),
    ];
    for (venue, product) in night_auctions {
        let exchange = calendar.exchange(venue).unwrap();
        let opening = exchange
            .session_at(product, ts("2026-10-26T20:55:00+08:00"))
            .unwrap()
            .unwrap();
        assert_eq!(
            opening.phase,
            TradingPhase::AuctionOrdering,
            "{venue} {product}"
        );
        assert_eq!(opening.trading_day, date("2026-10-27"));
        let matching = exchange
            .session_at(product, ts("2026-10-26T20:59:00+08:00"))
            .unwrap()
            .unwrap();
        assert_eq!(
            matching.phase,
            TradingPhase::AuctionMatching,
            "{venue} {product}"
        );
        assert_eq!(matching.end, ts("2026-10-26T21:00:00+08:00"));
    }
}

#[test]
fn production_shfe_2026_uses_published_holidays_and_night_assignments() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("config/calendar");
    let calendar = TradingCalendar::load(&root).unwrap();
    let shfe = calendar.exchange(CtpExchange::Shfe).unwrap();
    let start = date("2026-01-01");
    let end = date("2026-12-31");
    let days = shfe.trading_days(start, end).unwrap();
    assert_eq!(days.len(), 242);
    assert_eq!(days.first(), Some(&date("2026-01-05")));
    assert_eq!(days.last(), Some(&end));
    for weekend in [
        "2026-02-14",
        "2026-02-28",
        "2026-05-09",
        "2026-09-20",
        "2026-10-10",
    ] {
        assert_eq!(shfe.is_trading_day(date(weekend)), Ok(false));
    }
    for product in ["RB", "HC", "BU"] {
        assert_eq!(
            shfe.validate_coverage(product, start, date("2026-12-30")),
            Ok(())
        );
        assert_eq!(
            shfe.validate_coverage(product, end, end),
            Err(OutOfCoverage)
        );
        assert_eq!(shfe.sessions(product, end).unwrap().len(), 8);
        for (cancelled, reopen, next) in [
            ("2026-02-13", "2026-02-24", "2026-02-25"),
            ("2026-04-03", "2026-04-07", "2026-04-08"),
            ("2026-04-30", "2026-05-06", "2026-05-07"),
            ("2026-06-18", "2026-06-22", "2026-06-23"),
            ("2026-09-24", "2026-09-28", "2026-09-29"),
            ("2026-09-30", "2026-10-08", "2026-10-09"),
        ] {
            assert_eq!(
                shfe.session_at(product, ts(&format!("{cancelled}T21:00:00+08:00"))),
                Ok(None)
            );
            assert_eq!(shfe.next_trading_day(date(cancelled)), Ok(date(reopen)));
            let auction = shfe
                .session_at(product, ts(&format!("{reopen}T08:55:00+08:00")))
                .unwrap()
                .unwrap();
            assert_eq!(auction.phase, TradingPhase::AuctionOrdering);
            assert_eq!(auction.trading_day, date(reopen));
            let evening = shfe
                .session_at(product, ts(&format!("{reopen}T21:00:00+08:00")))
                .unwrap()
                .unwrap();
            assert_eq!(evening.trading_day, date(next));
        }
        let friday = shfe
            .session_at(product, ts("2026-10-09T21:00:00+08:00"))
            .unwrap()
            .unwrap();
        assert_eq!(friday.trading_day, date("2026-10-12"));
        assert_eq!(friday.end, ts("2026-10-09T23:00:00+08:00"));
        assert_eq!(shfe.session_at(product, friday.end), Ok(None));
        assert_eq!(shfe.sessions(product, days[0]).unwrap().len(), 5);
        let nights = days
            .iter()
            .filter(|&&day| shfe.sessions(product, day).unwrap().len() == 8)
            .count();
        assert_eq!(nights, 235);
    }
}
