use super::*;
use crate::commands::tests::{cleanup_extra_key_env, setup_extra_key_env, EXTRA_KEY_ENV_LOCK};
use std::cell::Cell;

struct NoAccounts;

impl FetchSteps for NoAccounts {
    fn quota(&self, _: Account) -> BoxFuture<FetchOutcome> {
        unreachable!()
    }
    fn monthly(&self, _: String) -> BoxFuture<MonthlyOutcome> {
        unreachable!()
    }
    fn membership(&self, _: String) -> BoxFuture<Option<String>> {
        unreachable!()
    }
}

struct Listener<'a> {
    app: &'a AppState,
    before: bool,
    after: bool,
    queries: Cell<usize>,
    started: Cell<usize>,
    broadcasts: Cell<usize>,
}

impl RoundHooks for Listener<'_> {
    fn needs_loading_panel(&self) -> bool {
        let initial = self.queries.get() == 0;
        let inner = self
            .app
            .inner
            .try_lock()
            .expect("no window lookups under the state lock");
        assert_eq!(inner.loading, !initial);
        self.queries.set(self.queries.get() + 1);
        if initial {
            self.before
        } else {
            self.after
        }
    }
    fn started(&self, panel: &PanelState) {
        assert!(panel.loading && self.app.inner.try_lock().unwrap().loading);
        self.started.set(self.started.get() + 1);
    }
    fn progress(&self, _: &PanelState) {
        unreachable!()
    }
    fn finished(&self, panel: &PanelState) {
        assert!(!panel.loading);
    }
    fn delivered(&self, panel: &PanelState) {
        assert!(!panel.loading);
    }
    fn broadcast(&self, panel: &PanelUpdate) {
        assert!(!panel.loading);
        self.broadcasts.set(self.broadcasts.get() + 1);
    }
    fn scan_in_background(&self) {
        unreachable!()
    }
}

#[test]
fn absent_and_late_widgets_keep_the_final_broadcast_and_loading_order() {
    let _env = EXTRA_KEY_ENV_LOCK.lock().unwrap();
    let (dir, service) = setup_extra_key_env(vec![]);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    for (before, after) in [(false, false), (false, true), (true, true)] {
        let app = AppState::new();
        let hooks = Listener {
            app: &app,
            before,
            after,
            queries: Cell::new(0),
            started: Cell::new(0),
            broadcasts: Cell::new(0),
        };
        let reply = runtime.block_on(refresh_round(&app, NoAccounts, &hooks, LIVE_BUDGETS));
        assert!(!reply.loading && reply.accounts.is_empty());
        assert_eq!(hooks.queries.get(), if before { 1 } else { 2 });
        assert_eq!(hooks.started.get(), usize::from(before || after));
        assert_eq!(hooks.broadcasts.get(), 1);
    }
    cleanup_extra_key_env(&dir, &service, &[]);
}
