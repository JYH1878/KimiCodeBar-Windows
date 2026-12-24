//! Current Kimi subscription policy and representative scale checks.
use kimicodebar::kimi::web::parse_membership_level;
use kimicodebar::quota::{needs_low_warning, parse_usage};
use kimicodebar::quota_assistant::{Ledger, Sample, WindowKind};

#[test]
fn personal_kimi_does_not_reactivate_legacy_weekly_rows() {
    for json in [
        include_str!("fixtures/usages_real_sanitized.json"),
        r#"{"usage":{"limit":"100","resetTime":"2027-01-01T00:00:00Z"}}"#,
        r#"{"usage":{"limit":"100","used":"100"},"usages":{"limit_7d":{"used_ratio":1}}}"#,
    ] {
        let q = parse_usage(json).unwrap();
        assert!(q.weekly.is_none());
        assert!(!needs_low_warning(&q, 20.0));
    }
}

#[test]
fn title_survives_reused_legacy_membership_enum() {
    let json = r#"{"subscription":{"goods":{"title":" Plus ","membershipLevel":"LEVEL_BASIC"}}}"#;
    assert_eq!(parse_membership_level(json).as_deref(), Some("Plus"));
    assert_eq!(
        parse_membership_level(r#"{"subscribed":false,"subscription":{"goods":{"title":"Pro"}}}"#),
        None
    );
}

#[test]
fn ratio_five_hour_uses_remaining_semantics_without_fabricating_counts() {
    let q = parse_usage(
        r#"{"usages":{"limit_5h":{"used_ratio":"0.95","reset_time":"2027-01-01T12:00:00Z"}}}"#,
    )
    .unwrap();
    assert_eq!(q.five_hour.as_ref().unwrap().percent_remaining, 5.0);
    assert!(needs_low_warning(&q, 20.0));
    assert_eq!(
        serde_json::to_value(q).unwrap()["five_hour"]["ratio_only"],
        true
    );
}

#[test]
fn real_long_windows_offer_a_budget_even_on_first_sample_and_never_hourly_eta() {
    let now = 1_797_908_828;
    for (kind, reset, baseline, used, expected) in [
        (WindowKind::Weekly, 1_798_433_787, 0.0, 2.0, 16.129),
        (WindowKind::Monthly, 1_800_420_997, 0.77, 1.49, 3.388),
    ] {
        let mut ledger = Ledger::default();
        for (ago, value) in [(1386, baseline), (243, used), (0, used)] {
            let at = now - ago;
            let reading = Sample {
                at,
                reset,
                used: value,
                limit: 100.0,
                remaining: 100.0 - value,
            };
            ledger.observe_prediction(kind, Some(reading), at, None);
            let e = ledger.estimates(at, 240).remove(0);
            assert!(!e.before_reset && e.exhaust_at.is_none() && e.rate_pph.is_none());
            let wire = serde_json::to_value(e).unwrap();
            let budget = wire["daily_budget_pct"].as_f64().expect("daily reference");
            if ago == 0 {
                assert!((budget - expected).abs() < 0.002, "{budget}");
            }
        }
    }
}
#[test]
fn mixed_kimi_response_preserves_one_source_and_flags_the_conflict() {
    // Public API-key observation, September 2026, steipete/CodexBar#3694.
    // Reconstruct only the fields needed to exercise the current reader.
    let q=parse_usage(r#"{
        "limits":[{"window":{"duration":300},"detail":{"used":"25","limit":"100","remaining":"75","resetTime":"2026-09-16T20:15:44.757047Z"}}],
        "usages":{"limit_5h":{"used_ratio":0,"reset_time":"2026-09-16T20:15:44Z"},
          "limit_month_total":{"used_ratio":0.0056,"reset_time":"2026-10-17T00:00:00Z"},
          "limit_month_code":{"used_ratio":0,"reset_time":"2026-10-17T00:00:00Z"}}
    }"#).unwrap();
    let five = q.five_hour.unwrap();
    assert!(five.ratio_only && five.conflicting);
    assert_eq!(five.percent_remaining, 100.);
    assert_eq!(five.reset_time.unwrap().timestamp_subsec_millis(), 0);
    let month = q.usage_monthly.unwrap();
    assert!(!month.breakdown_unavailable);
    assert!((month.total_pct - 0.56).abs() < 1e-9);
    assert_eq!(month.code_pct, 0.);
}

#[test]
fn invalid_pools_do_not_imply_a_full_window_or_a_monthly_total() {
    for value in [
        r#""NaN""#,
        r#""Infinity""#,
        "null",
        "-0.01",
        "1.01",
        "true",
        r#""""#,
    ] {
        let input = format!(
            r#"{{"usages":{{"limit_5h":{{"used_ratio":{value}}},"limit_month_total":{{"used_ratio":{value}}},"limit_month_code":{{"used_ratio":0.5}}}}}}"#
        );
        let q = parse_usage(&input).unwrap();
        assert!(q.five_hour.is_none() && q.usage_monthly.is_none());
    }
    let q = parse_usage(
        r#"{"limits":[{"window":{"duration":300},"detail":{"used":"bad","limit":"100"}}]}"#,
    )
    .unwrap();
    assert!(q.five_hour.is_none());
}

#[test]
fn monthly_percentages_are_parts_of_one_budget_with_consistent_billing_periods() {
    let q=parse_usage(r#"{"usages":{"limit_month_total":{"used_ratio":"0.4"},"limit_month_code":{"used_ratio":"0.25"}}}"#).unwrap();
    let m = q.usage_monthly.unwrap();
    assert_eq!((m.total_pct, m.code_pct, m.kimi_pct), (40., 25., 15.));
    assert!(!m.breakdown_unavailable);
    for code in [
        r#"{"used_ratio":0.5}"#,
        r#"{"used_ratio":0.1,"reset_time":"2030-01-20T00:00:00Z"}"#,
        "null",
    ] {
        let input = format!(
            r#"{{"usages":{{"limit_month_total":{{"used_ratio":0.4}},"limit_month_code":{code}}}}}"#
        );
        let m = parse_usage(&input).unwrap().usage_monthly.unwrap();
        assert_eq!(m.total_pct, 40.);
        assert!(m.breakdown_unavailable);
    }
}

#[test]
fn budget_does_not_extrapolate_across_staleness_expiry_or_the_final_day() {
    use kimicodebar::quota_assistant::Estimate;
    let at = 1_800_000_000;
    let s = Sample {
        at,
        reset: at + 86400,
        used: 50.,
        limit: 100.,
        remaining: 50.,
    };
    let calculate = |s, now| Estimate::budget(WindowKind::Monthly, s, now, 300);
    assert_eq!(calculate(s, at).unwrap().daily_budget_pct, Some(50.));
    assert!(calculate(s, at + 1).is_none());
    assert!(calculate(s, at - 1).is_none());
    assert!(calculate(
        Sample {
            reset: at + 86400 * 2,
            ..s
        },
        at + 301
    )
    .is_none());
    assert!(calculate(s, s.reset).is_none());
    assert!(calculate(Sample { remaining: 0., ..s }, at).is_none());
    assert!(calculate(Sample { limit: 0., ..s }, at).is_none());
    assert!(calculate(
        Sample {
            remaining: f64::NAN,
            ..s
        },
        at
    )
    .is_none());
}

#[test]
fn ratio_roundoff_must_not_cross_an_equal_warning_threshold() {
    for used in 1..100 {
        let input = format!(
            r#"{{"usages":{{"limit_5h":{{"used_ratio":{}}}}}}}"#,
            used as f64 / 100.
        );
        let q = parse_usage(&input).unwrap();
        assert!(!needs_low_warning(&q, 100. - used as f64), "{used}");
        assert!(needs_low_warning(&q, 100. - used as f64 + 0.01));
    }
}

#[test]
fn retirement_is_not_an_outage_and_cannot_invent_a_recovery() {
    use kimicodebar::quota_assistant::notifications::{Event, NoticeState, Reading};
    let five = Reading {
        window: "five_hour",
        reset: Some(99),
        low: false,
        empty: false,
    };
    let week = Reading {
        window: "weekly",
        ..five
    };
    let mut state = NoticeState::default();
    state.observe(
        1,
        &[
            Reading {
                empty: true,
                low: true,
                ..five
            },
            week,
        ],
    );
    assert!(state.observe(2, &[five]).is_empty());
    let mut restored: NoticeState =
        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    restored.retire_weekly();
    assert_eq!(
        restored.observe(3, &[five]),
        vec![(Event::Recovered, "account")]
    );
    assert!(restored.observe(4, &[five]).is_empty());
    state = NoticeState::default();
    state.observe(
        1,
        &[
            five,
            Reading {
                empty: true,
                low: true,
                ..week
            },
        ],
    );
    state.retire_weekly();
    assert!(state.observe(2, &[five]).is_empty());
    assert_eq!(state.recovered_at, None);
    let mut old: NoticeState = serde_json::from_value(serde_json::json!({
        "claimed":[],"low":["weekly"],"recovery_checks":["weekly","five_hour"]
    }))
    .unwrap();
    old.retire_weekly();
    assert!(old.observe(3, &[five]).is_empty());
}
