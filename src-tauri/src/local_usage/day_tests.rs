use super::*;
use chrono::{DateTime, FixedOffset, Utc};

#[test]
fn day_keys_keep_offsets_extreme_local_dates_and_signed_years() {
    let times = [
        DateTime::<Utc>::MIN_UTC.timestamp_millis(),
        DateTime::<Utc>::MAX_UTC.timestamp_millis(),
        -1,
        0,
        1,
        1_797_314_400_999,
        i64::MIN,
        i64::MAX,
    ];
    for seconds in [-86399, -3600, 0, 19800, 28800, 86399] {
        let zone = FixedOffset::east_opt(seconds).unwrap();
        let compare = |time| {
            let wanted = zone
                .timestamp_millis_opt(time)
                .single()
                .map(|v| v.format("%Y-%m-%d").to_string());
            assert_eq!(date_key(time, &zone), wanted, "{seconds} {time}");
        };
        for value in times {
            compare(value);
        }
        for year in [-10_001, -1, 0, 1, 999, 9999, 10000, 20000] {
            let first = Utc.with_ymd_and_hms(year, 1, 1, 0, 0, 0).unwrap();
            for delta in [-86_400_001, -1, 0, 1, 86_400_001] {
                compare(first.timestamp_millis() + delta);
            }
        }
    }
}

#[test]
fn repeated_amounts_include_first_zero_for_each_day_and_model() {
    let mut totals = UsageAggregator::default();
    let zone = FixedOffset::east_opt(19800).unwrap();
    let midnight = zone
        .with_ymd_and_hms(2026, 9, 1, 0, 0, 0)
        .unwrap()
        .timestamp_millis();
    for (offset, model, n) in [
        (-1, "one", 0),
        (0, "one", 3),
        (3, "one", 5),
        (1, "two", 0),
        (9, "one", 7),
    ] {
        let event = UsageEvent {
            ts_ms: midnight + offset,
            model: model.to_string(),
            tokens: 2 * n,
            cache_read: n / 2,
            input_total: n,
            history: Default::default(),
        };
        totals.add(&event, &zone);
    }
    assert_eq!(totals.events, 5);
    assert_eq!(totals.last_event_at, Some(midnight + 9));
    assert_eq!(totals.by_date.len(), 2);
    assert_eq!(totals.by_date["2026-08-31"], 0);
    assert_eq!(totals.by_date["2026-09-01"], 30);
    assert_eq!(totals.by_date_model["2026-09-01"]["one"], 30);
    assert_eq!(totals.by_date_model["2026-09-01"]["two"], 0);
    assert_eq!(totals.by_date_input["2026-09-01"], 15);
    assert_eq!(totals.by_date_cache_read["2026-09-01"], 6);
    for values in [&totals.by_date_input, &totals.by_date_cache_read] {
        assert_eq!(values["2026-08-31"], 0);
    }
}
