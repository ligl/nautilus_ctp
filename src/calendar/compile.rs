use std::{
    collections::{BTreeMap, HashMap, hash_map::Entry},
    fs,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use jiff::{
    Span,
    civil::{Date, Time},
    tz::TimeZone,
};
use nautilus_core::{UnixNanos, datetime::get_timezone};

use crate::common::enums::CtpExchange;

use super::{
    CLOSED, CivilDayEntry, DAY_NS, ExchangeCalendar, ProductCalendar, SessionRange, TimeIndex,
    TradingCalendar, TradingSession, UNKNOWN,
    format::{
        self, AnnualFile, Phase, ProductAssignment, ScheduleCategory, ScheduleFile, TradingDay,
    },
};

pub(super) fn load(root: &Path) -> Result<TradingCalendar> {
    let mut directories = BTreeMap::new();
    for entry in fs::read_dir(root).with_context(|| format!("read {}", root.display()))? {
        let path = entry?.path();
        let exchange = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.parse::<CtpExchange>().ok());
        if let Some(exchange) = exchange {
            directories.insert(exchange.as_str(), (exchange, path));
        } else {
            ensure!(
                !path.join("schedule.toml").exists(),
                "unknown exchange directory {}",
                path.display()
            );
        }
    }
    let exchanges = directories
        .into_values()
        .map(|(exchange, path)| {
            compile_exchange(exchange, &path)
                .with_context(|| format!("calendar {}", path.display()))
        })
        .collect::<Result<Box<[_]>>>()?;
    Ok(TradingCalendar { exchanges })
}

fn compile_exchange(exchange: CtpExchange, path: &Path) -> Result<ExchangeCalendar> {
    let schedule_path = path.join("schedule.toml");
    let schedule: ScheduleFile = format::read(&schedule_path)?;
    let compile = || -> Result<ExchangeCalendar> {
        validate_header(exchange, schedule.schema_version, &schedule.exchange)?;
        let timezone = get_timezone(&schedule.timezone)
            .with_context(|| format!("invalid timezone {:?}", schedule.timezone))?;
        let assignments = validate_schedule(&schedule)?;
        let annual = read_annual_files(exchange, path)?;
        let (civil_start, civil_days, days) = index_dates(&annual)?;
        let time_index = compile_time_index(&timezone, civil_start, civil_days.len())?;
        let mut sessions = Vec::new();
        let mut shared = HashMap::new();
        let mut product_lookup = HashMap::with_capacity(assignments.len());
        let mut products = Vec::with_capacity(assignments.len());

        for (product, rules) in assignments {
            let mut rules = rules.into_iter().peekable();
            let mut ranges = Vec::with_capacity(days.len());
            for (index, day) in days.iter().enumerate() {
                while rules
                    .peek()
                    .is_some_and(|rule| rule.valid_until <= day.date)
                {
                    rules.next();
                }
                let range = if let Some(rule) =
                    rules.peek().filter(|rule| rule.valid_from <= day.date)
                {
                    match shared.entry((index, rule.schedule.as_str())) {
                        Entry::Occupied(entry) => *entry.get(),
                        Entry::Vacant(entry) => {
                            let start = checked_index(sessions.len())?;
                            expand(
                                day,
                                &schedule.schedules[&rule.schedule],
                                &timezone,
                                &mut sessions,
                            )
                            .with_context(|| {
                                format!("category {} on {} for {product}", rule.schedule, day.date)
                            })?;
                            let range = SessionRange {
                                start,
                                end: checked_index(sessions.len())?,
                            };
                            *entry.insert(range)
                        }
                    }
                } else {
                    SessionRange::UNKNOWN
                };
                ranges.push(range);
            }
            verify_product(product, &ranges, &sessions)?;
            product_lookup.insert(product.to_owned(), products.len());
            products.push(ProductCalendar {
                session_ranges: ranges.into_boxed_slice(),
            });
        }

        Ok(ExchangeCalendar {
            exchange,
            timezone: schedule.timezone.clone(),
            civil_start,
            civil_days: civil_days.into_boxed_slice(),
            time_index,
            trading_days: days.iter().map(|day| day.date).collect(),
            product_lookup,
            products: products.into_boxed_slice(),
            sessions: sessions.into_boxed_slice(),
        })
    };
    compile().with_context(|| format!("compile {}", schedule_path.display()))
}

fn validate_header(exchange: CtpExchange, version: u32, declared: &str) -> Result<()> {
    ensure!(version == 1, "unsupported schema_version {version}");
    ensure!(
        declared == exchange.as_str(),
        "exchange {declared:?} does not match directory {exchange}"
    );
    Ok(())
}

fn read_annual_files(exchange: CtpExchange, directory: &Path) -> Result<Vec<AnnualFile>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("toml")
            || path.file_name().is_some_and(|name| name == "schedule.toml")
        {
            continue;
        }
        let read = || -> Result<(i16, AnnualFile)> {
            let stem = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or_default();
            ensure!(
                stem.len() == 4 && stem.bytes().all(|byte| byte.is_ascii_digit()),
                "expected a YYYY.toml filename"
            );
            let year: i16 = stem.parse()?;
            let annual: AnnualFile = format::read(&path)?;
            validate_header(exchange, annual.schema_version, &annual.exchange)?;
            ensure!(
                annual.coverage_start.year() == year
                    && annual.coverage_end.year() == year
                    && annual.coverage_start <= annual.coverage_end,
                "invalid coverage {} through {} for {year}",
                annual.coverage_start,
                annual.coverage_end
            );
            let mut previous = None;
            for day in &annual.days {
                ensure!(
                    (annual.coverage_start..=annual.coverage_end).contains(&day.date),
                    "trading day {} outside declared coverage",
                    day.date
                );
                ensure!(
                    previous.is_none_or(|prior| prior < day.date),
                    "trading days must be unique and increasing at {}",
                    day.date
                );
                ensure!(
                    day.night.is_none_or(|night| night < day.date),
                    "night must precede {}",
                    day.date
                );
                previous = Some(day.date);
            }
            Ok((year, annual))
        };
        let (year, annual) = read().with_context(|| format!("annual facts {}", path.display()))?;
        files.insert(year, annual);
    }
    Ok(files.into_values().collect())
}

fn validate_schedule(schedule: &ScheduleFile) -> Result<BTreeMap<&str, Vec<&ProductAssignment>>> {
    for (name, category) in &schedule.schedules {
        validate_phases(&category.day, 0).with_context(|| format!("{name}.day"))?;
        if let Some(day) = &category.day_without_night {
            ensure!(
                !category.night.is_empty(),
                "{name}.day_without_night requires a night template"
            );
            validate_phases(day, 0).with_context(|| format!("{name}.day_without_night"))?;
        }
        if !category.night.is_empty() {
            validate_phases(&category.night, 1).with_context(|| format!("{name}.night"))?;
        }
    }
    let mut products: BTreeMap<&str, Vec<&ProductAssignment>> = BTreeMap::new();
    for rule in &schedule.assignments {
        ensure!(
            schedule.schedules.contains_key(&rule.schedule),
            "unknown schedule {:?}",
            rule.schedule
        );
        ensure!(
            rule.valid_from < rule.valid_until && !rule.products.is_empty(),
            "empty assignment for {} at {}",
            rule.schedule,
            rule.valid_from
        );
        for product in &rule.products {
            ensure!(
                !product.is_empty()
                    && product.bytes().all(|byte| {
                        byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'-'
                    })
                    && !product.starts_with('-')
                    && !product.ends_with('-')
                    && !product.contains("--"),
                "invalid normalized product {product:?}"
            );
            products.entry(product).or_default().push(rule);
        }
    }
    for (product, rules) in &mut products {
        rules.sort_unstable_by_key(|rule| rule.valid_from);
        for pair in rules.windows(2) {
            ensure!(
                pair[0].valid_until <= pair[1].valid_from,
                "overlapping assignments for {product} at {}",
                pair[1].valid_from
            );
        }
    }
    Ok(products)
}

fn validate_phases(phases: &[Phase], max_offset: u8) -> Result<()> {
    ensure!(!phases.is_empty(), "empty phase list");
    let mut previous = None;
    for phase in phases {
        let start = (phase.start_day_offset, phase.start);
        let end = (phase.end_day_offset, phase.end);
        ensure!(
            start.0 <= max_offset && end.0 <= max_offset,
            "invalid phase day offset"
        );
        ensure!(
            start < end && previous.is_none_or(|prior| prior <= start),
            "empty, unordered or overlapping phase at {}",
            phase.start
        );
        previous = Some(end);
    }
    Ok(())
}

fn index_dates(annual: &[AnnualFile]) -> Result<(Date, Vec<CivilDayEntry>, Vec<&TradingDay>)> {
    let Some(first) = annual.first() else {
        return Ok((Date::ZERO, Vec::new(), Vec::new()));
    };
    let days: Vec<_> = annual.iter().flat_map(|file| &file.days).collect();
    // Include the prior night slot needed by the first covered day and any explicit earlier night.
    let mut start = first.coverage_start.checked_sub(Span::new().days(1))?;
    if let Some(earliest_night) = days.iter().filter_map(|day| day.night).min() {
        start = start.min(earliest_night);
    }
    let last = annual.last().unwrap().coverage_end;
    let len = day_distance(start, last) + 1;
    checked_index(len)?;
    let mut civil = vec![
        CivilDayEntry {
            day: UNKNOWN,
            night: UNKNOWN
        };
        len
    ];
    for file in annual {
        for entry in &mut civil
            [day_distance(start, file.coverage_start)..=day_distance(start, file.coverage_end)]
        {
            entry.day = CLOSED;
        }
    }
    let mut previous = None;
    for (index, day) in days.iter().enumerate() {
        let trading_index = checked_index(index)?;
        civil[day_distance(start, day.date)].day = trading_index;
        if let Some(night) = day.night {
            let entry = &mut civil[day_distance(start, night)];
            ensure!(
                entry.night == UNKNOWN,
                "night {night} has multiple trading days, including {}",
                day.date
            );
            ensure!(
                previous.is_none_or(|prior| prior <= night),
                "night {night} for {} skips known trading day {}",
                day.date,
                previous.unwrap_or(day.date)
            );
            entry.night = trading_index;
        }
        previous = Some(day.date);
    }
    let mut proof_start = 0;
    for index in 0..civil.len() {
        match civil[index].day {
            UNKNOWN => proof_start = index,
            CLOSED => {}
            _ => {
                for entry in &mut civil[proof_start..index] {
                    if entry.night == UNKNOWN {
                        entry.night = CLOSED;
                    }
                }
                proof_start = index;
            }
        }
    }
    Ok((start, civil, days))
}

fn compile_time_index(timezone: &TimeZone, start: Date, len: usize) -> Result<TimeIndex> {
    if len == 0 {
        return Ok(TimeIndex::Fixed { first_midnight: 0 });
    }
    let midnight = |date: Date| {
        timezone
            .to_ambiguous_timestamp(date.at(0, 0, 0, 0))
            .unambiguous()
            .with_context(|| format!("cannot resolve local midnight {date}"))
    };
    let first = midnight(start)?;
    let last = midnight(start.checked_add(Span::new().days(i64::try_from(len)?))?)?;
    if timezone
        .following(first)
        .next()
        .is_none_or(|transition| transition.timestamp() >= last)
    {
        return Ok(TimeIndex::Fixed {
            first_midnight: first.as_nanosecond(),
        });
    }
    let mut boundaries = Vec::with_capacity(len + 1);
    for date in start.series(Span::new().days(1)).take(len + 1) {
        boundaries.push(midnight(date)?.as_nanosecond());
    }
    ensure!(
        boundaries.len() == len + 1 && boundaries.windows(2).all(|pair| pair[0] < pair[1]),
        "invalid civil time boundaries"
    );
    // An offset change may repeat hours within one date but must not return to an earlier date.
    for transition in timezone
        .following(first)
        .take_while(|transition| transition.timestamp() < last)
    {
        let at = transition.timestamp();
        let before = at.checked_sub(jiff::SignedDuration::from_nanos(1))?;
        ensure!(
            timezone.to_datetime(before).date() <= timezone.to_datetime(at).date(),
            "offset change repeats a civil date at {at}"
        );
    }
    Ok(TimeIndex::Variable {
        midnights: boundaries.into_boxed_slice(),
    })
}

fn expand(
    day: &TradingDay,
    category: &ScheduleCategory,
    timezone: &TimeZone,
    sessions: &mut Vec<TradingSession>,
) -> Result<()> {
    let first = sessions.len();
    let night = day.night.filter(|_| !category.night.is_empty());
    if let Some(night) = night {
        expand_phases(&category.night, night, day.date, timezone, sessions)?;
    }
    let day_template = if night.is_none() {
        category
            .day_without_night
            .as_deref()
            .unwrap_or(&category.day)
    } else {
        &category.day
    };
    expand_phases(day_template, day.date, day.date, timezone, sessions)?;
    ensure!(
        sessions[first..]
            .windows(2)
            .all(|pair| pair[0].end <= pair[1].start),
        "absolute phases overlap or night ends after day trading starts"
    );
    Ok(())
}

fn expand_phases(
    phases: &[Phase],
    anchor: Date,
    trading_day: Date,
    timezone: &TimeZone,
    sessions: &mut Vec<TradingSession>,
) -> Result<()> {
    let absolute = |time: Time, offset| -> Result<UnixNanos> {
        let local = anchor
            .checked_add(Span::new().days(i64::from(offset)))?
            .to_datetime(time);
        let timestamp = timezone
            .to_ambiguous_timestamp(local)
            .unambiguous()
            .with_context(|| format!("cannot resolve local phase endpoint {local}"))?;
        Ok(UnixNanos::from(
            u64::try_from(timestamp.as_nanosecond())
                .with_context(|| format!("phase endpoint {local} is outside UnixNanos"))?,
        ))
    };
    for phase in phases {
        let start = absolute(phase.start, phase.start_day_offset)?;
        let end = absolute(phase.end, phase.end_day_offset)?;
        ensure!(start < end, "phase is empty or reversed in absolute time");
        sessions.push(TradingSession {
            trading_day,
            start,
            end,
            phase: phase.phase,
        });
    }
    Ok(())
}

fn verify_product(
    product: &str,
    ranges: &[SessionRange],
    sessions: &[TradingSession],
) -> Result<()> {
    let mut ordered: Vec<_> = ranges
        .iter()
        .filter(|range| range.start != UNKNOWN)
        .flat_map(|range| &sessions[range.start as usize..range.end as usize])
        .collect();
    ordered.sort_unstable_by_key(|session| session.start);
    for pair in ordered.windows(2) {
        ensure!(
            pair[0].end <= pair[1].start,
            "overlapping absolute phases for {product} on {} and {}",
            pair[0].trading_day,
            pair[1].trading_day
        );
    }
    Ok(())
}

pub(super) fn day_distance(start: Date, date: Date) -> usize {
    (date.duration_since(start).as_secs() / (DAY_NS as i64 / 1_000_000_000)) as usize
}

fn checked_index(index: usize) -> Result<u32> {
    let index = u32::try_from(index).context("calendar index overflow")?;
    ensure!(
        index < CLOSED,
        "calendar index collides with reserved value"
    );
    Ok(index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_indices_exclude_both_reserved_markers() {
        assert_eq!(checked_index(CLOSED as usize - 1).unwrap(), CLOSED - 1);
        assert!(checked_index(CLOSED as usize).is_err());
        assert!(checked_index(UNKNOWN as usize).is_err());
    }
}
