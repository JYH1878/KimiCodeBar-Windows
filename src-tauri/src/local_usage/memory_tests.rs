use super::*;

#[test]
fn a_hot_view_retains_only_five_ranked_model_names_after_alias_merging() {
    let today = NaiveDate::from_ymd_opt(2027, 1, 3).unwrap();
    let mut agg = UsageAggregator::default();
    let models = agg.by_date_model.entry(today.to_string()).or_default();
    for i in 0..10_000 {
        models.insert(format!("m-{i:05}"), i % 7);
    }
    models.insert("legacy model".to_string(), 5);
    models.insert("unknown".to_string(), 2);
    let stats = agg.finish(today, Some(7), 7000);
    assert_eq!(stats.by_model.len(), 5);
    assert_eq!(stats.by_model[0].model, "unknown");
    assert_eq!(stats.by_model[0].tokens, 7);
    assert_eq!(stats.by_model[1].model, "m-00006");
    assert_eq!(stats.by_model[4].model, "m-00027");
    assert!(stats.by_model.capacity() <= TOP_MODELS);
}

#[test]
fn cached_projections_are_isolated_and_share_the_scan_generation() {
    let _env = crate::TEST_ENV_LOCK.lock().unwrap();
    let before = SCAN_SEQ.load(Ordering::SeqCst);
    let mut view = ScanView {
        machine_last_event_at: Some(42),
        ..Default::default()
    };
    view.health.last_scan_at = Some(51);
    view.empty.measured = Some(false);
    for i in 0..10 {
        view.by_account.insert(
            format!("id-{i}"),
            LocalUsageStats {
                today_tokens: i * 7,
                measured: Some(true),
                ..Default::default()
            },
        );
    }
    let previous = cache_guard().replace((chrono::Local::now().timestamp(), view.clone()));
    let mut one = scan_for_account("id-1");
    one.today_tokens += 1;
    assert_ne!(one, scan_for_account("id-1"));
    for id in view
        .by_account
        .keys()
        .map(String::as_str)
        .chain(["unknown"])
    {
        assert_eq!(scan_for_account(id), view.for_account(id));
    }
    assert_eq!(health(), view.health);
    assert_eq!(scan_times().machine_last_event_at, Some(42));
    assert_eq!(latest_times().last_scan_at, Some(51));
    assert_eq!(scan(), view);
    *cache_guard() = None;
    assert_eq!(latest_times().machine_last_event_at, None);
    assert_eq!(latest_times().last_scan_at, None);
    *cache_guard() = previous;
    assert_eq!(SCAN_SEQ.load(Ordering::SeqCst), before);
}
