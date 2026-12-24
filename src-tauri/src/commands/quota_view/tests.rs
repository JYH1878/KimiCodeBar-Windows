use super::*;
use crate::commands::{
    assemble_panel_state_with, now_unix, worst_account_tooltip, Inner, PanelState,
};
use crate::widget::{compute_widget_state, WidgetMetric};
use kimicodebar::i18n::Lang;
use kimicodebar::quota::parse_usage;
use kimicodebar::storage::{Account, Settings};

const DAY: i64 = 86400;

fn month(used: f64, at: i64) -> MonthlyInfo {
    MonthlyInfo {
        total_pct: used,
        code_pct: used,
        kimi_pct: 0.,
        breakdown_unavailable: false,
        reset_time: Some(
            chrono::DateTime::from_timestamp(at + 15 * DAY, 0)
                .unwrap()
                .to_rfc3339(),
        ),
    }
}

fn runtime(now: i64, api: Option<f64>, web: Option<f64>) -> AccountRuntime {
    let mut q = parse_usage(r#"{"usages":{"limit_5h":{"used_ratio":0.09}}}"#).unwrap();
    q.usage_monthly = api.map(|v| month(v, now));
    AccountRuntime {
        last_quota: Some((q, now)),
        quota_fetch: QuotaFetchStatus::Live,
        monthly: web.map(|v| month(v, now)),
        monthly_fetched_at: web.map(|_| now),
        monthly_live: web.is_some(),
        ..Default::default()
    }
}

fn panel(rt: AccountRuntime) -> (PanelState, Settings) {
    let settings = Settings {
        accounts: vec![Account {
            provider: "kimi".into(),
            id: "a".into(),
            name: "test".into(),
            ..Default::default()
        }],
        widget_center_metric: Some("weekly".into()),
        warn_threshold_pct: 20.,
        ..Default::default()
    };
    let mut inner = Inner::default();
    inner.accounts.insert("a".to_owned(), rt);
    (
        assemble_panel_state_with(&inner, &settings, &|_| true),
        settings,
    )
}

#[test]
fn monthly_only_low_reaches_the_tray_and_widget_without_a_fake_week() {
    let now = now_unix();
    for (api, web) in [(Some(99.), None), (None, Some(99.))] {
        let mut rt = runtime(now, api, web);
        rt.last_quota.as_mut().unwrap().0.five_hour = None;
        let (p, s) = panel(rt);
        let acc = &p.accounts[0];
        assert!(acc.quota.is_none());
        assert!(acc.low_warning && acc.monthly_live);
        assert_eq!(acc.fetched_at, Some(now));
        let text = worst_account_tooltip(&p, Lang::En).unwrap();
        assert!(text.contains("Monthly left 1.0%") && !text.contains("7D"));
        let widget = compute_widget_state(&p, &s);
        assert_eq!(widget.center_metric, Some(WidgetMetric::Monthly));
        assert_eq!(widget.center_pct, Some(1.0));
        assert_eq!(widget.monthly_reset_at, Some(now + 15 * DAY));
        assert!(widget.weekly_pct.is_none() && widget.weekly_reset_at.is_none());
        assert_eq!(s.widget_center_metric.as_deref(), Some("weekly"));
    }
}

#[test]
fn web_monthly_refresh_cannot_advance_the_code_clock() {
    let now = now_unix();
    let mut rt = runtime(now, None, Some(21.));
    rt.last_quota = None;
    rt.quota_fetch = QuotaFetchStatus::Failed;
    rt.error = Some("timeout".to_owned());
    let (p, _) = panel(rt);
    assert!(p.accounts[0].fetched_at.is_none());
    assert_eq!(p.accounts[0].monthly_sampled_at, Some(now));
    assert!(p.accounts[0].monthly_live);
    assert!(p.accounts[0].estimates.is_empty());
    let mut rt = runtime(now, None, Some(21.));
    rt.last_quota = Some((KimiQuota::default(), now - 30));
    let (p, _) = panel(rt);
    assert_eq!(p.accounts[0].fetched_at, Some(now - 30));
    assert_eq!(p.accounts[0].monthly_sampled_at, Some(now));
}

#[test]
fn monthly_selection_does_not_merge_totals_or_suppress_live_code_with_web_expiry() {
    let now = now_unix();
    let (p, _) = panel(runtime(now, Some(9.), Some(9.)));
    let acc = &p.accounts[0];
    assert_eq!(acc.monthly.as_ref().unwrap().total_pct, 9.);
    assert_eq!(
        acc.estimates
            .iter()
            .filter(|e| e.kind == WindowKind::Monthly)
            .count(),
        1
    );
    assert!(acc.quota.as_ref().unwrap().usage_monthly.is_none());
    assert_eq!(
        serde_json::to_string(acc)
            .unwrap()
            .matches("total_pct")
            .count(),
        1
    );
    let mut rt = runtime(now, Some(99.), Some(10.));
    rt.monthly_error = Some("login expired".into());
    rt.monthly_live = false;
    let (p, _) = panel(rt);
    let acc = &p.accounts[0];
    assert!(acc.monthly_error.is_some() && acc.monthly_from_quota && acc.low_warning);
    assert_eq!(acc.active_monthly().unwrap().total_pct, 99.);
}

#[test]
fn cross_source_disagreement_never_derives_a_monthly_budget() {
    let now = now_unix();
    for mut rt in [
        runtime(now, Some(9.), Some(97.)),
        runtime(now, Some(9.), Some(9.)),
    ] {
        if rt.monthly.as_ref().unwrap().total_pct == 9. {
            rt.monthly = Some(month(9., now + DAY));
        }
        let (p, _) = panel(rt);
        let acc = &p.accounts[0];
        assert!(acc.monthly_conflict && !acc.low_warning);
        assert_eq!(acc.active_monthly().unwrap().total_pct, 9.);
        assert!(!acc.estimates.iter().any(|e| e.kind == WindowKind::Monthly));
    }
}

#[test]
fn a_cached_or_expired_month_cannot_claim_a_low_balance() {
    let now = now_unix();
    let mut rt = runtime(now, None, Some(99.));
    rt.monthly_live = false;
    let mut expired = runtime(now, Some(99.), None);
    expired.last_quota.as_mut().unwrap().0.usage_monthly = Some(month(99., now - 15 * DAY));
    for rt in [rt, expired, runtime(now - DAY, Some(99.), Some(99.))] {
        let (p, s) = panel(rt);
        let acc = &p.accounts[0];
        assert!(acc.monthly.is_some());
        assert!(!acc.low_warning && acc.active_monthly().is_none());
        assert!(!acc.estimates.iter().any(|e| e.kind == WindowKind::Monthly));
        assert!(!worst_account_tooltip(&p, Lang::Zh)
            .unwrap()
            .contains("月剩余"));
        assert!(compute_widget_state(&p, &s).monthly_pct.is_none());
    }
}

#[test]
fn unknown_legacy_week_is_not_current_and_business_cannot_inherit_personal_web() {
    let now = now_unix();
    let mut rt = runtime(now, None, Some(99.));
    let q = &mut rt.last_quota.as_mut().unwrap().0;
    q.weekly = Some(kimicodebar::quota::QuotaDetail {
        limit: 100.,
        used: 100.,
        remaining: 0.,
        ..Default::default()
    });
    let mut business = rt.clone();
    business.last_quota.as_mut().unwrap().0.business = true;
    let (p, _) = panel(rt);
    assert!(p.accounts[0].quota.as_ref().unwrap().weekly.is_none());
    let (p, _) = panel(business);
    assert!(p.accounts[0].quota.as_ref().unwrap().weekly.is_some());
    assert!(p.accounts[0].monthly.is_none());
}

#[test]
fn glm_weekly_budget_is_not_the_kimi_default_and_does_not_require_a_slope() {
    let now = now_unix();
    let quota=kimicodebar::glm::models::parse_quota(&format!(
        r#"{{"success":true,"data":{{"limits":[{{"type":"CREDIT_LIMIT","unit":6,"number":1,"usage":10000,"currentValue":2500,"remaining":7500,"nextResetTime":{}}}]}}}}"#,(now+5*DAY)*1000)).unwrap();
    let rt = AccountRuntime {
        last_quota: Some((quota.clone(), now)),
        quota_fetch: QuotaFetchStatus::Live,
        ..Default::default()
    };
    assert!(quota_estimates(&rt, &quota, (true, false), now, 300).is_empty());
    let v = quota_estimates(&rt, &quota, (true, true), now, 300);
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].daily_budget_pct, Some(15.0));
    assert!(!v[0].before_reset && v[0].exhaust_at.is_none());
}
