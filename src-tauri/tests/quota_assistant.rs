use kimicodebar::quota_assistant::{Ledger, Sample, WindowKind};

fn sample(at: i64, reset: i64, used: f64) -> Sample {
    Sample {
        at,
        reset,
        used,
        limit: 100.0,
        remaining: 100.0 - used,
    }
}

#[test]
fn rollover_and_replay_preserve_observed_consumption() {
    let mut ledger = Ledger::default();
    let kind = WindowKind::FiveHour;
    for (at, reset, used) in [
        (100, 18100, 0.0),
        (18090, 18100, 25.0),
        (18100, 36100, 0.0),
        (36090, 36100, 15.0),
        (36120, 54100, 2.0),
    ] {
        ledger.observe(kind, Some(sample(at, reset, used)), at, Some(18000));
        ledger.observe(kind, Some(sample(at, reset, used)), at, Some(18000));
    }
    ledger.observe(kind, Some(sample(18090, 18100, 25.0)), 18090, Some(18000));
    assert_eq!(ledger.closed().len(), 2);
    assert_eq!(ledger.closed()[0].observed_used, 25.0);
    assert_eq!(ledger.closed()[1].observed_used, 15.0);
    assert!(!ledger.closed()[0].complete);
    let restored: Ledger = serde_json::from_str(&serde_json::to_string(&ledger).unwrap()).unwrap();
    assert_eq!(restored.closed(), ledger.closed());
}

#[test]
fn minute_samples_outlive_old_history_cap() {
    let mut ledger = Ledger::default();
    let kind = WindowKind::Weekly;
    let reset = 604900;
    for i in 0..10080 {
        let at = 100 + i * 60;
        ledger.observe(
            kind,
            Some(sample(at, reset, i as f64 / 120.0)),
            at,
            Some(604800),
        );
    }
    ledger.observe(
        kind,
        Some(sample(reset, reset + 604800, 0.0)),
        reset,
        Some(604800),
    );
    let window = &ledger.closed()[0];
    assert_eq!(window.samples, 10080);
    assert!(window.complete);
    assert!((window.observed_used - 83.9916667).abs() < 1e-6);
}

#[test]
fn forecast_uses_a_single_fresh_contiguous_window() {
    for hours in [1, 3] {
        let mut ledger = Ledger::default();
        let reset = 5600 + hours * 3600;
        let kind = WindowKind::FiveHour;
        for (at, used) in [(2000, 70.0), (3800, 75.0), (5600, 80.0)] {
            ledger.observe(kind, Some(sample(at, reset, used)), at, Some(18000));
        }
        let forecast = ledger.estimates(5600, 1800).remove(0);
        assert_eq!(forecast.rate_pph, Some(10.0));
        assert_eq!(forecast.exhaust_at, Some(12800));
        assert_eq!(forecast.before_reset, hours == 3);
        assert!(ledger.estimates(7401, 1800).is_empty());
        ledger.observe(kind, Some(sample(5630, reset, 60.0)), 5630, Some(18000));
        assert_eq!(ledger.estimates(5630, 1800)[0].exhaust_at, None);
    }
}

#[test]
fn outage_and_adjustments_never_bridge_forecast_segments() {
    let mut ledger = Ledger::default();
    let kind = WindowKind::FiveHour;
    for (at, used) in [(100, 70.0), (400, 74.0), (700, 80.0)] {
        ledger.observe(kind, Some(sample(at, 5100, used)), at, None);
    }
    assert!(ledger.estimates(700, 360)[0].before_reset);
    ledger.observe(kind, None, 900, None);
    assert!(ledger.estimates(900, 360).is_empty());
    ledger.observe(kind, Some(sample(940, 5100, 83.0)), 940, None);
    assert_eq!(ledger.estimates(940, 360)[0].rate_pph, None);
    let increased_limit = Sample {
        limit: 200.0,
        remaining: 110.0,
        ..sample(1000, 5100, 90.0)
    };
    ledger.observe(kind, Some(increased_limit), 1000, None);
    assert_eq!(ledger.estimates(1000, 360)[0].rate_pph, None);
    ledger.observe(kind, Some(sample(7000, 12000, 5.0)), 7000, None);
    assert_eq!(ledger.closed().len(), 1);
    let summary = &ledger.closed()[0];
    assert_eq!(summary.observed_used, 13.0);
    assert_eq!(summary.gaps, 1);
    assert_eq!(summary.adjustments, 1);
    assert!(!summary.complete);
}

#[test]
fn short_burst_followed_by_inactivity_does_not_get_an_eta() {
    let mut ledger = Ledger::default();
    let kind = WindowKind::FiveHour;
    for (at, used) in [
        (100, 60.0),
        (400, 90.0),
        (700, 90.0),
        (1000, 90.0),
        (1300, 90.0),
        (1600, 90.0),
        (1900, 90.0),
        (2200, 90.0),
    ] {
        ledger.observe(kind, Some(sample(at, 23000, used)), at, None);
    }
    let estimate = &ledger.estimates(2200, 360)[0];
    assert!(estimate.rate_pph.unwrap() > 0.0);
    assert_eq!(estimate.exhaust_at, None);
    assert!(ledger.estimates(23000, 360).is_empty());
}

#[test]
fn sustained_idle_requires_continuous_observations_and_ends_on_use() {
    let kind = WindowKind::FiveHour;
    let start = 1000;
    let reset = 20000;
    for idle_minutes in [29, 30, 44, 60] {
        let mut ledger = Ledger::default();
        for i in 0..40 {
            let at = if i < 12 {
                start + i * 960 / 12
            } else {
                start + 960 + (i - 12) * 2640 / 27
            };
            let used = if at < start + (60 - idle_minutes) * 60 {
                17.0
            } else {
                22.0
            };
            ledger.observe(kind, Some(sample(at, reset, used)), at, None);
        }
        // Align the first idle sample to check both sides of the boundary.
        let mut aligned = Ledger::default();
        aligned.observe(
            kind,
            Some(sample(start - 60, reset, 17.0)),
            start - 60,
            None,
        );
        for i in 0..=39 {
            let at = start + i * idle_minutes * 60 / 39;
            aligned.observe(kind, Some(sample(at, reset, 22.0)), at, None);
        }
        let end = start + idle_minutes * 60;
        let estimate = &aligned.estimates(end, 300)[0];
        assert_eq!(
            serde_json::to_value(estimate).unwrap()["stationary"],
            idle_minutes >= 30
        );
        if idle_minutes == 44 {
            let exact_example = &ledger.estimates(start + 3600, 300)[0];
            assert_eq!(exact_example.sample_count, 40);
            assert_eq!(exact_example.remaining_pct, 78.0);
            assert!(exact_example.stationary);
        }
        aligned.observe(kind, Some(sample(end + 60, reset, 50.0)), end + 60, None);
        assert!(aligned.estimates(end + 60, 300)[0].exhaust_at.is_some());
        assert!(aligned.estimates(end + 361, 300).is_empty());
        aligned.observe(kind, None, end + 400, None);
        aligned.observe(kind, Some(sample(end + 460, reset, 50.0)), end + 460, None);
        assert_eq!(aligned.estimates(end + 460, 300)[0].rate_pph, None);
        aligned.observe(
            kind,
            Some(sample(end + 2261, reset, 50.0)),
            end + 2261,
            None,
        );
        assert_eq!(aligned.estimates(end + 2261, 300)[0].sample_count, 1);
    }
}

#[test]
fn monthly_same_second_replay_has_separate_identity() {
    let mut ledger = Ledger::default();
    for kind in [WindowKind::Weekly, WindowKind::Monthly, WindowKind::Monthly] {
        ledger.observe(kind, Some(sample(2000, 15000, 5.0)), 2000, None);
    }
    ledger.observe(
        WindowKind::Monthly,
        Some(sample(15100, 90000, 4.0)),
        15100,
        None,
    );
    assert_eq!(ledger.closed().len(), 1);
    assert_eq!(ledger.closed()[0].kind, WindowKind::Monthly);
    assert_eq!(ledger.closed()[0].samples, 1);
    assert_eq!(ledger.closed()[0].observed_used, 0.0);
}

#[test]
fn an_unlabelled_or_unreported_glm_window_is_ineligible() {
    use kimicodebar::glm::models::trusted_windows;
    assert_eq!(
        trusted_windows(
            r#"{"success":true,"data":{"limits":[
        {"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":0,"nextResetTime":1900000000000},
        {"type":"CREDIT_LIMIT","unit":6,"nextResetTime":1900000000000},
        {"type":"TOKENS_LIMIT","unit":7,"percentage":50,"nextResetTime":1900000000000}
    ]}}"#
        ),
        (true, false)
    );
}

#[test]
fn legacy_trend_stays_readable_and_new_files_replay_by_account() {
    use kimicodebar::history::HistoryStore;
    let dir = std::env::temp_dir().join(format!("kcb-quota-windows-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("KIMICODEBAR_CONFIG_DIR", &dir);
    let history = dir.join("history-one.json");
    let old = br#"{"points":[{"t":100,"weekly":4.0},{"t":200,"weekly":9.0}]}"#;
    std::fs::write(&history, old).unwrap();
    assert_eq!(HistoryStore::load("one").points().len(), 2);

    let mut first = Ledger::load("one");
    let kind = WindowKind::Weekly;
    first.set_provider("kimi");
    assert!(first.closed().is_empty());
    first.observe(kind, Some(sample(2000, 8000, 0.0)), 2000, None);
    first.save("one").unwrap();
    first.observe(kind, Some(sample(2500, 8000, 3.0)), 2500, None);
    first.save("one").unwrap();

    let mut restored = Ledger::load("one");
    restored.observe(kind, Some(sample(2500, 8000, 3.0)), 2500, None);
    restored.observe(kind, Some(sample(8100, 9000, 5.0)), 8100, None);
    assert_eq!(restored.closed().len(), 1);
    assert_eq!(restored.closed()[0].observed_used, 3.0);
    assert_eq!(restored.closed()[0].samples, 2);
    assert!(Ledger::load("two").estimates(2500, 360).is_empty());
    assert_eq!(std::fs::read(&history).unwrap(), old);

    std::env::remove_var("KIMICODEBAR_CONFIG_DIR");
    std::fs::remove_file(history).unwrap();
    std::fs::remove_file(dir.join("quota-windows-one.json")).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn offline_across_reset_is_partial() {
    for (next_at, next_reset, complete) in [
        (36000, 54000, false),
        (18300, 36000, true),
        (18600, 36000, false),
        (72000, 90000, false),
        (18000, 35999, false),
    ] {
        let mut ledger = Ledger::default();
        for at in (0..18000).step_by(300) {
            ledger.observe(
                WindowKind::FiveHour,
                Some(sample(at, 18000, 0.0)),
                at,
                Some(18000),
            );
        }
        ledger.observe(
            WindowKind::FiveHour,
            Some(sample(next_at, next_reset, 0.0)),
            next_at,
            Some(18000),
        );
        let summary = &ledger.closed()[0];
        assert_eq!(
            summary.complete, complete,
            "successor {next_at}/{next_reset}"
        );
        assert_eq!(summary.observed_used, 0.0);
    }
}

#[test]
fn weekly_outage_and_invalid_boundary_observations_are_partial() {
    let kind = WindowKind::Weekly;
    let span = 604800;
    for interrupted in [
        "none",
        "offline",
        "clock rollback",
        "missing reset",
        "backward reset",
    ] {
        let mut ledger = Ledger::default();
        for at in (0..span).step_by(300) {
            ledger.observe(kind, Some(sample(at, span, 0.0)), at, Some(span));
        }
        let last = span - 300;
        let (at, reset) = match interrupted {
            "offline" => (2 * span, 3 * span),
            "clock rollback" => {
                ledger.observe(
                    kind,
                    Some(sample(last - 60, span, 0.0)),
                    last - 60,
                    Some(span),
                );
                (span, 2 * span)
            }
            "missing reset" => {
                ledger.observe(kind, None, last + 1, Some(span));
                (span, 2 * span)
            }
            "backward reset" => {
                ledger.observe(
                    kind,
                    Some(sample(last + 1, span - 1, 0.0)),
                    last + 1,
                    Some(span),
                );
                (span, 2 * span)
            }
            _ => (span, 2 * span),
        };
        ledger.observe(kind, Some(sample(at, reset, 0.0)), at, Some(span));
        assert_eq!(
            ledger.closed()[0].complete,
            interrupted == "none",
            "{interrupted}"
        );
    }
}

#[test]
fn monthly_window_needs_observed_start_and_adjacent_end() {
    let month = 30 * 86400;
    for skip_one in [false, true] {
        let mut ledger = Ledger::default();
        let kind = WindowKind::Monthly;
        ledger.observe(
            kind,
            Some(sample(month - 300, month, 0.0)),
            month - 300,
            None,
        );
        for at in (month..2 * month).step_by(300) {
            ledger.observe(kind, Some(sample(at, 2 * month, 0.0)), at, None);
        }
        let at = if skip_one { 3 * month } else { 2 * month };
        ledger.observe(kind, Some(sample(at, at + month, 0.0)), at, None);
        assert!(!ledger.closed()[0].complete);
        assert_eq!(ledger.closed()[1].start, Some(month));
        assert_eq!(ledger.closed()[1].complete, !skip_one);
        assert_eq!(ledger.closed()[1].observed_used, 0.0);
    }
}

#[test]
fn quota_file_growth_fixed_cadence() {
    use kimicodebar::quota_assistant::notifications::{NoticeState, Reading};

    let mut ledger = Ledger::default();
    ledger.set_provider("glm");
    let mut notices = NoticeState::default();
    let mut sizes = Vec::new();
    let step = 300;
    let day = 86400;
    for at in (0..=90 * day).step_by(step as usize) {
        for (kind, span, window) in [
            (WindowKind::FiveHour, 18000, "five_hour"),
            (WindowKind::Weekly, 7 * day, "weekly"),
        ] {
            let elapsed = at % span;
            let reset = at + span - elapsed;
            let usage = 100.0 * elapsed as f64 / span as f64;
            ledger.observe(kind, Some(sample(at, reset, usage)), at, Some(span));
            notices.observe(
                at,
                &[Reading {
                    window,
                    reset: Some(reset),
                    low: usage > 80.0,
                    empty: false,
                }],
            );
        }
        if [0, day, 7 * day, 30 * day, 90 * day].contains(&at) {
            sizes.push((
                at / day,
                serde_json::to_vec(&ledger).unwrap().len(),
                serde_json::to_vec(&notices).unwrap().len(),
            ));
        }
    }
    println!("(day, quota-windows JSON bytes, quota-notices JSON bytes): {sizes:?}");
    assert_eq!(sizes.len(), 5);
    assert!(ledger.closed().len() <= 600);
}
