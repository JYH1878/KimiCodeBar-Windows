//! 刷新编排的故障隔离样本：可控的卡住来源、通知顺序、不积压、能力分派。
//! 网络步骤与通知段全部注入，不触网；落盘走隔离的配置目录与凭据服务。

use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;
use std::time::Instant;

use kimicodebar::kimi::web::MonthlyInfo;
use kimicodebar::quota::QuotaDetail;
use kimicodebar::storage::Account;

use super::*;
use crate::commands::tests::{cleanup_extra_key_env, setup_extra_key_env, EXTRA_KEY_ENV_LOCK};
use crate::commands::AccountRuntime;

/// 测试用时间预算：毫秒级，卡住的来源不必等 45 秒
const FAST: Budgets = Budgets {
    quota: Duration::from_millis(40),
    monthly: Duration::from_millis(40),
    membership: Duration::from_millis(20),
};
const MESSAGE_UNAUTHORIZED: &str = "凭证无效或已过期，请在设置中重新配置";
const MESSAGE_MONTHLY_FAILED: &str = "月度数据刷新失败";

// ---- 可注入的网络步骤 ----

#[derive(Clone, Copy, PartialEq, Eq)]
enum QuotaScript {
    Ok,
    OkWithLevel,
    Stuck,
    Unauthorized,
    NoCredential,
    DeepSeekOk,
}

/// 卡住的请求在飞计数：future 建立 +1、丢弃 -1（丢弃 = 调度器在预算到期时取消了它）
struct InFlight(Arc<AtomicUsize>);

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 永不完成的请求
async fn never<T>(live: Arc<AtomicUsize>) -> T {
    let _in_flight = InFlight(live.clone());
    live.fetch_add(1, Ordering::SeqCst);
    std::future::pending::<T>().await
}

fn quota(level: Option<&str>) -> KimiQuota {
    KimiQuota {
        five_hour: Some(QuotaDetail {
            percent_remaining: 42.0,
            ..Default::default()
        }),
        membership_level: level.map(str::to_string),
        ..Default::default()
    }
}

fn monthly_info(total_pct: f64) -> MonthlyInfo {
    MonthlyInfo {
        total_pct,
        kimi_pct: total_pct,
        code_pct: 0.0,
        breakdown_unavailable: false,
        reset_time: None,
    }
}

fn balance(total: f64) -> DeepSeekBalance {
    DeepSeekBalance {
        is_available: true,
        availability_reported: Some(true),
        currency: "CNY".to_string(),
        total_balance: total,
        total_balance_reported: Some(true),
        granted_balance: 0.0,
        topped_up_balance: total,
    }
}

#[derive(Default)]
struct Scripted {
    quota: HashMap<&'static str, QuotaScript>,
    /// 卡住的请求在飞计数（每轮单独一个，断言「轮末为 0」）
    live: Arc<AtomicUsize>,
    monthly_calls: Arc<Mutex<Vec<String>>>,
    membership_calls: Arc<Mutex<Vec<String>>>,
    monthly_stuck_for: Option<&'static str>,
}

/// 请求记录，与注入的步骤分开持有（步骤会被整轮编排消费掉）
#[derive(Clone, Default)]
struct Calls {
    monthly: Arc<Mutex<Vec<String>>>,
    membership: Arc<Mutex<Vec<String>>>,
}

impl Calls {
    fn monthly(&self) -> Vec<String> {
        self.monthly.lock().unwrap().clone()
    }

    fn membership(&self) -> Vec<String> {
        self.membership.lock().unwrap().clone()
    }
}

impl FetchSteps for Scripted {
    fn quota(&self, account: Account) -> BoxFuture<FetchOutcome> {
        let script = self
            .quota
            .get(account.id.as_str())
            .copied()
            .unwrap_or(QuotaScript::Unauthorized);
        let live = Arc::clone(&self.live);
        Box::pin(async move {
            match script {
                QuotaScript::Ok | QuotaScript::OkWithLevel => {
                    let level = (script == QuotaScript::OkWithLevel).then_some("Allegro");
                    FetchOutcome::Success(Box::new((quota(level), 1_800_000_000, "{}".to_string())))
                }
                QuotaScript::Stuck => never(live).await,
                QuotaScript::Unauthorized => FetchOutcome::Failed {
                    message: MESSAGE_UNAUTHORIZED.to_string(),
                    category: ErrorCategory::Unauthorized,
                },
                QuotaScript::NoCredential => FetchOutcome::NoCredential,
                QuotaScript::DeepSeekOk => {
                    FetchOutcome::DeepSeekSuccess(Box::new((balance(12.5), 1_800_000_000)))
                }
            }
        })
    }

    fn monthly(&self, account_id: String) -> BoxFuture<MonthlyOutcome> {
        self.monthly_calls.lock().unwrap().push(account_id.clone());
        let stuck = self.monthly_stuck_for == Some(account_id.as_str());
        let live = Arc::clone(&self.live);
        Box::pin(async move {
            if stuck {
                never(live).await
            } else {
                MonthlyOutcome::Success(monthly_info(31.4))
            }
        })
    }
    fn membership(&self, account_id: String) -> BoxFuture<Option<String>> {
        self.membership_calls.lock().unwrap().push(account_id);
        Box::pin(async { Some("LEVEL_BASIC".to_string()) })
    }
}

fn account(id: &str, provider: &str) -> Account {
    serde_json::from_str(&format!(
        r#"{{"id":"{id}","name":"账号 {id}","provider":"{provider}"}}"#
    ))
    .unwrap()
}

/// 通知段记录器：按调用顺序记事件名与当时的面板快照
#[derive(Default)]
struct Recorder {
    calls: Mutex<Vec<(&'static str, PanelState)>>,
    delivered_notify: tokio::sync::Notify,
}

impl Recorder {
    fn names(&self) -> Vec<&'static str> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|(name, _)| *name)
            .collect()
    }

    fn panel_at(&self, name: &'static str) -> PanelState {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .find(|(called, _)| *called == name)
            .map(|(_, panel)| panel.clone())
            .unwrap_or_else(|| panic!("应有 {name} 通知"))
    }

    fn count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

impl RoundHooks for Recorder {
    fn started(&self, panel: &PanelState) {
        self.calls.lock().unwrap().push(("started", panel.clone()));
    }

    fn progress(&self, panel: &PanelState) {
        self.calls.lock().unwrap().push(("progress", panel.clone()));
        self.delivered_notify.notify_one();
    }

    fn finished(&self, panel: &PanelState) {
        self.calls.lock().unwrap().push(("finished", panel.clone()));
    }

    fn delivered(&self, panel: &PanelState) {
        self.calls
            .lock()
            .unwrap()
            .push(("delivered", panel.clone()));
        self.delivered_notify.notify_one();
    }

    fn scan_in_background(&self) {
        self.calls
            .lock()
            .unwrap()
            .push(("scan", PanelState::default()));
    }
}

fn scripted(quota: &[(&'static str, QuotaScript)], live: Arc<AtomicUsize>) -> (Scripted, Calls) {
    let calls = Calls::default();
    let steps = Scripted {
        quota: quota.iter().copied().collect::<HashMap<_, _>>(),
        live,
        monthly_calls: Arc::clone(&calls.monthly),
        membership_calls: Arc::clone(&calls.membership),
        ..Default::default()
    };
    (steps, calls)
}

// ---------------------------------------------------------------------------
// 调度核心
// ---------------------------------------------------------------------------

#[test]
fn production_limits_bound_parallelism_and_each_source() {
    assert!((1..=4).contains(&MAX_PARALLEL_ACCOUNTS));
    assert_eq!(LIVE_BUDGETS.quota, Duration::from_secs(45));
    assert_eq!(LIVE_BUDGETS.monthly, Duration::from_secs(20));
    assert_eq!(LIVE_BUDGETS.membership, Duration::from_secs(10));
}

/// 并发上限、顺序保持、单任务 panic 不影响其他项
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bounded_scheduler_limits_concurrency_and_keeps_order() {
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let (peak_in_task, active_in_task) = (Arc::clone(&peak), Arc::clone(&active));
    let started = Instant::now();
    let outputs = run_bounded((0..6usize).collect(), 2, move |index| {
        let active = Arc::clone(&active_in_task);
        let peak = Arc::clone(&peak_in_task);
        async move {
            let now = active.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(30)).await;
            active.fetch_sub(1, Ordering::SeqCst);
            if index == 3 {
                panic!("controlled panic");
            }
            index * 10
        }
    })
    .await;
    // 6 项、并发 2、每项 30ms：至少分 3 批
    assert!(started.elapsed() >= Duration::from_millis(80));
    assert_eq!(
        peak.load(Ordering::SeqCst),
        2,
        "同时在跑的任务数不得超过上限"
    );
    assert_eq!(
        outputs,
        vec![Some(0), Some(10), Some(20), None, Some(40), Some(50)],
        "顺序 = 入参顺序；panic 的那一项为 None"
    );
    assert_eq!(active.load(Ordering::SeqCst), 0);
    assert!(run_bounded(Vec::<u8>::new(), 4, |_: u8| async {})
        .await
        .is_empty());
    // 上限 0 按 1 处理（串行）
    let serial = run_bounded(vec![1u8, 2, 3], 0, |n| async move { n }).await;
    assert_eq!(serial, vec![Some(1), Some(2), Some(3)]);
}

#[test]
fn scan_notifies_only_when_a_new_scan_settled() {
    assert!(!scan_settled(None, None), "扫描线程异常退出：不广播");
    assert!(!scan_settled(Some(5), Some(5)), "被节流返回缓存：不广播");
    assert!(scan_settled(None, Some(5)), "进程内首轮扫描");
    assert!(scan_settled(Some(5), Some(6)), "新的一轮扫描结算");
}

#[test]
fn outcome_categories_and_statuses() {
    let unauthorized = FetchOutcome::Failed {
        message: MESSAGE_UNAUTHORIZED.to_string(),
        category: ErrorCategory::Unauthorized,
    };
    assert_eq!(
        unauthorized.failure(),
        Some((MESSAGE_UNAUTHORIZED, ErrorCategory::Unauthorized))
    );
    assert_eq!(
        FetchOutcome::Unreachable("网络错误，展示缓存数据".to_string()).failure(),
        Some(("网络错误，展示缓存数据", ErrorCategory::Network))
    );
    assert_eq!(
        FetchOutcome::TimedOut.failure(),
        Some((QUOTA_TIMEOUT_MESSAGE, ErrorCategory::Timeout))
    );
    assert_eq!(FetchOutcome::NoCredential.failure(), None);
    assert_eq!(unauthorized.status(), QuotaFetchStatus::Failed);
    // 超时沿用 v1.12.0 的结局类别（Failed），不混进「网络不可达」
    assert_eq!(FetchOutcome::TimedOut.status(), QuotaFetchStatus::Failed);
    assert_eq!(
        FetchOutcome::Unreachable(String::new()).status(),
        QuotaFetchStatus::Unreachable
    );
    assert_eq!(
        FetchOutcome::NoCredential.status(),
        QuotaFetchStatus::Unfetched
    );

    assert_eq!(
        MonthlyOutcome::Unauthorized.error_category(),
        Some(ErrorCategory::Unauthorized)
    );
    assert_eq!(
        MonthlyOutcome::Failed(ErrorCategory::Timeout).error_category(),
        Some(ErrorCategory::Timeout)
    );
    assert_eq!(MonthlyOutcome::NoToken.error_category(), None);
    assert_eq!(
        MonthlyOutcome::Success(monthly_info(1.0)).error_category(),
        None
    );
    assert_eq!(
        monthly_web_error(WebError::Http("timeout".to_string())).error_category(),
        Some(ErrorCategory::Network)
    );
    assert_eq!(
        monthly_web_error(WebError::Parse("bad json".to_string())).error_category(),
        Some(ErrorCategory::Service)
    );
    assert_eq!(
        monthly_web_error(WebError::Refresh("bad response".to_string())).error_category(),
        Some(ErrorCategory::Service)
    );
    assert_eq!(
        monthly_web_error(WebError::Unauthorized).error_category(),
        Some(ErrorCategory::Unauthorized)
    );
}

// ---------------------------------------------------------------------------
// 应用阶段（同步）
// ---------------------------------------------------------------------------

fn inner_with(account_id: &str, runtime: AccountRuntime) -> Inner {
    Inner {
        loading: true,
        accounts: HashMap::from([(account_id.to_string(), runtime)]),
        ..Inner::default()
    }
}

fn outcomes(
    account_id: &str,
    outcome: FetchOutcome,
    monthly_outcome: MonthlyOutcome,
) -> AccountOutcomes {
    AccountOutcomes {
        account_id: account_id.to_string(),
        outcome,
        monthly_epoch: 0,
        monthly_outcome,
        membership_level: None,
    }
}

#[test]
fn personal_web_title_cannot_replace_a_cached_business_subscription() {
    let mut q = quota(Some("Business"));
    q.business = true;
    let mut inner = inner_with(
        "business",
        AccountRuntime {
            last_quota: Some((q, 1_800_000_000)),
            quota_fetch: QuotaFetchStatus::Failed,
            ..Default::default()
        },
    );
    let update = AccountUpdate::Membership {
        account_id: "business".into(),
        level: "Plus".into(),
    };
    apply_update(&mut inner, update, 1_800_000_300, &mut HashMap::new());
    assert_eq!(
        inner.accounts["business"]
            .last_quota
            .as_ref()
            .unwrap()
            .0
            .membership_level
            .as_deref(),
        Some("Business")
    );
}

/// Follow a short burst through the actual refresh, cache, history and snapshot paths.
#[test]
fn personal_burst_preserves_an_independent_monthly_reading_and_only_forecasts_five_hours() {
    use kimicodebar::quota::parse_usage;
    use kimicodebar::quota_assistant::Ledger;
    let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
    let id = "test-current-kimi";
    let (dir, service) = setup_extra_key_env(vec![account(id, "kimi")]);
    let now = now_unix();
    let mut inner = Inner::default();
    let stamp = |at| {
        chrono::DateTime::from_timestamp(at, 0)
            .unwrap()
            .to_rfc3339()
    };
    let reset = stamp(now + 6559);
    let month_reset = stamp(now + 2512169);
    for (ago, five, month) in [
        (1387, 0., 0.0077),
        (423, 0., 0.0077),
        (243, 0.08, 0.0144),
        (0, 0.09, 0.0149),
    ] {
        let at = now - ago;
        let body = serde_json::json!({
            "usage":{"used":"100","limit":"100"},
            "usages":{
                "limit_5h":{"used_ratio":five,"reset_time":reset},
                "limit_month_total":{"used_ratio":month,"reset_time":month_reset},
                "limit_month_code":{"used_ratio":month,"reset_time":month_reset}
            }
        })
        .to_string();
        let parsed = parse_usage(&body).unwrap();
        let (p, ok) = apply_outcomes(
            &mut inner,
            vec![outcomes(
                id,
                FetchOutcome::Success(Box::new((parsed, at, body))),
                MonthlyOutcome::NoToken,
            )],
            at,
        );
        assert!(ok && !p.loading && !p.accounts[0].low_warning);
        if ago == 0 {
            let acc = &p.accounts[0];
            assert!(acc.quota.as_ref().unwrap().weekly.is_none());
            assert_eq!(acc.estimates.len(), 2);
            let short = acc
                .estimates
                .iter()
                .find(|e| e.kind == WindowKind::FiveHour)
                .unwrap();
            assert!(short.rate_pph.is_some() && !short.before_reset);
            let budget = acc
                .estimates
                .iter()
                .find(|e| e.kind == WindowKind::Monthly)
                .unwrap();
            assert!((budget.daily_budget_pct.unwrap() - 3.388).abs() < 0.001);
            assert!(budget.rate_pph.is_none() && budget.exhaust_at.is_none());
        }
    }
    let cache = storage::load_cache(id).unwrap();
    assert!(cache.quota.weekly.is_none() && cache.monthly.is_none());
    assert!(cache.quota.usage_monthly.is_some());
    let history = history::HistoryStore::load(id);
    assert!(history
        .points()
        .iter()
        .all(|p| p.weekly.is_none() && p.monthly.is_some()));
    assert_eq!(history.points().len(), 4);
    assert_eq!(Ledger::load(id).estimates(now, 300).len(), 1);

    // The same numeric limit and reset do not make a percentage series comparable to a count.
    let old = serde_json::json!({"limits":[{"window":{"duration":300},"detail":{
        "limit":"100","used":"60","resetTime":reset
    }}]})
    .to_string();
    let (next, _) = apply_outcomes(
        &mut inner,
        vec![outcomes(
            id,
            FetchOutcome::Success(Box::new((parse_usage(&old).unwrap(), now, old))),
            MonthlyOutcome::NoToken,
        )],
        now,
    );
    let e = &next.accounts[0].estimates[0];
    assert_eq!(e.sample_count, 1);
    assert!(e.rate_pph.is_none() && !e.before_reset);
    assert!(next.accounts[0].monthly.is_none());
    cleanup_extra_key_env(&dir, &service, &[id]);
}

/// 所有分支都复位 loading；失败保留旧值与成功时间，只追加错误文案与类别
#[test]
fn apply_resets_loading_and_keeps_last_success_on_failure() {
    let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
    let accounts = vec![account("a-fresh", "kimi"), account("a-fail", "kimi")];
    let (dir, service) = setup_extra_key_env(accounts);

    let mut inner = inner_with(
        "a-fail",
        AccountRuntime {
            last_quota: Some((quota(None), 1_700_000_000)),
            ..Default::default()
        },
    );
    let cases = [
        FetchOutcome::Failed {
            message: "服务端错误".to_string(),
            category: ErrorCategory::Service,
        },
        FetchOutcome::Unreachable("网络错误，展示缓存数据".to_string()),
        FetchOutcome::TimedOut,
        FetchOutcome::NoCredential,
    ];
    let now = 1_800_000_000;
    for (index, outcome) in cases.into_iter().enumerate() {
        inner.loading = true;
        let round = vec![
            outcomes(
                "a-fresh",
                FetchOutcome::Success(Box::new((quota(None), now, "{}".to_string()))),
                MonthlyOutcome::NoToken,
            ),
            outcomes("a-fail", outcome, MonthlyOutcome::NoToken),
        ];
        let (panel, any_success) = apply_outcomes(&mut inner, round, now);
        assert!(
            !panel.loading && !inner.loading,
            "分支 {index} 必须复位 loading"
        );
        // 另一个账号成功，本轮就有配额更新
        assert!(any_success, "分支 {index}");
        let failed = panel.accounts[1].clone();
        let runtime = inner.accounts["a-fail"].clone();
        assert_eq!(
            runtime
                .last_quota
                .as_ref()
                .map(|(q, at)| (q.five_hour.as_ref().map(|w| w.percent_remaining), *at)),
            Some((Some(42.0), 1_700_000_000)),
            "分支 {index}：失败保留旧值与成功时间"
        );
        assert_eq!(panel.accounts[0].fetched_at, Some(now), "分支 {index}");
        match index {
            0 => {
                assert_eq!(failed.error.as_deref(), Some("服务端错误"));
                assert_eq!(runtime.error_category, Some(ErrorCategory::Service));
                assert_eq!(runtime.quota_fetch, QuotaFetchStatus::Failed);
            }
            1 => {
                assert_eq!(failed.error.as_deref(), Some("网络错误，展示缓存数据"));
                assert_eq!(runtime.error_category, Some(ErrorCategory::Network));
                assert_eq!(runtime.quota_fetch, QuotaFetchStatus::Unreachable);
            }
            2 => {
                assert_eq!(failed.error.as_deref(), Some(QUOTA_TIMEOUT_MESSAGE));
                assert_eq!(runtime.error_category, Some(ErrorCategory::Timeout));
                assert_eq!(runtime.quota_fetch, QuotaFetchStatus::Failed);
            }
            _ => {
                // 没有任何凭证：不显示错误，面板走未配置引导
                assert_eq!(failed.error, None);
                assert_eq!(runtime.error_category, None);
                assert_eq!(runtime.quota_fetch, QuotaFetchStatus::Unfetched);
            }
        }
        // 失败的账号不触发低额告警；成功的账号没有错误类别
        assert!(!failed.low_warning);
        assert_eq!(inner.accounts["a-fresh"].error_category, None);
    }
    cleanup_extra_key_env(&dir, &service, &["a-fresh", "a-fail"]);
}

/// 月度：成功记下成功时间并清类别；失败保留旧数据与旧的成功时间，只记类别；
/// 鉴权失效额外置过期标记
#[test]
fn apply_tracks_monthly_success_time_and_error_category() {
    let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
    let (dir, service) = setup_extra_key_env(vec![account("a-kimi", "kimi")]);

    let mut inner = inner_with(
        "a-kimi",
        AccountRuntime {
            last_quota: Some((quota(None), 1_700_000_000)),
            monthly: Some(monthly_info(60.0)),
            monthly_fetched_at: Some(1_700_000_000),
            ..Default::default()
        },
    );
    let now = 1_800_000_000;
    // 配额这一轮被拒（保留旧配额），只看月度结局的迁移
    let quota_rejected = || FetchOutcome::Failed {
        message: MESSAGE_UNAUTHORIZED.to_string(),
        category: ErrorCategory::Unauthorized,
    };
    let round = |outcome| vec![outcomes("a-kimi", quota_rejected(), outcome)];

    // 网络失败：旧月度数据与成功时间原样保留
    let (_, any_success) = apply_outcomes(
        &mut inner,
        round(MonthlyOutcome::Failed(ErrorCategory::Network)),
        now,
    );
    assert!(!any_success);
    let runtime = &inner.accounts["a-kimi"];
    assert_eq!(runtime.monthly.as_ref().map(|m| m.total_pct), Some(60.0));
    assert_eq!(runtime.monthly_fetched_at, Some(1_700_000_000));
    assert_eq!(runtime.monthly_error_category, Some(ErrorCategory::Network));

    // 成功：数据、成功时间更新，错误清空；配额没成功，所以本轮不算「配额已更新」
    let (panel, any_success) = apply_outcomes(
        &mut inner,
        round(MonthlyOutcome::Success(monthly_info(31.4))),
        now,
    );
    assert!(
        !any_success,
        "月度成功不等于配额更新（不触发本地补扫），与 v1.12.0 一致"
    );
    let runtime = &inner.accounts["a-kimi"];
    assert_eq!(runtime.monthly.as_ref().map(|m| m.total_pct), Some(31.4));
    assert_eq!(runtime.monthly_fetched_at, Some(now));
    assert_eq!(runtime.monthly_error_category, None);
    assert_eq!(panel.accounts[0].monthly_error, None);
    // 配额失败但月度成功：缓存照写，配额时间不变、月度时间单独记
    let cached = storage::load_cache("a-kimi").expect("月度成功后应有缓存");
    assert_eq!(cached.fetched_at, 1_700_000_000, "配额时间沿用旧值");
    assert_eq!(cached.monthly.as_ref().map(|m| m.total_pct), Some(31.4));
    assert_eq!(cached.monthly_fetched_at, Some(now));

    // 鉴权失效：数据与成功时间保留，置过期标记
    apply_outcomes(&mut inner, round(MonthlyOutcome::Unauthorized), now);
    let runtime = &inner.accounts["a-kimi"];
    assert!(runtime.monthly_expired);
    assert_eq!(runtime.monthly.as_ref().map(|m| m.total_pct), Some(31.4));
    assert_eq!(runtime.monthly_fetched_at, Some(now));
    assert_eq!(
        runtime.monthly_error_category,
        Some(ErrorCategory::Unauthorized)
    );

    cleanup_extra_key_env(&dir, &service, &["a-kimi"]);
}

// ---------------------------------------------------------------------------
// 整轮：故障隔离与通知顺序
// ---------------------------------------------------------------------------

/// 一个账号卡住：别的账号照常出数并先送达；卡住的账号按超时落地、loading 复位；
/// 卡住的请求在预算到期时就被取消（future 已丢弃，不存在迟到的结果）
/// 进程级环境变量锁（隔离的配置目录 / 凭据服务）在整轮刷新期间一直持有，其间会
/// await：属于有意为之——每个测试各建自己的 runtime，锁只用来让这些测试彼此串行
#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stuck_source_does_not_block_others_and_results_deliver_first() {
    let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
    let accounts = vec![
        account("a-fast", "kimi"),
        account("a-stuck", "kimi"),
        account("a-ds", "deepseek"),
    ];
    let (dir, service) = setup_extra_key_env(accounts);
    let state = AppState::new();
    let live = Arc::new(AtomicUsize::new(0));
    let (steps, _) = scripted(
        &[
            ("a-fast", QuotaScript::Ok),
            ("a-stuck", QuotaScript::Stuck),
            ("a-ds", QuotaScript::DeepSeekOk),
        ],
        Arc::clone(&live),
    );
    let recorder = Recorder::default();

    let started = Instant::now();
    let panel = refresh_round(&state, steps, &recorder, FAST).await;
    assert!(
        started.elapsed() >= FAST.quota && started.elapsed() < Duration::from_secs(2),
        "卡住的账号只拖到它自己的时间预算"
    );

    // 通知顺序：置位 → 健康账号先行进度送达（loading=true）→ 复位 → 最终送达 → 本地补扫
    let calls = recorder.calls.lock().unwrap();
    assert_eq!(calls.first().map(|(n, _)| *n), Some("started"));
    assert_eq!(calls.last().map(|(n, _)| *n), Some("scan"));
    let finished: Vec<usize> = calls
        .iter()
        .enumerate()
        .filter(|(_, (n, _))| *n == "finished")
        .map(|(i, _)| i)
        .collect();
    assert_eq!(finished.len(), 1, "每轮恰好一次 finished");
    let fin = finished[0];
    assert_eq!(calls[fin + 1].0, "delivered", "复位后紧跟最终送达");
    assert_eq!(calls[fin + 2].0, "scan", "补扫排在最终送达之后");
    assert!(calls[0].1.loading);
    // 卡住账号还在等预算时，快账号与余额账号已经先行送达
    let early = calls[1..fin]
        .iter()
        .find(|(n, _)| *n == "progress")
        .map(|(_, p)| p)
        .expect("卡住账号超时前必须先有健康账号的进度送达");
    assert!(early.loading);
    assert_eq!(early.accounts[0].fetched_at, Some(1_800_000_000));
    assert!(
        early.accounts[1].error.is_none(),
        "快账号送达时卡住账号尚未超时"
    );
    drop(calls);

    // 最终送达那一刻：loading 已复位，三个账号的结局都已提交
    let delivered = recorder.panel_at("delivered");
    assert!(!delivered.loading);
    let fast = &delivered.accounts[0];
    assert!(fast.error.is_none() && fast.fetched_at.is_some());
    assert_eq!(
        fast.quota
            .as_ref()
            .and_then(|q| q.five_hour.as_ref())
            .map(|w| w.percent_remaining),
        Some(42.0)
    );
    let stuck = &delivered.accounts[1];
    assert_eq!(stuck.error.as_deref(), Some(QUOTA_TIMEOUT_MESSAGE));
    assert!(
        stuck.quota.is_none() && stuck.fetched_at.is_none(),
        "从未成功的账号超时后没有任何数据，不得用 0 冒充"
    );
    let deepseek = &delivered.accounts[2];
    assert_eq!(
        deepseek.deepseek_balance.as_ref().map(|b| b.total_balance),
        Some(12.5)
    );
    assert_eq!(panel.accounts.len(), 3);

    // 卡住的请求已被取消：没有在飞的、也没有迟到的结果
    assert_eq!(live.load(Ordering::SeqCst), 0, "预算到期即取消在途请求");
    {
        let inner = state.inner.lock().unwrap();
        let runtime = &inner.accounts["a-stuck"];
        assert!(runtime.last_quota.is_none(), "迟到的结果不得落地");
        assert_eq!(runtime.error_category, Some(ErrorCategory::Timeout));
    }
    cleanup_extra_key_env(&dir, &service, &["a-fast", "a-stuck", "a-ds"]);
}

/// 连续刷新不积累阻塞任务：每轮都有一个账号卡住，连跑 6 轮，每轮都在预算内返回，
/// 轮末在飞的卡住请求恒为 0，快账号每轮照常更新
#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consecutive_rounds_do_not_accumulate_stuck_tasks() {
    let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
    let accounts = vec![account("a-ok", "kimi"), account("a-stuck", "kimi")];
    let (dir, service) = setup_extra_key_env(accounts);
    let state = AppState::new();
    let recorder = Recorder::default();
    let live = Arc::new(AtomicUsize::new(0));

    for round in 0..6 {
        let before = recorder.count();
        let (steps, _) = scripted(
            &[("a-ok", QuotaScript::Ok), ("a-stuck", QuotaScript::Stuck)],
            Arc::clone(&live),
        );
        let started = Instant::now();
        let panel = refresh_round(&state, steps, &recorder, FAST).await;
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "第 {round} 轮不得被上一轮的卡住请求拖住"
        );
        assert_eq!(
            live.load(Ordering::SeqCst),
            0,
            "第 {round} 轮结束后不得留着在飞的卡住请求"
        );
        assert!(!panel.loading);
        assert_eq!(panel.accounts[0].fetched_at, Some(1_800_000_000));
        assert_eq!(
            panel.accounts[1].error.as_deref(),
            Some(QUOTA_TIMEOUT_MESSAGE)
        );
        let calls = recorder.calls.lock().unwrap();
        let round_calls = &calls[before..];
        assert_eq!(round_calls.first().map(|(n, _)| *n), Some("started"));
        assert!(round_calls[0].1.loading);
        assert_eq!(round_calls.last().map(|(n, _)| *n), Some("scan"));
        let fin = round_calls
            .iter()
            .position(|(n, _)| *n == "finished")
            .expect("每轮必须复位 loading");
        assert!(
            round_calls[1..fin]
                .iter()
                .any(|(n, p)| *n == "progress" && p.loading && p.accounts[0].fetched_at.is_some()),
            "第 {round} 轮：快账号必须在复位前先行送达"
        );
        assert!(!round_calls[fin].1.loading);
        assert_eq!(round_calls[fin + 1].0, "delivered");
        assert_eq!(round_calls[fin + 2].0, "scan");
    }

    // 没有任何账号成功的一轮（一个没配凭证、一个被拒）：不触发本地补扫，
    // 但托盘与前端照常收到「这一轮的结果」
    let before = recorder.count();
    let (steps, _) = scripted(
        &[
            ("a-ok", QuotaScript::NoCredential),
            ("a-stuck", QuotaScript::Unauthorized),
        ],
        Arc::clone(&live),
    );
    let panel = refresh_round(&state, steps, &recorder, FAST).await;
    {
        let calls = recorder.calls.lock().unwrap();
        let round_calls = &calls[before..];
        assert_eq!(round_calls.first().map(|(n, _)| *n), Some("started"));
        assert_eq!(round_calls.last().map(|(n, _)| *n), Some("delivered"));
        assert!(!round_calls.iter().any(|(n, _)| *n == "scan"));
        assert_eq!(
            round_calls.iter().filter(|(n, _)| *n == "finished").count(),
            1
        );
        assert!(!round_calls.last().unwrap().1.loading);
    }
    // 没有凭证：不显示错误文案（面板走未配置引导）；被拒：错误类别是鉴权
    assert!(panel.accounts[0].error.is_none());
    assert_eq!(
        panel.accounts[1].error.as_deref(),
        Some(MESSAGE_UNAUTHORIZED)
    );
    {
        let inner = state.inner.lock().unwrap();
        assert_eq!(inner.accounts["a-ok"].error_category, None);
        assert_eq!(
            inner.accounts["a-stuck"].error_category,
            Some(ErrorCategory::Unauthorized)
        );
    }

    cleanup_extra_key_env(&dir, &service, &["a-ok", "a-stuck"]);
}

/// 能力表决定发哪些请求：月度只发给 Kimi；会员等级只在该提供商支持、且配额没带回
/// 等级时补拉
#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn caps_decide_which_requests_are_sent() {
    let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
    let accounts = vec![
        account("k-kimi", "kimi"),
        account("g-glm", "glm"),
        account("d-deepseek", "deepseek"),
    ];
    let (dir, service) = setup_extra_key_env(accounts);
    let state = AppState::new();

    let (steps, calls) = scripted(
        &[
            ("k-kimi", QuotaScript::Ok),
            ("g-glm", QuotaScript::Ok),
            ("d-deepseek", QuotaScript::DeepSeekOk),
        ],
        Arc::new(AtomicUsize::new(0)),
    );
    let panel = refresh_round(&state, steps, &Recorder::default(), FAST).await;
    assert_eq!(calls.monthly(), vec!["k-kimi".to_string()]);
    assert_eq!(calls.membership(), vec!["k-kimi".to_string()]);
    let kimi = &panel.accounts[0];
    assert!(kimi.monthly.is_some(), "Kimi：额度 + 月度 + 会员等级");
    assert_eq!(
        kimi.quota
            .as_ref()
            .and_then(|q| q.membership_level.as_deref()),
        Some("LEVEL_BASIC")
    );
    let glm = &panel.accounts[1];
    assert!(
        glm.quota.is_some() && glm.monthly.is_none(),
        "GLM：只有额度"
    );
    let deepseek = &panel.accounts[2];
    assert!(deepseek.deepseek_balance.is_some() && deepseek.quota.is_none());

    // 配额已带回等级：不再补拉会员等级（另两个账号本轮脚本未覆盖，按失败落地）
    let (steps, calls) = scripted(
        &[("k-kimi", QuotaScript::OkWithLevel)],
        Arc::new(AtomicUsize::new(0)),
    );
    let panel = refresh_round(&state, steps, &Recorder::default(), FAST).await;
    assert!(calls.membership().is_empty());
    assert_eq!(
        panel.accounts[0]
            .quota
            .as_ref()
            .and_then(|q| q.membership_level.as_deref()),
        Some("Allegro")
    );

    cleanup_extra_key_env(&dir, &service, &["k-kimi", "g-glm", "d-deepseek"]);
}

/// 月度请求卡住：只拖到月度自己的预算，按超时落地；配额结果不受影响
#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stuck_monthly_is_bounded_by_its_own_budget() {
    let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
    let accounts = vec![account("k-kimi", "kimi")];
    let (dir, service) = setup_extra_key_env(accounts);
    let state = AppState::new();
    let live = Arc::new(AtomicUsize::new(0));
    let (mut steps, _) = scripted(&[("k-kimi", QuotaScript::Ok)], Arc::clone(&live));
    steps.monthly_stuck_for = Some("k-kimi");

    let started = Instant::now();
    let panel = refresh_round(&state, steps, &Recorder::default(), FAST).await;
    assert!(started.elapsed() < Duration::from_secs(2));
    let kimi = &panel.accounts[0];
    assert!(kimi.error.is_none() && kimi.quota.is_some(), "配额照常成功");
    assert!(kimi.monthly.is_none(), "从未成功的月度超时后没有数据");
    assert_eq!(kimi.monthly_error.as_deref(), Some(MESSAGE_MONTHLY_FAILED));
    {
        let inner = state.inner.lock().unwrap();
        let runtime = &inner.accounts["k-kimi"];
        assert_eq!(runtime.monthly_error_category, Some(ErrorCategory::Timeout));
        assert_eq!(runtime.monthly_fetched_at, None);
    }
    assert_eq!(live.load(Ordering::SeqCst), 0);

    cleanup_extra_key_env(&dir, &service, &["k-kimi"]);
}

// ---------------------------------------------------------------------------
// 受控阻塞：不依赖超时，验证健康结果在阻塞解除前已经走过实际发布路径
// ---------------------------------------------------------------------------

/// 宽裕预算：若实现仍在等全部请求收齐或等超时，下面的 500ms 等待必然先失败
const GENEROUS: Budgets = Budgets {
    quota: Duration::from_secs(5),
    monthly: Duration::from_secs(5),
    membership: Duration::from_secs(5),
};

/// 可控闸门：started 用 permit 语义防漏唤醒；release 由测试显式放开
#[derive(Clone, Default)]
struct Gate {
    started: Arc<AtomicBool>,
    started_notify: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

impl Gate {
    fn mark_started(&self) {
        self.started.store(true, Ordering::SeqCst);
        self.started_notify.notify_one();
    }

    async fn wait_started(&self) {
        if self.started.load(Ordering::SeqCst) {
            return;
        }
        self.started_notify.notified().await;
    }

    fn open(&self) {
        self.release.notify_one();
    }

    async fn wait_open(&self) {
        self.release.notified().await;
    }
}

struct GatedSteps {
    blocked_quota: Option<(&'static str, Gate)>,
    blocked_monthly: Option<(&'static str, Gate)>,
    blocked_membership: Option<(&'static str, Gate)>,
    live: Arc<AtomicUsize>,
}

impl FetchSteps for GatedSteps {
    fn quota(&self, account: Account) -> BoxFuture<FetchOutcome> {
        let gate = self
            .blocked_quota
            .as_ref()
            .filter(|(id, _)| *id == account.id)
            .map(|(_, gate)| gate.clone());
        let live = Arc::clone(&self.live);
        Box::pin(async move {
            let _in_flight = InFlight(live.clone());
            live.fetch_add(1, Ordering::SeqCst);
            if let Some(gate) = gate {
                gate.mark_started();
                gate.wait_open().await;
                FetchOutcome::Success(Box::new((quota(None), 1_800_000_200, "{}".to_string())))
            } else {
                FetchOutcome::Success(Box::new((quota(None), 1_800_000_100, "{}".to_string())))
            }
        })
    }

    fn monthly(&self, account_id: String) -> BoxFuture<MonthlyOutcome> {
        let gate = self
            .blocked_monthly
            .as_ref()
            .filter(|(id, _)| *id == account_id)
            .map(|(_, gate)| gate.clone());
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.mark_started();
                gate.wait_open().await;
            }
            MonthlyOutcome::Success(monthly_info(31.4))
        })
    }

    fn membership(&self, account_id: String) -> BoxFuture<Option<String>> {
        let gate = self
            .blocked_membership
            .as_ref()
            .filter(|(id, _)| *id == account_id)
            .map(|(_, gate)| gate.clone());
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.mark_started();
                gate.wait_open().await;
            }
            Some("LEVEL_BASIC".to_string())
        })
    }
}

/// 等待发布路径（progress / delivered）出现满足条件的快照；500ms 内没出现即失败
async fn wait_delivered(recorder: &Recorder, pred: impl Fn(&PanelState) -> bool) -> PanelState {
    tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            if let Some(panel) = recorder
                .calls
                .lock()
                .unwrap()
                .iter()
                .find(|(name, panel)| (*name == "progress" || *name == "delivered") && pred(panel))
                .map(|(_, panel)| panel.clone())
            {
                return panel;
            }
            recorder.delivered_notify.notified().await;
        }
    })
    .await
    .expect("健康结果必须在阻塞解除 / 超时之前经发布路径送达")
}

/// 锁住账号 A 的远端配额请求：账号 B 的成功值与成功时间必须在 A 放开之前，
/// 既出现在 delivered 广播里，也能从 get_panel_state 同源快照读到；整轮结束后 loading 复位
#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn healthy_account_delivers_before_blocked_peer_releases() {
    let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
    let accounts = vec![account("a-blocked", "kimi"), account("a-fast", "kimi")];
    let (dir, service) = setup_extra_key_env(accounts);
    let state = Arc::new(AppState::new());
    let gate = Gate::default();
    let live = Arc::new(AtomicUsize::new(0));
    let steps = GatedSteps {
        blocked_quota: Some(("a-blocked", gate.clone())),
        blocked_monthly: None,
        blocked_membership: None,
        live: Arc::clone(&live),
    };
    let recorder = Arc::new(Recorder::default());

    let round = {
        let state = Arc::clone(&state);
        let recorder = Arc::clone(&recorder);
        tokio::spawn(async move {
            let _permit = state.refresh_lock.lock().await;
            refresh_round(&state, steps, recorder.as_ref(), GENEROUS).await
        })
    };
    gate.wait_started().await;

    // 关键断言：A 仍在阻塞、5s 预算远未到期时，B 的结果已经送达且可读
    let early = wait_delivered(recorder.as_ref(), |p| {
        p.accounts.get(1).and_then(|a| a.fetched_at) == Some(1_800_000_100)
    })
    .await;
    assert!(early.loading, "整轮尚未结束，中间送达应保持 loading=true");
    let live_snapshot = state.snapshot();
    let fast = &live_snapshot.accounts[1];
    assert_eq!(fast.fetched_at, Some(1_800_000_100));
    assert_eq!(
        fast.quota
            .as_ref()
            .and_then(|q| q.five_hour.as_ref())
            .map(|w| w.percent_remaining),
        Some(42.0)
    );
    assert!(live_snapshot.accounts[0].quota.is_none());
    assert_eq!(live.load(Ordering::SeqCst), 1, "A 的阻塞请求仍在飞");

    // 放开 A：A 拿到自己的值，整轮复位 loading 并做最终送达
    gate.open();
    let final_panel = round.await.unwrap();
    assert!(!final_panel.loading);
    assert!(!state.snapshot().loading);
    assert_eq!(final_panel.accounts[0].fetched_at, Some(1_800_000_200));
    assert_eq!(final_panel.accounts[1].fetched_at, Some(1_800_000_100));
    assert_eq!(live.load(Ordering::SeqCst), 0);
    let names = recorder.names();
    assert_eq!(names.first(), Some(&"started"));
    assert_eq!(names.last(), Some(&"scan"));
    assert!(names.iter().filter(|&&n| n == "progress").count() >= 1);
    assert_eq!(names.iter().filter(|&&n| n == "delivered").count(), 1);
    let finished_idx = names.iter().position(|&n| n == "finished").unwrap();
    assert!(!recorder.calls.lock().unwrap()[finished_idx].1.loading);

    cleanup_extra_key_env(&dir, &service, &["a-blocked", "a-fast"]);
}

/// 同一账号的月度或会员请求被锁住时，已拿到的配额也必须先送达，不等网页端步骤
#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quota_delivers_before_same_account_monthly_or_membership_releases() {
    let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
    let (dir, service) = setup_extra_key_env(vec![account("k-web", "kimi")]);
    let state = Arc::new(AppState::new());

    // ① 月度阻塞：配额先送达，月度放开后同轮补上
    let monthly_gate = Gate::default();
    let recorder = Arc::new(Recorder::default());
    let round = {
        let state = Arc::clone(&state);
        let recorder = Arc::clone(&recorder);
        let gate = monthly_gate.clone();
        tokio::spawn(async move {
            let _permit = state.refresh_lock.lock().await;
            let steps = GatedSteps {
                blocked_quota: None,
                blocked_monthly: Some(("k-web", gate)),
                blocked_membership: None,
                live: Arc::new(AtomicUsize::new(0)),
            };
            refresh_round(&state, steps, recorder.as_ref(), GENEROUS).await
        })
    };
    monthly_gate.wait_started().await;
    let early = wait_delivered(recorder.as_ref(), |p| {
        p.accounts[0].fetched_at == Some(1_800_000_100)
    })
    .await;
    assert!(early.loading);
    assert!(early.accounts[0].monthly.is_none());
    assert_eq!(
        state.snapshot().accounts[0]
            .quota
            .as_ref()
            .and_then(|q| q.five_hour.as_ref())
            .map(|w| w.percent_remaining),
        Some(42.0)
    );
    monthly_gate.open();
    let final_panel = round.await.unwrap();
    assert!(!final_panel.loading);
    assert_eq!(
        final_panel.accounts[0]
            .monthly
            .as_ref()
            .map(|m| m.total_pct),
        Some(31.4)
    );
    assert_eq!(
        final_panel.accounts[0]
            .quota
            .as_ref()
            .and_then(|q| q.membership_level.as_deref()),
        Some("LEVEL_BASIC")
    );

    // ② 会员等级阻塞：配额与月度先送达，会员放开后补上
    let membership_gate = Gate::default();
    let recorder = Arc::new(Recorder::default());
    let round = {
        let state = Arc::clone(&state);
        let recorder = Arc::clone(&recorder);
        let gate = membership_gate.clone();
        tokio::spawn(async move {
            let _permit = state.refresh_lock.lock().await;
            let steps = GatedSteps {
                blocked_quota: None,
                blocked_monthly: None,
                blocked_membership: Some(("k-web", gate)),
                live: Arc::new(AtomicUsize::new(0)),
            };
            refresh_round(&state, steps, recorder.as_ref(), GENEROUS).await
        })
    };
    membership_gate.wait_started().await;
    let early = wait_delivered(recorder.as_ref(), |p| {
        p.accounts[0].fetched_at == Some(1_800_000_100)
    })
    .await;
    assert!(early.loading);
    assert_eq!(
        early.accounts[0].monthly.as_ref().map(|m| m.total_pct),
        Some(31.4)
    );
    membership_gate.open();
    let final_panel = round.await.unwrap();
    assert!(!final_panel.loading);
    assert_eq!(
        final_panel.accounts[0]
            .quota
            .as_ref()
            .and_then(|q| q.membership_level.as_deref()),
        Some("LEVEL_BASIC")
    );

    cleanup_extra_key_env(&dir, &service, &["k-web"]);
}

/// 在途月度请求期间主动清除：代次闸门丢弃迟到月度结果；生产清除入口与整轮刷新
/// 经 refresh_lock 串行，清除返回后内存、缓存、重启预热都不复活
#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inflight_clear_prevents_late_monthly_resurrection() {
    let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
    let (dir, service) = setup_extra_key_env(vec![account("k-race", "kimi")]);
    creds::save_web_token("k-race", "dummy-web").unwrap();
    creds::save_web_refresh_token("k-race", "dummy-refresh").unwrap();
    let state = Arc::new(AppState::new());

    // ① 在途月度未归时直接 clear_monthly_state（代次递增）：迟到的月度 Success 被丢弃
    let gate = Gate::default();
    let round = {
        let state = Arc::clone(&state);
        let gate = gate.clone();
        tokio::spawn(async move {
            let _permit = state.refresh_lock.lock().await;
            let steps = GatedSteps {
                blocked_quota: None,
                blocked_monthly: Some(("k-race", gate)),
                blocked_membership: None,
                live: Arc::new(AtomicUsize::new(0)),
            };
            refresh_round(&state, steps, &Recorder::default(), GENEROUS).await
        })
    };
    gate.wait_started().await;
    state.clear_monthly_state("k-race");
    gate.open();
    let panel = round.await.unwrap();
    assert!(!panel.loading);
    assert!(
        panel.accounts[0].monthly.is_none(),
        "代次不符的迟到月度不得落地"
    );
    assert!(state.snapshot().accounts[0].monthly.is_none());
    assert!(storage::load_cache("k-race").unwrap().monthly.is_none());

    // ② 生产清除入口 clear_web_credentials_and_monthly：等整轮刷新放锁后才执行，
    // 返回后凭证、月度内存/缓存、重启预热全部为空
    let gate = Gate::default();
    let round = {
        let state = Arc::clone(&state);
        let gate = gate.clone();
        tokio::spawn(async move {
            let _permit = state.refresh_lock.lock().await;
            let steps = GatedSteps {
                blocked_quota: None,
                blocked_monthly: Some(("k-race", gate)),
                blocked_membership: None,
                live: Arc::new(AtomicUsize::new(0)),
            };
            refresh_round(&state, steps, &Recorder::default(), GENEROUS).await
        })
    };
    gate.wait_started().await;
    let clear = {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            super::super::clear_web_credentials_and_monthly(&state, "k-race").await
        })
    };
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!clear.is_finished(), "清除必须排在持锁整轮刷新之后");
    gate.open();
    round.await.unwrap();
    clear.await.unwrap().unwrap();

    assert!(creds::load_web_token("k-race").unwrap().is_none());
    assert!(creds::load_web_refresh_token("k-race").unwrap().is_none());
    assert!(!WEB_ACCESS_CACHE.lock().unwrap().contains_key("k-race"));
    let snapshot = AppState::new().snapshot();
    assert!(snapshot.accounts[0].monthly.is_none());
    assert!(snapshot.accounts[0].monthly_error.is_none());
    assert!(storage::load_cache("k-race").unwrap().monthly.is_none());

    let _ = creds::clear_web_token("k-race");
    let _ = creds::clear_web_refresh_token("k-race");
    cleanup_extra_key_env(&dir, &service, &["k-race"]);
}
