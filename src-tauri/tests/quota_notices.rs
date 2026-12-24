use kimicodebar::quota_assistant::notifications::{Event, NoticeState, QuietHours, Reading};

#[test]
fn persisted_dedup_and_confirmed_account_recovery() {
    let mut state = NoticeState::default();
    let first = Reading {
        window: "five_hour",
        reset: Some(1000),
        low: true,
        empty: true,
    };
    let second = Reading {
        window: "weekly",
        reset: Some(2000),
        low: true,
        empty: true,
    };
    assert_eq!(
        state.observe(900, &[first, second]),
        vec![(Event::Low, "five_hour"), (Event::Low, "weekly")]
    );
    let mut state: NoticeState =
        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    assert!(state.observe(901, &[]).is_empty());
    assert!(state.observe(902, &[first, second]).is_empty());
    let recovered_first = Reading {
        empty: false,
        low: false,
        ..first
    };
    assert!(state.observe(903, &[recovered_first]).is_empty());
    let recovered_second = Reading {
        empty: false,
        low: false,
        ..second
    };
    assert_eq!(
        state.observe(904, &[recovered_first, recovered_second]),
        vec![(Event::Recovered, "account")]
    );
    assert!(state
        .observe(905, &[recovered_first, recovered_second])
        .is_empty());
}

#[test]
fn midnight_and_suppression_do_not_queue_delivery() {
    let quiet = QuietHours {
        start: 22 * 60,
        end: 7 * 60,
    };
    assert!(quiet.contains(23 * 60));
    assert!(quiet.contains(6 * 60 + 59));
    assert!(!quiet.contains(7 * 60));
    assert!(!quiet.contains(12 * 60));
    let mut state = NoticeState::default();
    assert!(state.claim(Event::Risk, "weekly", 4000, 1000));
    assert!(!state.claim(Event::Risk, "weekly", 4000, 2000));
    assert!(state.claim(Event::Risk, "weekly", 8000, 4001));
}

#[test]
fn persisted_account_state_isolated_and_removable() {
    use std::path::PathBuf;
    let dir = std::env::temp_dir().join(format!("kcb-notices-{}", uuid::Uuid::new_v4()));
    std::env::set_var("KIMICODEBAR_CONFIG_DIR", &dir);
    let mut state = NoticeState::default();
    assert!(state.claim(Event::Reset, "five_hour", 4000, 1000));
    state.save("one").unwrap();
    let mut second = NoticeState::load("two");
    assert!(second.claim(Event::Reset, "five_hour", 4000, 1000));
    second.save("two").unwrap();
    assert!(!NoticeState::load("one").claim(Event::Reset, "five_hour", 4000, 2000));
    std::fs::remove_file(PathBuf::from(&dir).join("quota-notices-one.json")).unwrap();
    assert!(NoticeState::load("one").claim(Event::Reset, "five_hour", 4000, 2000));
    assert!(!NoticeState::load("two").claim(Event::Reset, "five_hour", 4000, 2000));
    std::env::remove_var("KIMICODEBAR_CONFIG_DIR");
    std::fs::remove_file(dir.join("quota-notices-two.json")).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn recording_sink_receives_one_event_and_no_suppressed_replays() {
    use kimicodebar::quota_assistant::notifications::DeliveryGate;
    let mut sink = Vec::new();
    let mut state = NoticeState::default();
    for (at, gate) in [
        (
            1000,
            DeliveryGate {
                quiet: true,
                ..Default::default()
            },
        ),
        (
            2000,
            DeliveryGate {
                fullscreen: true,
                ..Default::default()
            },
        ),
        (
            3000,
            DeliveryGate {
                silence: true,
                ..Default::default()
            },
        ),
        (4000, DeliveryGate::default()),
    ] {
        let cycle = at + 500;
        let events = ["five_hour", "weekly"]
            .into_iter()
            .filter_map(|window| {
                state
                    .claim(Event::Risk, window, cycle, at)
                    .then_some((Event::Risk, window))
            })
            .collect::<Vec<_>>();
        gate.deliver(events, |event, window| sink.push((at, event, window)));
        assert!(!state.claim(Event::Risk, "five_hour", cycle, at + 1));
    }
    assert_eq!(sink, vec![(4000, Event::Risk, "five_hour")]);
}

#[test]
fn continuous_low_rearms_only_for_a_new_known_cycle() {
    let mut state = NoticeState::default();
    let mut reading = Reading {
        window: "five_hour",
        reset: Some(18000),
        low: true,
        empty: false,
    };
    assert_eq!(
        state.observe(17900, &[reading]),
        vec![(Event::Low, "five_hour")]
    );
    let mut state: NoticeState =
        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    assert!(state.observe(17901, &[]).is_empty());
    assert!(state.observe(17902, &[reading]).is_empty());
    reading.reset = Some(36000);
    assert_eq!(
        state.observe(18100, &[reading]),
        vec![(Event::Low, "five_hour")]
    );
    assert!(state.observe(18101, &[reading]).is_empty());
    reading.reset = None;
    assert!(state.observe(18102, &[reading]).is_empty());
}
