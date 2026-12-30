use super::*;
use crate::commands::tests::{cleanup_extra_key_env, setup_extra_key_env, EXTRA_KEY_ENV_LOCK};

#[test]
fn diagnostic_body_limits_retained_capacity_and_never_splits_utf8() {
    let limit = crate::diagnostics::MAX_RAW_BODY_LEN;
    let mut total = 0;
    let mut held = Vec::new();
    for i in 0..10 {
        let mut raw = String::with_capacity(1024 * 1024);
        raw.push_str(&"a".repeat(limit - 1));
        if i != 0 {
            raw.push_str(&"额度".repeat(150_000));
        }
        total += raw.capacity();
        let result = truncate_raw_body(raw);
        assert_eq!(result, "a".repeat(limit - 1));
        held.push(result);
    }
    let retained: usize = held.iter().map(String::capacity).sum();
    println!("synthetic input capacity={total}, retained={retained}, limit={limit}");
    assert!(retained <= 10 * limit);
    let exact = "x".repeat(limit);
    assert_eq!(truncate_raw_body(exact.clone()), exact);
    assert_eq!(truncate_raw_body("额度".to_owned()), "额度");
}

struct Success;

#[test]
fn changed_binding_disarms_only_its_own_inflight_results() {
    let mut inner = Inner {
        loading: true,
        ..Default::default()
    };
    let late = |account: &str| AccountUpdate::Quota {
        account_id: account.into(),
        outcome: FetchOutcome::Unreachable("synthetic".into()),
    };
    inner.invalidate_refresh("changed");
    inner.invalidate_refresh("changed");
    assert_eq!(inner.invalidated.len(), 1);
    let mut times = HashMap::new();
    for update in [
        late("changed"),
        AccountUpdate::Monthly {
            account_id: "changed".into(),
            recorded_epoch: 0,
            outcome: MonthlyOutcome::NoToken,
        },
        AccountUpdate::Membership {
            account_id: "changed".into(),
            level: "late".into(),
        },
        late("peer"),
    ] {
        apply_update(&mut inner, update, 1, &mut times);
    }
    assert!(!inner.accounts.contains_key("changed"));
    assert_eq!(inner.accounts["peer"].error.as_deref(), Some("synthetic"));
    inner.invalidated.clear();
    apply_update(&mut inner, late("changed"), 2, &mut times);
    assert!(inner.accounts.contains_key("changed"));
}

impl FetchSteps for Success {
    fn quota(&self, _: Account) -> BoxFuture<FetchOutcome> {
        Box::pin(async {
            FetchOutcome::Success(Box::new((KimiQuota::default(), 1_810_000_000, "{}".into())))
        })
    }
    fn monthly(&self, _: String) -> BoxFuture<MonthlyOutcome> {
        Box::pin(async { MonthlyOutcome::NoToken })
    }
    fn membership(&self, _: String) -> BoxFuture<Option<String>> {
        Box::pin(async { Some("late".into()) })
    }
}

struct Remove<'a>(&'a AppState, Mutex<Vec<u64>>);

impl RoundHooks for Remove<'_> {
    fn started(&self, _: &PanelState) {
        storage::save_settings(&Default::default()).unwrap();
        self.0.remove_account_runtime("removed");
    }
    fn progress(&self, _: &PanelState) {}
    fn delivered(&self, _: &PanelState) {}
    fn finished(&self, _: &PanelState) {}
    fn broadcast(&self, update: &PanelUpdate) {
        self.1.lock().unwrap().push(update.revision);
    }
    fn scan_in_background(&self) {}
}

#[test]
fn removal_during_refresh_cannot_recreate_runtime_history_or_cache() {
    let _env = EXTRA_KEY_ENV_LOCK.lock().unwrap();
    let (dir, service) = setup_extra_key_env(vec![Account {
        id: "removed".into(),
        provider: "kimi".into(),
        ..Default::default()
    }]);
    let state = AppState::new();
    let hooks = Remove(&state, Mutex::new(Vec::new()));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let panel = runtime.block_on(refresh_round(&state, Success, &hooks, LIVE_BUDGETS));
    let revisions = hooks.1.lock().unwrap();
    assert_eq!(revisions.last(), Some(&panel.revision));
    assert!(revisions.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(!panel.loading && panel.accounts.is_empty());
    let restored = state.inner.lock().unwrap().accounts.contains_key("removed");
    let cache = dir.join("cache-removed.json").exists();
    let history = dir.join("history-removed.json").exists();
    cleanup_extra_key_env(&dir, &service, &["removed"]);
    assert_eq!((restored, cache, history), (false, false, false));
}
