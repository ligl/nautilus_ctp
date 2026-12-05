//! File-backed trading calendars shared by the publisher and the adapter.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs::{self, File},
    io::Write,
    path::Path,
};

use anyhow::{Context, Result, bail, ensure};
use jiff::civil::{Date, DateTime, Time, Weekday};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Environment {
    Production,
    Simulation,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    environment: Environment,
    from: Date,
    through: Date,
    profiles: Vec<Profile>,
    #[serde(default)]
    holidays: Vec<Holiday>,
    #[serde(default)]
    cancelled_nights: Vec<CancelledNight>,
    #[serde(default)]
    revisions: Vec<Revision>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    exchange: String,
    product: String,
    source: String,
    previous_trading_day: Date,
    day: Vec<Hours>,
    #[serde(default)]
    night: Vec<Hours>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Holiday {
    exchange: String,
    from: Date,
    through: Date,
    source: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CancelledNight {
    exchange: String,
    date: Date,
    source: String,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Hours {
    start: Time,
    end: Time,
    auction_start: Option<Time>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    exchange: String,
    product: String,
    symbol: Option<String>,
    trading_day: Date,
    source: String,
    operator: Option<String>,
    reason: String,
    segments: Vec<Segment>,
}

/// A continuous trade segment with an optional preceding auction.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Segment {
    pub start: DateTime,
    pub end: DateTime,
    pub auction_start: Option<DateTime>,
}

impl Segment {
    pub fn opens_at(self) -> DateTime {
        self.auction_start.unwrap_or(self.start)
    }
}

type Schedule = BTreeMap<Date, Vec<Segment>>;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manual {
    environment: Environment,
    revisions: Vec<Revision>,
}

/// A complete published calendar. A covered date without segments is closed.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Calendar {
    schema: u32,
    environment: Environment,
    from: Date,
    through: Date,
    schedules: BTreeMap<String, Schedule>,
    provenance: Provenance,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Provenance {
    templates: BTreeMap<String, String>,
    holidays: Vec<Holiday>,
    cancelled_nights: Vec<CancelledNight>,
    official: Vec<Revision>,
    manual: Vec<Revision>,
}

#[derive(Debug, Serialize)]
pub struct ChangedSchedule {
    pub target: String,
    pub trading_day: Date,
    pub before: Option<Vec<Segment>>,
    pub after: Option<Vec<Segment>>,
}

/// A validated revision and its immutable content identifier.
#[derive(Debug)]
pub struct Published {
    pub version: String,
    pub calendar: Calendar,
}

impl Calendar {
    pub fn environment(&self) -> Environment {
        self.environment
    }

    pub fn covers(&self, day: Date) -> bool {
        (self.from..=self.through).contains(&day)
    }

    pub fn covered_through(&self) -> Date {
        self.through
    }

    pub fn covered_from(&self) -> Date {
        self.from
    }

    pub fn changes_since(&self, previous: &Self) -> Result<Vec<ChangedSchedule>> {
        ensure!(
            self.environment == previous.environment,
            "cannot diff different calendar environments"
        );
        let targets: std::collections::BTreeSet<_> = self
            .schedules
            .keys()
            .chain(previous.schedules.keys())
            .collect();
        let mut changes = Vec::new();
        for target in targets {
            let (exchange, symbol) = target.split_once('.').context("invalid calendar target")?;
            let old = previous.schedule(exchange, symbol);
            let new = self.schedule(exchange, symbol);
            let days: std::collections::BTreeSet<_> = old
                .into_iter()
                .flat_map(BTreeMap::keys)
                .chain(new.into_iter().flat_map(BTreeMap::keys))
                .copied()
                .collect();
            for day in days {
                let before = previous.segments(exchange, symbol, day).ok();
                let after = self.segments(exchange, symbol, day).ok();
                if before != after {
                    changes.push(ChangedSchedule {
                        target: target.clone(),
                        trading_day: day,
                        before: before.map(<[Segment]>::to_vec),
                        after: after.map(<[Segment]>::to_vec),
                    });
                }
            }
        }
        Ok(changes)
    }

    pub fn segments(&self, exchange: &str, symbol: &str, day: Date) -> Result<&[Segment]> {
        ensure!(
            self.covers(day),
            "calendar does not cover trading day {day}"
        );
        let schedule = self
            .schedule(exchange, symbol)
            .with_context(|| format!("calendar has no profile for {exchange}.{symbol}"))?;
        Ok(schedule.get(&day).map_or(&[], Vec::as_slice))
    }

    /// Find the business day and segment index independently of the feed's date label.
    /// At a shared boundary, the opening segment takes precedence over the closing one.
    pub fn segment_at(
        &self,
        exchange: &str,
        symbol: &str,
        local: DateTime,
    ) -> Result<Option<(Date, usize)>> {
        let schedule = self
            .schedule(exchange, symbol)
            .with_context(|| format!("calendar has no profile for {exchange}.{symbol}"))?;
        let mut closing_segment = None;
        // A published segment cannot end on a civil date later than its business day.
        for (&day, segments) in schedule.range(local.date()..) {
            for (index, segment) in segments.iter().enumerate() {
                if local < segment.opens_at() {
                    return Ok(closing_segment);
                }
                if local < segment.end {
                    return Ok(Some((day, index)));
                }
                if local == segment.end {
                    closing_segment = Some((day, index));
                }
            }
        }
        Ok(closing_segment)
    }

    fn schedule(&self, exchange: &str, symbol: &str) -> Option<&Schedule> {
        self.schedules
            .get(&key(exchange, symbol))
            .or_else(|| self.schedules.get(&key(exchange, product_of(symbol))))
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.schema == 1,
            "unsupported calendar schema {}",
            self.schema
        );
        ensure!(self.from <= self.through, "invalid calendar coverage");
        ensure!(!self.schedules.is_empty(), "calendar has no profiles");
        for (name, schedule) in &self.schedules {
            let mut last_end = None;
            for (&day, segments) in schedule {
                ensure!(
                    self.covers(day),
                    "{name} has an out-of-range trading day {day}"
                );
                for &segment in segments {
                    ensure!(
                        segment.opens_at() <= segment.start
                            && segment.start < segment.end
                            && segment.end.date() <= day
                            && segment.start.date() <= day,
                        "{name} has an invalid segment for {day}: {segment:?}"
                    );
                    ensure!(
                        last_end.is_none_or(|end| end <= segment.opens_at()),
                        "{name} has overlapping or unordered segments for {day}"
                    );
                    last_end = Some(segment.end);
                }
            }
        }
        Ok(())
    }
}

fn product_of(symbol: &str) -> &str {
    symbol.trim_end_matches(|character: char| character.is_ascii_digit())
}

fn key(exchange: &str, product_or_symbol: &str) -> String {
    format!(
        "{}.{}",
        exchange.to_ascii_uppercase(),
        product_or_symbol.to_ascii_lowercase()
    )
}

fn business_day(date: Date) -> bool {
    !matches!(date.weekday(), Weekday::Saturday | Weekday::Sunday)
}

fn expand(hours: Hours, date: Date) -> Result<Segment> {
    let end_date = if hours.end < hours.start {
        date.tomorrow()?
    } else {
        date
    };
    Ok(Segment {
        start: DateTime::from_parts(date, hours.start),
        end: DateTime::from_parts(end_date, hours.end),
        auction_start: hours
            .auction_start
            .map(|time| DateTime::from_parts(date, time)),
    })
}

fn regular_schedule(input: &Input, profile: &Profile) -> Result<Schedule> {
    ensure!(
        profile.previous_trading_day < input.from
            && business_day(profile.previous_trading_day)
            && !profile.day.is_empty()
            && !profile.source.trim().is_empty(),
        "invalid template for {}.{}",
        profile.exchange,
        profile.product
    );
    let closed = |date| {
        input.holidays.iter().any(|holiday| {
            holiday.exchange.eq_ignore_ascii_case(&profile.exchange)
                && (holiday.from..=holiday.through).contains(&date)
        })
    };
    ensure!(
        !closed(profile.previous_trading_day),
        "previous trading day is closed"
    );
    let mut previous = profile.previous_trading_day;
    let mut schedule = BTreeMap::new();
    let mut date = input.from;
    loop {
        if business_day(date) && !closed(date) {
            let mut segments = Vec::new();
            if !input.cancelled_nights.iter().any(|night| {
                night.exchange.eq_ignore_ascii_case(&profile.exchange) && night.date == previous
            }) {
                for &hours in &profile.night {
                    segments.push(expand(hours, previous)?);
                }
            }
            for &hours in &profile.day {
                segments.push(expand(hours, date)?);
            }
            segments.sort_by_key(|segment| segment.opens_at());
            schedule.insert(date, segments);
            previous = date;
        }
        if date == input.through {
            break;
        }
        date = date.tomorrow()?;
    }
    Ok(schedule)
}

fn apply_revisions(
    schedules: &mut BTreeMap<String, Schedule>,
    revisions: &[Revision],
    from: Date,
    through: Date,
    manual: bool,
) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    // Product changes are inherited by existing exact-contract schedules before contract changes.
    for revision in revisions
        .iter()
        .filter(|r| r.symbol.is_none())
        .chain(revisions.iter().filter(|r| r.symbol.is_some()))
    {
        ensure!(
            (from..=through).contains(&revision.trading_day)
                && !revision.source.trim().is_empty()
                && !revision.reason.trim().is_empty()
                && (!manual
                    || revision
                        .operator
                        .as_ref()
                        .is_some_and(|op| !op.trim().is_empty())),
            "revision must have a covered date, source and reason; manual revisions require an operator"
        );
        let profile = key(&revision.exchange, &revision.product);
        ensure!(
            schedules.contains_key(&profile),
            "unknown calendar profile {profile}"
        );
        let target = if let Some(symbol) = &revision.symbol {
            ensure!(
                product_of(symbol).eq_ignore_ascii_case(&revision.product)
                    && !symbol.eq_ignore_ascii_case(&revision.product),
                "contract {symbol} does not belong to {profile}"
            );
            let contract = key(&revision.exchange, symbol);
            if !schedules.contains_key(&contract) {
                schedules.insert(contract.clone(), schedules[&profile].clone());
            }
            contract
        } else {
            profile.clone()
        };
        ensure!(
            seen.insert((target.clone(), revision.trading_day)),
            "conflicting revisions for {target} on {}",
            revision.trading_day
        );
        let mut segments = revision.segments.clone();
        segments.sort_by_key(|segment| segment.opens_at());
        if revision.symbol.is_some() {
            schedules
                .get_mut(&target)
                .unwrap()
                .insert(revision.trading_day, segments);
        } else {
            for (name, days) in schedules.iter_mut() {
                if name == &profile
                    || name.strip_prefix(&profile).is_some_and(|suffix| {
                        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
                    })
                {
                    days.insert(revision.trading_day, segments.clone());
                }
            }
        }
    }
    Ok(())
}

fn build(input: Input, manual: Manual) -> Result<Calendar> {
    ensure!(
        input.environment == manual.environment,
        "manual environment does not match calendar"
    );
    ensure!(input.from <= input.through, "invalid calendar coverage");
    let known_exchange = |exchange: &str| {
        input
            .profiles
            .iter()
            .any(|profile| profile.exchange.eq_ignore_ascii_case(exchange))
    };
    for holiday in &input.holidays {
        ensure!(
            known_exchange(&holiday.exchange)
                && holiday.from <= holiday.through
                && !holiday.source.trim().is_empty(),
            "invalid holiday for {}",
            holiday.exchange
        );
    }
    for night in &input.cancelled_nights {
        ensure!(
            known_exchange(&night.exchange) && !night.source.trim().is_empty(),
            "invalid night cancellation for {}",
            night.exchange
        );
    }
    let mut schedules = BTreeMap::new();
    let mut templates = BTreeMap::new();
    for profile in &input.profiles {
        ensure!(
            !profile.exchange.is_empty()
                && profile
                    .exchange
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric())
                && !profile.product.is_empty()
                && profile
                    .product
                    .bytes()
                    .all(|byte| byte.is_ascii_alphabetic()),
            "calendar profile requires an exchange and alphabetic product"
        );
        let name = key(&profile.exchange, &profile.product);
        let schedule = regular_schedule(&input, profile)?;
        ensure!(
            schedules.insert(name.clone(), schedule).is_none(),
            "duplicate profile {name}"
        );
        templates.insert(name, profile.source.clone());
    }
    apply_revisions(
        &mut schedules,
        &input.revisions,
        input.from,
        input.through,
        false,
    )?;
    apply_revisions(
        &mut schedules,
        &manual.revisions,
        input.from,
        input.through,
        true,
    )?;
    let calendar = Calendar {
        schema: 1,
        environment: input.environment,
        from: input.from,
        through: input.through,
        schedules,
        provenance: Provenance {
            templates,
            holidays: input.holidays,
            cancelled_nights: input.cancelled_nights,
            official: input.revisions,
            manual: manual.revisions,
        },
    };
    calendar.validate()?;
    Ok(calendar)
}

/// Validate and expand the editable TOML inputs.
pub fn compile(base: &Path, overrides: &Path) -> Result<Calendar> {
    let input = toml::from_str(&fs::read_to_string(base)?)
        .with_context(|| format!("invalid calendar source {}", base.display()))?;
    let manual = toml::from_str(&fs::read_to_string(overrides)?)
        .with_context(|| format!("invalid manual revisions {}", overrides.display()))?;
    build(input, manual)
}

fn version_of(bytes: &[u8]) -> String {
    let mut version = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(version, "{byte:02x}").expect("writing to a string cannot fail");
    }
    version
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let directory = path
        .parent()
        .context("calendar file has no parent directory")?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    #[cfg(unix)]
    File::open(directory)?.sync_all()?;
    Ok(())
}

/// Publish exactly one complete immutable version before updating the index.
pub fn publish(directory: &Path, calendar: &Calendar) -> Result<String> {
    publish_inner(directory, calendar, false, false).map(|(_, version)| version)
}

/// Publish a new input revision while preserving an explicit activation on unchanged input.
pub fn publish_if_changed(directory: &Path, calendar: &Calendar) -> Result<Option<String>> {
    let (changed, version) = publish_inner(directory, calendar, true, false)?;
    Ok(changed.then_some(version))
}

fn publish_inner(
    directory: &Path,
    calendar: &Calendar,
    only_changed: bool,
    activation: bool,
) -> Result<(bool, String)> {
    fs::create_dir_all(directory)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(directory.join("publish.lock"))?;
    lock.try_lock()
        .context("another calendar publisher holds the lock")?;

    let active = load_index(directory, "current").ok();
    let previous = active.as_ref();
    let fallback = if previous.is_none() {
        load_index(directory, "previous").ok()
    } else {
        None
    };
    let previous = previous.or(fallback.as_ref());
    if let Some(previous) = &previous {
        ensure!(
            previous.calendar.environment == calendar.environment,
            "cannot publish a different environment into an existing calendar directory"
        );
    }
    let data = serde_json::to_vec_pretty(calendar)?;
    let version = version_of(&data);
    let source = directory.join("source");
    if only_changed
        && active.is_some()
        && fs::read_to_string(&source).is_ok_and(|current| current == version)
    {
        return Ok((false, version));
    }
    let file = directory.join(format!("{version}.json"));
    if fs::read(&file).ok().as_deref() != Some(&data) {
        atomic_write(&file, &data)?;
    }
    if let Some(previous) = previous.filter(|previous| previous.version != version) {
        atomic_write(&directory.join("previous"), previous.version.as_bytes())?;
    }
    atomic_write(&directory.join("current"), version.as_bytes())?;
    if !activation {
        atomic_write(&source, version.as_bytes())?;
    }
    Ok((true, version))
}

/// Load a specific immutable version for a reproducible replay.
pub fn load_version(directory: &Path, version: &str) -> Result<Published> {
    ensure!(
        version.len() == 64 && version.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "invalid calendar version identifier"
    );
    let bytes = fs::read(directory.join(format!("{version}.json")))?;
    ensure!(
        version_of(&bytes) == version,
        "calendar content checksum mismatch"
    );
    let calendar: Calendar = serde_json::from_slice(&bytes)?;
    calendar.validate()?;
    Ok(Published {
        version: version.to_owned(),
        calendar,
    })
}

fn load_index(directory: &Path, name: &str) -> Result<Published> {
    let version = fs::read_to_string(directory.join(name))
        .with_context(|| format!("reading calendar index {name}"))?;
    load_version(directory, version.trim())
}

pub fn current_version(directory: &Path) -> std::io::Result<String> {
    fs::read_to_string(directory.join("current")).map(|value| value.trim().to_owned())
}

/// Load the active revision, recovering the previous valid one after a failed publication.
pub fn load_active(directory: &Path) -> Result<Published> {
    load_index(directory, "current").or_else(|current| {
        load_index(directory, "previous")
            .with_context(|| format!("invalid active calendar: {current:#}"))
    })
}

/// Repoint the active index to a previously validated version.
pub fn activate(directory: &Path, version: &str) -> Result<()> {
    let selected = load_version(directory, version)?;
    let (_, activated) = publish_inner(directory, &selected.calendar, false, true)?;
    if activated != version {
        bail!("calendar uses a different serialization version");
    }
    Ok(())
}
