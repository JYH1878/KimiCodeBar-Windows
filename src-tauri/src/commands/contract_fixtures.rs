//! 前端契约样本（二进制侧）：`DataHealth` 与 `PanelState` 走真实的启动预热、刷新应用、
//! 健康组装函数，经 serde 序列化写到 `src/__fixtures__/`，由 `npm test` 经真实 ipc.ts 与
//! 组件渲染路径消费。输入是 v1.12.0 升级样本（老用户的真实缓存形状）与库侧样本
//! `local-scan.json`（真实扫描产出的本地健康快照）。
//!
//! 运行顺序：`cargo test` 先跑库的单测再跑二进制的单测，所以设
//! `KIMICODEBAR_UPDATE_FIXTURES=1` 重新生成时 `local-scan.json` 已是最新。

use std::path::Path;

use kimicodebar::health::HealthState;
use kimicodebar::local_usage::{ScanHealth, ScanStatus};
use kimicodebar::provider::{ErrorCategory, Provider};

use super::refresh::{apply_outcomes, AccountOutcomes, FetchOutcome, MonthlyOutcome};
use super::tests::{cleanup_extra_key_env, setup_extra_key_env, EXTRA_KEY_ENV_LOCK};
use super::*;

/// 固定「现在」（epoch 秒）：库侧样本 `local-scan.json` 的 now + 30——扫描刚完成，
/// v1.12.0 缓存多数是 30 秒前刷新的，老账号的缓存已超出刷新周期
const NOW: i64 = 1_785_124_830;
/// v1.12.0 样本里刷新成功的缓存时间（NOW - 30 秒，与扫描样本的 now 同一秒）与
/// 已超出刷新周期的缓存时间（NOW - 420 秒）
const FRESH_AT: i64 = 1_785_124_800;
const STALE_AT: i64 = 1_785_124_410;
const KIMI_KEY: &str = "11111111-1111-4111-8111-111111111111";
const GLM_TEAM: &str = "44444444-4444-4444-8444-444444444444";
const UNREACHABLE_MESSAGE: &str = "网络错误，展示缓存数据";
const UPGRADE_FILES: [&str; 6] = [
    "settings.json",
    "cache-22222222-2222-4222-8222-222222222222.json",
    "cache-11111111-1111-4111-8111-111111111111.json",
    "cache-33333333-3333-4333-8333-333333333333.json",
    "cache-44444444-4444-4444-8444-444444444444.json",
    "cache-55555555-5555-4555-8555-555555555555.json",
];

/// `src/__fixtures__/data-health.json` 的信封：同一时刻的两份健康快照
#[derive(serde::Serialize)]
struct HealthSamples {
    /// 本地来源全部读到：数字是实测值
    covered: DataHealth,
    /// 有一个额外目录读不到：本地数字只是下界
    partial: DataHealth,
}

fn fixtures_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("src")
        .join("__fixtures__")
}

fn read_json(path: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("读取 {} 失败: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{} 不是合法 JSON: {e}", path.display()))
}

/// 与库侧 `local_usage::engine_tests::keep_frontend_fixture` 同一规则：默认逐值比对，
/// 设 `KIMICODEBAR_UPDATE_FIXTURES=1` 时改写
fn keep_frontend_fixture(path: &Path, value: &impl serde::Serialize) {
    let rendered = serde_json::to_string_pretty(value).unwrap() + "\n";
    let regenerate =
        "重新生成：设 KIMICODEBAR_UPDATE_FIXTURES=1 后跑 `cargo test front_end_fixture`";
    let update = std::env::var_os("KIMICODEBAR_UPDATE_FIXTURES").is_some();
    match (std::fs::read_to_string(path), update) {
        (Ok(current), false) => {
            let on_disk: serde_json::Value = serde_json::from_str(&current)
                .unwrap_or_else(|e| panic!("样本 {} 不是合法 JSON: {e}", path.display()));
            let fresh: serde_json::Value = serde_json::from_str(&rendered).unwrap();
            assert_eq!(
                on_disk,
                fresh,
                "前端样本 {} 与真实序列化不一致（契约变了却没更新样本）；{regenerate}",
                path.display()
            );
        }
        (_, true) => {
            std::fs::write(path, rendered).unwrap();
            println!("已重新生成前端样本 {}", path.display());
        }
        (Err(e), false) => panic!("前端样本 {} 缺失（{e}）；{regenerate}", path.display()),
    }
}

#[test]
fn front_end_fixture_data_health_and_panel_state_are_real_serialization() {
    let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();

    // v1.12.0 老用户的配置目录：升级样本原样拷进隔离目录
    let upgrade_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/upgrade/v1.12.0");
    let settings: storage::Settings =
        serde_json::from_str(&std::fs::read_to_string(upgrade_dir.join("settings.json")).unwrap())
            .unwrap();
    let ids: Vec<String> = settings.accounts.iter().map(|a| a.id.clone()).collect();
    let (dir, service) = setup_extra_key_env(settings.accounts.clone());
    for name in UPGRADE_FILES {
        std::fs::copy(upgrade_dir.join(name), dir.join(name)).unwrap();
    }

    // 真实启动预热：内存态从 v1.12.0 的 cache-<id>.json 恢复（月度成功时间在旧缓存里没有）
    let state = AppState::new();
    let mut inner = state.inner.lock().unwrap();
    assert_eq!(
        inner.accounts[KIMI_KEY].monthly_fetched_at, None,
        "v1.12.0 缓存不带月度成功时间"
    );

    // 升级后的第一轮刷新：
    // - 账号 1：配额刷新成功（沿用缓存里的额度形状，时间记为现在）、月度登录态失效
    // - GLM 团队号：网络不可达——保留旧值与旧的成功时间，只记错误类别
    let kept = inner.accounts[KIMI_KEY]
        .last_quota
        .as_ref()
        .map(|(quota, _)| quota.clone())
        .expect("账号 1 应有 v1.12.0 缓存额度");
    let round = vec![
        AccountOutcomes {
            account_id: KIMI_KEY.to_string(),
            outcome: FetchOutcome::Success(Box::new((kept, NOW, "{}".to_string()))),
            monthly_epoch: 0,
            monthly_outcome: MonthlyOutcome::Unauthorized,
            membership_level: None,
        },
        AccountOutcomes {
            account_id: GLM_TEAM.to_string(),
            outcome: FetchOutcome::Unreachable(UNREACHABLE_MESSAGE.to_string()),
            monthly_epoch: 0,
            monthly_outcome: MonthlyOutcome::NoToken,
            membership_level: None,
        },
    ];
    let (panel, any_success) = apply_outcomes(&mut inner, round, NOW);
    assert!(any_success);
    let settings = storage::load_settings().unwrap();

    // 凭证是否已配置：没有任何账号配网页凭证（月度来源因此只会是「未配置」或「有旧数据」）
    let credential = |_: &Account, kind: CredentialKind| kind == CredentialKind::Quota;
    let scan = read_json(&fixtures_dir().join("local-scan.json"));
    let health = |section: &str| {
        let local: ScanHealth = serde_json::from_value(scan[section]["health"].clone()).unwrap();
        data_health_with(&inner, &settings, local, NOW, &credential)
    };
    let covered = health("coverage_ok");
    let partial = health("partial");

    // 样本本身的可信度前提（不成立则样本没有代表意义）
    assert!(!covered.loading && !partial.loading);
    assert_eq!(covered.now, NOW);
    assert_eq!(covered.remote_fresh_secs, 300);
    assert_eq!(covered.local_fresh_secs, 300);
    assert_eq!(covered.local_state, HealthState::Fresh);
    assert_eq!(covered.local.state, ScanStatus::Ok);
    assert_eq!(partial.local_state, HealthState::Fresh);
    assert_eq!(partial.local.state, ScanStatus::Partial);
    assert!(!partial.local.unassigned.measured);
    assert_eq!(covered.accounts.len(), 5);

    // 工作号（OAuth）：配额 30 秒前成功；月度既没数据也没配凭证 → 未配置
    let oauth = &covered.accounts[0];
    assert_eq!(oauth.quota.state, HealthState::Fresh);
    assert_eq!(oauth.quota.last_success_at, Some(FRESH_AT));
    assert_eq!(oauth.quota.age_secs, Some(30));
    let monthly = oauth.monthly.as_ref().expect("Kimi 账号有月度来源");
    assert_eq!(monthly.state, HealthState::NotConfigured);
    assert_eq!(monthly.last_success_at, None);

    // 账号 1：配额刚刷新；月度是 v1.12.0 的旧数据（成功时间未知）且登录态已失效
    let kimi = &covered.accounts[1];
    assert_eq!(kimi.provider, Provider::Kimi);
    assert_eq!(kimi.quota.state, HealthState::Fresh);
    assert_eq!(kimi.quota.last_success_at, Some(NOW));
    let monthly = kimi.monthly.as_ref().expect("Kimi 账号有月度来源");
    assert_eq!(monthly.state, HealthState::Stale);
    assert_eq!(monthly.last_success_at, None, "旧缓存没有月度成功时间");
    assert_eq!(monthly.age_secs, None);
    assert_eq!(monthly.error, Some(ErrorCategory::Unauthorized));
    assert!(monthly.auth_expired);

    // DeepSeek：只有余额来源，没有月度
    let deepseek = &covered.accounts[2];
    assert_eq!(deepseek.provider, Provider::DeepSeek);
    assert!(deepseek.monthly.is_none());
    assert_eq!(deepseek.quota.state, HealthState::Fresh);
    assert_eq!(deepseek.quota.last_success_at, Some(FRESH_AT));

    // GLM 团队号：刷新失败但保留旧值与旧的成功时间
    let glm = &covered.accounts[3];
    assert_eq!(glm.provider, Provider::Glm);
    assert_eq!(glm.quota.state, HealthState::Fresh);
    assert_eq!(glm.quota.last_success_at, Some(FRESH_AT));
    assert_eq!(glm.quota.error, Some(ErrorCategory::Network));

    // 老账号：缓存已超出刷新周期；月度登录态过期标记来自 v1.12.0 缓存
    let legacy = &covered.accounts[4];
    assert_eq!(
        legacy.provider,
        Provider::Kimi,
        "没有 provider 键的账号按 Kimi"
    );
    assert_eq!(legacy.quota.state, HealthState::Stale);
    assert_eq!(legacy.quota.last_success_at, Some(STALE_AT));
    assert_eq!(legacy.quota.age_secs, Some(420));
    let monthly = legacy.monthly.as_ref().expect("Kimi 账号有月度来源");
    assert_eq!(monthly.state, HealthState::Stale);
    assert!(monthly.auth_expired);

    // 面板快照：失败不丢旧值，成功清错误
    assert!(!panel.loading);
    assert_eq!(panel.accounts.len(), 5);
    let glm_panel = &panel.accounts[3];
    assert_eq!(glm_panel.error.as_deref(), Some(UNREACHABLE_MESSAGE));
    assert_eq!(glm_panel.fetched_at, Some(FRESH_AT));
    assert_eq!(
        glm_panel
            .quota
            .as_ref()
            .and_then(|q| q.weekly.as_ref())
            .map(|w| w.percent_remaining),
        Some(80.0)
    );
    assert!(!glm_panel.low_warning, "刷新失败的账号不报低额");
    let kimi_panel = &panel.accounts[1];
    assert!(kimi_panel.quota.as_ref().unwrap().weekly.is_none());
    assert!(
        panel.accounts[4].quota.is_none(),
        "旧周缓存不恢复为当前配额"
    );
    assert!(!panel.accounts[4].low_warning, "旧周与过期月度不告警");
    assert_eq!(kimi_panel.error, None);
    assert_eq!(kimi_panel.fetched_at, Some(NOW));
    assert_eq!(
        kimi_panel.monthly_error.as_deref(),
        Some(MONTHLY_EXPIRED_MESSAGE)
    );

    keep_frontend_fixture(
        &fixtures_dir().join("data-health.json"),
        &HealthSamples { covered, partial },
    );
    keep_frontend_fixture(&fixtures_dir().join("panel-state.json"), &panel);

    drop(inner);
    drop(state);
    cleanup_extra_key_env(
        &dir,
        &service,
        &ids.iter().map(String::as_str).collect::<Vec<_>>(),
    );
}

/// 无窗口命令层端到端：`AppState::data_health()`（get_data_health 命令主体）+
/// `local_usage::scan().for_account()`（get_local_usage 命令主体）+ `snapshot()`。
/// 覆盖：失败保留成功时间、陈旧、未配置、部分覆盖下未归属下界、逐桶精确数值与未识别日志计数。
/// 本测试是 bin 测试进程内唯一调用 `local_usage::scan()` 的用例（进程内 180s 缓存不串扰）。
#[test]
#[allow(clippy::await_holding_lock)]
fn data_health_and_local_usage_commands_cover_partial_and_unassigned() {
    let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
    let prev_home = std::env::var_os("USERPROFILE");
    let prev_home_alt = std::env::var_os("HOME");
    let prev_wsl = std::env::var_os("KIMICODEBAR_WSL_ROOT");

    let now = now_unix();
    let accounts = vec![
        serde_json::from_str(
            r#"{"id":"acc-1","name":"账号 1","provider":"kimi","login_method":"api_key"}"#,
        )
        .unwrap(),
        serde_json::from_str(r#"{"id":"acc-old","name":"老账号","provider":"kimi"}"#).unwrap(),
        serde_json::from_str(
            r#"{"id":"acc-none","name":"未配置号","provider":"kimi","login_method":"api_key"}"#,
        )
        .unwrap(),
    ];
    let (dir, service) = setup_extra_key_env(accounts);
    creds::save_api_key("acc-1", "sk-kimi-audit-account1").unwrap();
    storage::save_cache(
        "acc-1",
        &storage::CachedQuota {
            quota: serde_json::from_value(serde_json::json!({
                "weekly": {"used": 70.0, "limit": 100.0, "remaining": 30.0, "percent_remaining": 30.0},
                "five_hour": {"used": 20.0, "limit": 100.0, "remaining": 80.0, "percent_remaining": 80.0}
            }))
            .unwrap(),
            fetched_at: now - 30,
            monthly: Some(
                serde_json::from_value(
                    serde_json::json!({"total_pct": 16.12, "kimi_pct": 11.12, "code_pct": 5.0}),
                )
                .unwrap(),
            ),
            monthly_expired: false,
            deepseek_balance: None,
            monthly_fetched_at: None,
        },
    )
    .unwrap();
    storage::save_cache(
        "acc-old",
        &storage::CachedQuota {
            quota: serde_json::from_value(serde_json::json!({
                "weekly": {"used": 10.0, "limit": 100.0, "remaining": 90.0, "percent_remaining": 90.0}
            }))
            .unwrap(),
            fetched_at: 1_785_124_800,
            monthly: None,
            monthly_expired: false,
            deepseek_balance: None,
            monthly_fetched_at: None,
        },
    )
    .unwrap();

    let home = dir.join("home");
    let wire_dir = home.join(".kimi-code/sessions/wd/s1/agents/main");
    std::fs::create_dir_all(&wire_dir).unwrap();
    std::fs::write(
        home.join(".kimi-code/config.toml"),
        "[providers.\"managed:kimi-code\"]\napi_key = \"sk-kimi-audit-account1\"\n",
    )
    .unwrap();
    let yesterday = (chrono::Utc::now() - chrono::Duration::days(1)).timestamp_millis();
    std::fs::write(
        wire_dir.join("wire.jsonl"),
        format!("{{\"type\":\"usage.record\",\"model\":\"kimi-code/k3\",\"usage\":{{\"inputOther\":600,\"output\":400}},\"time\":{yesterday}}}\n"),
    )
    .unwrap();
    let secondary = home.join(".kimi-code-secondary");
    let secondary_wire = secondary.join("sessions/wd/s1/agents/main");
    std::fs::create_dir_all(&secondary_wire).unwrap();
    std::fs::write(
        secondary.join("config.toml"),
        "[providers.\"managed:kimi-code\"]\napi_key = \"sk-kimi-audit-unknown\"\n",
    )
    .unwrap();
    std::fs::write(
        secondary_wire.join("wire.jsonl"),
        format!("{{\"type\":\"usage.record\",\"model\":\"kimi-code/k3\",\"usage\":{{\"inputOther\":800,\"output\":200}},\"time\":{yesterday}}}\n{{\"type\":\"usage.record\",\"model\":\"kimi-code/k3\"}}\nnot-json\n"),
    )
    .unwrap();
    let mut settings = storage::load_settings().unwrap();
    settings.extra_scan_dirs = vec![dir.join("missing-share").to_string_lossy().into_owned()];
    storage::save_settings(&settings).unwrap();
    std::env::set_var("USERPROFILE", &home);
    std::env::set_var("HOME", &home);
    std::env::set_var("KIMICODEBAR_WSL_ROOT", dir.join("wsl"));

    let state = AppState::new();
    {
        let mut inner = state.inner.lock().unwrap();
        let rt = inner.accounts.get_mut("acc-1").unwrap();
        rt.error = Some("网络错误，展示缓存数据".to_string());
        rt.error_category = Some(ErrorCategory::Network);
        rt.quota_fetch = QuotaFetchStatus::Unreachable;
    }

    let view = kimicodebar::local_usage::scan();
    let acc1_stats = view.for_account("acc-1");
    assert_eq!(acc1_stats.today_tokens, 0, "今天无事件：数字为 0");
    assert_eq!(
        acc1_stats.measured,
        Some(false),
        "额外目录不可达：0 只是下界，不是实测零"
    );
    assert_eq!(acc1_stats.yesterday_tokens, 1_000, "600 + 400 逐桶精确入账");
    let unassigned_stats = view.for_account("unassigned");
    assert_eq!(unassigned_stats.yesterday_tokens, 1_000);
    assert_eq!(unassigned_stats.measured, Some(false));

    let health = state.data_health();
    assert_eq!(health.accounts.len(), 3);
    assert_eq!(health.accounts[0].quota.state, HealthState::Fresh);
    assert_eq!(health.accounts[0].quota.last_success_at, Some(now - 30));
    assert_eq!(health.accounts[0].quota.error, Some(ErrorCategory::Network));
    assert_eq!(
        health.accounts[0].monthly.as_ref().unwrap().state,
        HealthState::Stale
    );
    assert_eq!(health.accounts[1].quota.state, HealthState::Stale);
    assert_eq!(
        health.accounts[1].quota.last_success_at,
        Some(1_785_124_800)
    );
    assert_eq!(health.accounts[2].quota.state, HealthState::NotConfigured);
    assert_eq!(health.local.state, ScanStatus::Partial);
    assert!(!health.local.unassigned.measured);
    assert_eq!(health.local.unassigned.week_tokens, 1_000);
    assert_eq!(health.local.unassigned.events, 1);
    assert_eq!(health.local.lines_total.usage, 2);
    assert_eq!(health.local.lines_total.unrecognized, 2);
    assert_eq!(health.local.unrecognized_total.len(), 2);

    // 契约序列化往返：与前端 `get_data_health` / `get_panel_state` / `get_local_usage` 收到的 JSON 同形
    let health_json = serde_json::to_value(&health).unwrap();
    assert_eq!(health_json["accounts"][0]["quota"]["state"], "fresh");
    assert_eq!(health_json["accounts"][0]["quota"]["error"], "network");
    assert_eq!(health_json["local"]["unassigned"]["week_tokens"], 1_000);
    let stats_json = serde_json::to_value(&acc1_stats).unwrap();
    assert_eq!(stats_json["today_tokens"], 0);
    assert_eq!(stats_json["measured"], serde_json::Value::Bool(false));
    let panel = state.snapshot();
    assert_eq!(panel.accounts[0].fetched_at, Some(now - 30));
    assert_eq!(
        panel.accounts[0]
            .quota
            .as_ref()
            .and_then(|q| q.five_hour.as_ref())
            .map(|w| w.percent_remaining),
        Some(80.0)
    );
    assert!(panel.accounts[0].quota.as_ref().unwrap().weekly.is_none());

    let _ = creds::clear_api_key("acc-1");
    match prev_home {
        Some(v) => std::env::set_var("USERPROFILE", v),
        None => std::env::remove_var("USERPROFILE"),
    }
    match prev_home_alt {
        Some(v) => std::env::set_var("HOME", v),
        None => std::env::remove_var("HOME"),
    }
    match prev_wsl {
        Some(v) => std::env::set_var("KIMICODEBAR_WSL_ROOT", v),
        None => std::env::remove_var("KIMICODEBAR_WSL_ROOT"),
    }
    cleanup_extra_key_env(&dir, &service, &["acc-1", "acc-old", "acc-none"]);
}
