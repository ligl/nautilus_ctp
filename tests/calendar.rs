use std::{fs, path::Path};

use nautilus_ctp::calendar::{self, Environment};

const BASE: &str = "config/calendar/shfe-2026.toml";
const EMPTY: &str = "config/calendar/production-overrides.toml";
const REPAIR: &str = r#"
environment = "production"

[[revisions]]
exchange = "SHFE"
product = "rb"
symbol = "rb2701"
trading_day = "2026-10-08"
source = "controlled override fixture"
operator = "test-operator"
reason = "temporary close before the afternoon segment"

[[revisions.segments]]
start = "2026-10-08T09:00:00"
end = "2026-10-08T10:15:00"
auction_start = "2026-10-08T08:55:00"

[[revisions.segments]]
start = "2026-10-08T10:30:00"
end = "2026-10-08T11:30:00"
"#;

#[test]
fn reads_shfe_holiday_night_auction_and_makeup_weekend() {
    let cal = calendar::compile(Path::new(BASE), Path::new(EMPTY)).unwrap();
    assert_eq!(cal.environment(), Environment::Production);
    for date in ["2026-10-01", "2026-10-07", "2026-10-10"] {
        assert!(
            cal.segments("SHFE", "rb2701", date.parse().unwrap())
                .unwrap()
                .is_empty()
        );
    }
    let reopening = cal
        .segments("SHFE", "rb2701", "2026-10-08".parse().unwrap())
        .unwrap();
    assert_eq!(reopening.len(), 3);
    assert_eq!(
        reopening[0].opens_at(),
        "2026-10-08T08:55:00".parse().unwrap()
    );
    let segment_at = |timestamp: &str| {
        cal.segment_at("SHFE", "rb2701", timestamp.parse().unwrap())
            .unwrap()
    };
    let day = "2026-10-08".parse().unwrap();
    assert_eq!(segment_at("2026-10-08T10:15:00"), Some((day, 0)));
    assert_eq!(segment_at("2026-10-08T10:15:00.001"), None);
    assert_eq!(segment_at("2026-10-08T10:30:00"), Some((day, 1)));
    assert_eq!(
        segment_at("2026-10-08T21:30:00"),
        Some(("2026-10-09".parse().unwrap(), 0))
    );
    let ordinary = cal
        .segments("SHFE", "hc2701", "2026-10-09".parse().unwrap())
        .unwrap();
    assert_eq!(ordinary[0].start, "2026-10-08T21:00:00".parse().unwrap());
    let monday = cal
        .segments("SHFE", "bu2701", "2026-10-12".parse().unwrap())
        .unwrap();
    assert_eq!(monday[0].start, "2026-10-09T21:00:00".parse().unwrap());
    assert!(
        cal.segments("SHFE", "rb2701", "2027-01-01".parse().unwrap())
            .is_err()
    );
}

#[test]
fn scopes_manual_changes_publishes_atomically_and_recovers_after_failure() {
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("versions");
    let manual = directory.path().join("manual.toml");
    fs::write(&manual, REPAIR).unwrap();
    let base = calendar::compile(Path::new(BASE), Path::new(EMPTY)).unwrap();
    let baseline = calendar::publish(&output, &base).unwrap();
    let changed = calendar::compile(Path::new(BASE), &manual).unwrap();
    let day = "2026-10-08".parse().unwrap();
    assert_eq!(changed.segments("SHFE", "rb2701", day).unwrap().len(), 2);
    assert_eq!(changed.segments("SHFE", "rb2705", day).unwrap().len(), 3);
    let changes = changed.changes_since(&base).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].target, "SHFE.rb2701");
    assert_eq!(changes[0].trading_day, day);
    let revised = calendar::publish_if_changed(&output, &changed)
        .unwrap()
        .unwrap();
    assert_eq!(calendar::load_active(&output).unwrap().version, revised);
    assert!(
        calendar::publish_if_changed(&output, &changed)
            .unwrap()
            .is_none()
    );

    fs::write(output.join(format!("{revised}.json")), b"incomplete data").unwrap();
    assert_eq!(calendar::load_active(&output).unwrap().version, baseline);
    assert_eq!(calendar::publish(&output, &changed).unwrap(), revised);

    calendar::activate(&output, &baseline).unwrap();
    assert!(
        calendar::publish_if_changed(&output, &changed)
            .unwrap()
            .is_none()
    );
    assert_eq!(calendar::load_active(&output).unwrap().version, baseline);
    assert_eq!(
        calendar::load_version(&output, &revised).unwrap().version,
        revised
    );

    let (_, revision) = REPAIR.split_once("[[revisions]]").unwrap();
    let conflicting = format!("{REPAIR}\n[[revisions]]{revision}");
    fs::write(&manual, conflicting).unwrap();
    let error = calendar::compile(Path::new(BASE), &manual).unwrap_err();
    assert!(error.to_string().contains("conflicting revisions"));
    assert_eq!(calendar::load_active(&output).unwrap().version, baseline);
}
