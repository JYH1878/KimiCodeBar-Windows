use super::*;

fn live() -> PanelState {
    PanelState {
        accounts: vec![AccountPanel {
            credential: true,
            quota_fetch: QuotaFetchStatus::Live,
            fetched_at: Some(27),
            ..Default::default()
        }],
        loading: false,
    }
}

fn boot() -> (Inner, u64) {
    let mut inner = Inner {
        loading: true,
        ..Default::default()
    };
    let ticket = inner
        .read_panel(PanelState {
            loading: true,
            ..live()
        })
        .revision;
    (inner, ticket)
}

#[test]
fn first_poll_can_supply_one_reply_after_progress_without_republishing_usage() {
    let (mut inner, ticket) = boot();
    let early = inner.joined_startup(ticket, |_| panic!("still loading"));
    assert!(early.is_none());
    inner.sequence.next(
        PanelState {
            loading: true,
            ..live()
        },
        false,
    );
    inner.loading = false;
    let complete = inner.sequence.next(live(), true);
    let recovery = inner.sequence.next(live(), false);
    assert!(inner
        .joined_startup(ticket + 1, |_| unreachable!())
        .is_none());
    let reply = inner.joined_startup(ticket, |_| live()).unwrap();
    assert!(reply.revision > recovery.revision);
    assert_eq!(reply.usage_revision, complete.usage_revision);
    assert_eq!(reply.accounts[0].fetched_at, Some(27));
    assert!(inner.joined_startup(ticket, |_| unreachable!()).is_none());
}

#[test]
fn changed_identity_and_incomplete_fetch_always_retry() {
    for failure in 0..7 {
        let (mut inner, ticket) = boot();
        let mut result = live();
        match failure {
            0 => inner.invalidate_refresh("changed"),
            1 => result.accounts[0].credential = false,
            2 => result.accounts[0].quota_fetch = QuotaFetchStatus::Unfetched,
            3 => result.accounts[0].error = Some("quota".into()),
            4 => result.accounts[0].monthly_error = Some("monthly".into()),
            5 => result.accounts.clear(),
            _ => result.accounts[0].quota_fetch = QuotaFetchStatus::Failed,
        }
        inner.loading = false;
        inner.sequence.next(result.clone(), true);
        assert!(inner.joined_startup(ticket, |_| result).is_none());
        assert!(inner.joined_startup(ticket, |_| live()).is_none());
    }
}

#[test]
fn no_join_on_later_polls_reloads_or_after_invalidation() {
    let (mut inner, first) = boot();
    inner.invalidate_refresh("first");
    let repeated = inner.read_panel(PanelState {
        loading: true,
        ..live()
    });
    inner.loading = false;
    inner.sequence.next(live(), true);
    assert!(inner.joined_startup(first, |_| unreachable!()).is_none());
    assert!(inner
        .joined_startup(repeated.revision, |_| unreachable!())
        .is_none());
    inner.loading = true;
    inner.invalidated.clear();
    let later = inner.read_panel(PanelState {
        loading: true,
        ..live()
    });
    inner.loading = false;
    inner.sequence.next(live(), true);
    assert!(inner
        .joined_startup(later.revision, |_| unreachable!())
        .is_none());
    assert!(inner.startup_read.is_none());
}

#[tokio::test]
async fn manual_and_initial_waiters_serialize_behind_the_poll_in_both_orders() {
    use std::cell::Cell;
    for manual_first in [false, true] {
        for success in [false, true] {
            let (inner, revision) = boot();
            let state = AppState {
                inner: Mutex::new(inner),
                refresh_lock: tokio::sync::Mutex::new(()),
                device_login: Mutex::default(),
                panel_content_height: Mutex::default(),
            };
            let poll = state.refresh_lock.lock().await;
            let manual_ran = Cell::new(false);
            let manual = async {
                let _permit = state.refresh_lock.lock().await;
                state.inner.lock().unwrap().startup_read = None;
                manual_ran.set(true);
            };
            let startup = state.wait_for_startup(revision, |_| {
                let mut panel = live();
                if !success {
                    panel.accounts[0].quota_fetch = QuotaFetchStatus::Failed;
                }
                panel
            });
            tokio::pin!(manual, startup);
            // Enqueue without a real-time sleep. Tokio mutex admission is FIFO.
            if manual_first {
                tokio::select! { biased; _ = &mut manual => panic!("poll still owns lock"), _ = std::future::ready(()) => {} }
            }
            tokio::select! { biased; _ = &mut startup => panic!("startup did not wait"), _ = std::future::ready(()) => {} }
            if !manual_first {
                tokio::select! { biased; _ = &mut manual => panic!("poll still owns lock"), _ = std::future::ready(()) => {} }
            }
            {
                let mut data = state.inner.lock().unwrap();
                data.loading = false;
                data.sequence.next(live(), true);
            }
            drop(poll);
            let (reply, ()) = tokio::join!(startup, manual);
            assert!(manual_ran.get());
            assert_eq!(reply.is_some(), success && !manual_first);
        }
    }
}

#[tokio::test]
async fn first_timer_tick_can_join_an_earlier_in_flight_refresh_but_not_an_old_reading() {
    for timing in [None, Some(26), Some(27), Some(28)] {
        let mut inner = Inner::default();
        let cached = inner.read_panel(PanelState {
            loading: false,
            ..live()
        });
        assert_eq!(inner.startup_read, Some(cached.revision));
        assert!(inner
            .joined_startup(cached.revision, |_| unreachable!())
            .is_none());
        assert!(inner.startup_read.is_none());
        assert_eq!(cached.usage_revision, 0);
        inner.loading = true;
        let state = AppState {
            inner: Mutex::new(inner),
            refresh_lock: tokio::sync::Mutex::new(()),
            device_login: Mutex::default(),
            panel_content_height: Mutex::default(),
        };
        let running = state.refresh_lock.lock().await;
        let join = state.first_tick_with(27, |_| {
            let mut panel = live();
            panel.accounts[0].fetched_at = timing;
            panel
        });
        tokio::pin!(join);
        tokio::select! { biased; _ = &mut join => panic!("refresh must finish first"), _ = std::future::ready(())=>{} }
        let last = {
            let mut inner = state.inner.lock().unwrap();
            inner.loading = false;
            inner.sequence.next(live(), true)
        };
        drop(running);
        let accepted = join.await;
        assert_eq!(accepted.is_some(), timing.is_some_and(|t| t >= 27));
        if let Some(response) = accepted {
            assert_eq!(response.usage_revision, last.usage_revision);
            assert!(response.revision > last.revision);
        }
        assert!(state
            .first_tick_with(27, |_| unreachable!())
            .await
            .is_none());
    }
}

#[tokio::test]
async fn timer_does_not_steal_a_frontend_reply_or_join_after_a_credential_edit() {
    for case in 0..8 {
        let mut inner = Inner::default();
        let cached = inner.read_panel(live());
        assert_eq!(inner.startup_read, Some(cached.revision));
        assert!(inner
            .joined_startup(cached.revision, |_| unreachable!())
            .is_none());
        inner.loading = case != 0;
        match case {
            1 => inner.startup_read = Some(1),
            2 => inner.sequence.usage_revision = 1,
            3 => inner.invalidate_refresh("changed"),
            _ => {}
        }
        let state = AppState {
            inner: Mutex::new(inner),
            refresh_lock: tokio::sync::Mutex::new(()),
            device_login: Mutex::default(),
            panel_content_height: Mutex::default(),
        };
        let running = state.refresh_lock.lock().await;
        if case < 4 {
            assert!(state
                .first_tick_with(27, |_| unreachable!())
                .await
                .is_none());
            assert_eq!(
                state.inner.lock().unwrap().startup_read,
                (case == 1).then_some(1)
            );
            continue;
        }
        let wait = state.first_tick_with(27, |_| {
            let mut panel = live();
            match case {
                5 => panel.accounts[0].credential = false,
                6 => panel.accounts[0].error = Some("offline".into()),
                7 => panel.accounts[0].monthly_error = Some("offline".into()),
                _ => unreachable!(),
            }
            panel
        });
        tokio::pin!(wait);
        tokio::select! { biased; _ = &mut wait => panic!("still running"), _=std::future::ready(())=>{} }
        {
            let mut inner = state.inner.lock().unwrap();
            if case == 4 {
                inner.invalidate_refresh("changed");
            }
            inner.loading = false;
            inner.sequence.next(live(), true);
        }
        drop(running);
        assert!(wait.await.is_none());
    }
}

#[test]
fn startup_hint_is_only_on_the_initial_cache_response() {
    let mut inner = Inner::default();
    let response = CacheReply::read(&mut inner, live());
    let original = serde_json::to_value(&response.update).unwrap();
    let mut reply = serde_json::to_value(response).unwrap();
    assert_eq!(reply["loading"], false);
    assert_eq!(
        reply.as_object_mut().unwrap().remove("startup_pending"),
        Some(serde_json::Value::Bool(true))
    );
    assert_eq!(reply, original);
    let underway = CacheReply::read(
        &mut inner,
        PanelState {
            loading: true,
            ..live()
        },
    );
    assert!(!underway.startup_pending && underway.update.loading);
    assert_eq!(inner.startup_read, Some(underway.update.revision));
    inner.sequence.next(live(), true);
    let later = CacheReply::read(&mut inner, live());
    let original = serde_json::to_value(&later.update).unwrap();
    assert_eq!(serde_json::to_value(later).unwrap(), original);
}

#[tokio::test]
async fn one_late_account_or_a_failed_balance_prevents_joining_the_whole_batch() {
    for case in 0..3 {
        let state = AppState {
            inner: Mutex::new(Inner {
                loading: true,
                ..Inner::default()
            }),
            refresh_lock: tokio::sync::Mutex::new(()),
            device_login: Mutex::default(),
            panel_content_height: Mutex::default(),
        };
        let held = state.refresh_lock.lock().await;
        let join = state.first_tick_with(27, |_| {
            let mut panel = live();
            let mut second = panel.accounts[0].clone();
            second.account.id = "second".to_owned();
            if case == 0 {
                second.fetched_at = Some(26);
            }
            if case == 1 {
                second.quota_fetch = QuotaFetchStatus::Failed;
            }
            panel.accounts.push(second);
            panel
        });
        tokio::pin!(join);
        tokio::select! { biased; _ = &mut join => panic!("request not finished"), _=std::future::ready(())=>{} }
        {
            let mut inner = state.inner.lock().unwrap();
            inner.loading = false;
            inner.sequence.next(live(), true);
        }
        drop(held);
        assert_eq!(join.await.is_some(), case == 2);
        assert!(state.inner.lock().unwrap().startup_read.is_none());
    }
}

#[test]
fn cached_read_before_poll_can_consume_the_result_only_once() {
    let mut inner = Inner::default();
    let cached = inner.read_panel(live());
    assert!(!cached.loading);
    assert_eq!(cached.usage_revision, 0);
    assert_eq!(inner.startup_read, Some(cached.revision));

    let fresh = inner.sequence.next(live(), true);
    let reply = inner.joined_startup(cached.revision, |_| live()).unwrap();
    assert_eq!(reply.usage_revision, fresh.usage_revision);
    assert!(reply.revision > fresh.revision);
    assert!(inner
        .joined_startup(cached.revision, |_| unreachable!())
        .is_none());
    let later = inner.read_panel(live());
    assert!(later.usage_revision > 0);
    assert!(inner.startup_read.is_none());
}

#[test]
fn cache_before_timer_never_makes_a_stale_read_or_an_old_identity_eligible() {
    let mut inner = Inner::default();
    let old = inner.read_panel(live());
    let fresh = inner.read_panel(live());
    assert!(inner
        .joined_startup(old.revision, |_| unreachable!())
        .is_none());
    assert_eq!(inner.startup_read, Some(fresh.revision));
    assert!(inner
        .joined_startup(fresh.revision, |_| unreachable!())
        .is_none());
    assert!(inner.startup_read.is_none());
    let cached = inner.read_panel(live());
    inner.invalidate_refresh("new-key");
    inner.sequence.next(live(), true);
    assert!(inner
        .joined_startup(cached.revision, |_| unreachable!())
        .is_none());
    let mut none = Inner::default();
    none.read_panel(PanelState::default());
    assert!(none.startup_read.is_none());
    let mut missing = live();
    missing.accounts[0].credential = false;
    none.read_panel(missing);
    assert!(none.startup_read.is_none());
}
