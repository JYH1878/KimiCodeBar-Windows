//! 后台定时轮询：按设置间隔刷新全部账号；某账号低额度由无到有时发一次系统通知
//! （文案带账号名）；某账号 5 小时窗口重置前 15 分钟内（且剩余量 > 0）提醒一次"建议用完"。
//!
//! 刷新模式（settings.adaptive_refresh，默认开）：
//! 自适应 = 近 10 分钟内有新 token 消耗（本地 wire.jsonl 扫描的 machine_last_event_at）按 1 分钟轮询，
//! 静默按用户配置间隔；固定 = 恒按用户配置间隔。

use std::collections::HashSet;
use std::future::Future;
use std::time::Duration;

use chrono::{DateTime, Local, Timelike, Utc};
use kimicodebar::local_usage;
use kimicodebar::quota::monthly_needs_low_warning;
use kimicodebar::quota_assistant::notifications::{DeliveryGate, Event, NoticeState, Reading};
use kimicodebar::quota_assistant::WindowKind;
use kimicodebar::storage;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;
use tokio::time::{interval, MissedTickBehavior};

use crate::commands::{do_refresh, AccountPanel, AppState, QuotaFetchStatus};
use kimicodebar::i18n;

/// 重置提醒提前量：进入重置前 15 分钟窗口才提醒
const RESET_REMIND_WINDOW_MIN: i64 = 15;
/// 活跃判定窗口：最近一次 token 消耗距今 ≤ 10 分钟记为活跃（恰好 10 分钟算活跃）
const ACTIVE_WINDOW_MS: i64 = 10 * 60 * 1000;
/// 自适应模式下活跃时的轮询间隔（秒）：写死 1 分钟
const ACTIVE_INTERVAL_SECS: u64 = 60;

/// 启动轮询任务：立即刷一次，之后按 settings.refresh_interval_min 分钟循环；
/// 自适应模式下活跃期收紧为 1 分钟（规则见 current_interval_secs）。
pub fn start(app: AppHandle) {
    // setup 在主线程执行、不在 tokio runtime 上下文里，
    // 必须用 tauri::async_runtime::spawn（内部惰性解析 runtime）
    tauri::async_runtime::spawn(async move {
        let mut current_secs = current_interval_secs().await;
        let mut timer = interval(Duration::from_secs(current_secs));
        // 单次刷新可能超过间隔时，错过的 tick 顺延而非补发，避免连续重刷
        timer.set_missed_tick_behavior(MissedTickBehavior::Delay);

        if crate::commands::total_silence() {
            tracing::info!(
                "KCB_TOTAL_SILENCE=1：轮询全静默模式（只做网络+落盘，tray/notify/emit 全跳过）"
            );
        }

        let mut boot_low: HashSet<_> = app
            .state::<AppState>()
            .snapshot()
            .accounts
            .into_iter()
            .filter(|account| account.low_warning)
            .map(|account| account.account.id)
            .collect();
        // 取证：轮询轮次序号（探针行带号，便于与踢人钟表时刻对齐）
        let mut round: u64 = 0;

        loop {
            // tokio interval 首个 tick 立即完成：启动即刷一次
            timer.tick().await;
            round += 1;
            let silence = crate::commands::total_silence();

            let started_at = Utc::now().timestamp();
            // Reuse only an already-running, successful first round.
            // All timer checks, notifications and local scans stay below.
            let joined = if round == 1 {
                app.state::<AppState>().first_tick(started_at).await
            } else {
                None
            };
            let panel = match joined {
                Some(panel) => panel,
                None => do_refresh(&app).await,
            };
            // Local usage discovery must also run when every remote account is unavailable.
            crate::commands::refresh::kick_local_scan(&app);
            let settings = storage::load_settings().unwrap_or_default();
            let now = Utc::now();
            let local = now.with_timezone(&Local);
            let quiet = settings.quota_assistant.quiet.is_some_and(|schedule| {
                schedule.contains((local.hour() * 60 + local.minute()) as u16)
            });
            let fullscreen = !silence && !quiet && kimicodebar::fullscreen::fullscreen_app_active();
            let gate = DeliveryGate {
                silence,
                quiet,
                fullscreen,
            };
            let mut actions = Vec::new();
            let mut recovery_changed = false;
            for account in &panel.accounts {
                if account.quota_fetch != QuotaFetchStatus::Live
                    || account.error.is_some()
                    || !account.fetched_at.is_some_and(|at| at >= started_at)
                {
                    continue;
                }
                let skip_low = boot_low.remove(&account.account.id);
                let (events, changed) = app
                    .state::<AppState>()
                    .update_recovery(&account.account.id, || {
                        evaluate_notices(account, &settings, now, started_at, skip_low)
                    })
                    .unwrap_or_default();
                recovery_changed |= changed;
                gate.deliver(events, |event, window| {
                    if send_notice(
                        &app,
                        account,
                        event,
                        window,
                        &settings,
                        now,
                        panel.accounts.len() > 1,
                    ) {
                        actions.push(format!("{}:{event:?}:{window}", account.account.name));
                    }
                });
            }
            if recovery_changed && !silence {
                let _ = app.emit("quota-updated", app.state::<AppState>().panel_update(false));
            }
            // 取证日志（2026-09-08 验收后按拍板降级：只在动作实际发送或全静默模式下打，
            // 不再每轮一行）：汇总本轮 tray/notify/emit 动作 + 全屏守卫判定过程
            //（QUNS 原始值 + 前台窗口几何），与被踢钟表时刻对照即可定位「踢人瞬间谁在碰系统」
            let tray_action = crate::tray::take_last_tray_action().unwrap_or(if silence {
                "skipped-silence"
            } else {
                "not-run"
            });
            let any_sent = tray_action == "sent" || !actions.is_empty();
            if any_sent || silence {
                let probe = kimicodebar::fullscreen::probe();
                tracing::info!(
                    "轮询探针 #{round}: tray={tray_action} emit={} notifications=[{}] quns={:?} heuristic={} guard={} silence={silence} 前台={:?}",
                    if silence { "skipped-silence" } else { "sent" },
                    actions.join(","),
                    probe.quns,
                    probe.heuristic,
                    probe.guard,
                    probe.foreground,
                );
            }

            // 设置页改了间隔 / 自适应活跃度翻转：重建 interval
            // （下一次 tick 立即触发，顺带马上刷一次，活跃期加密即时生效）
            let secs = current_interval_secs().await;
            if secs != current_secs {
                current_secs = secs;
                timer = interval(Duration::from_secs(secs));
                timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
            }
        }
    });
}

/// 多账号时给通知正文加账号名前缀（"·" 分隔，语言中立）；单账号原样返回
fn with_account_name(multi: bool, name: &str, body: &str) -> String {
    if multi {
        format!("{name} · {body}")
    } else {
        body.to_string()
    }
}

/// 等待本地扫描的上限（见 scan_or_latest）：常态下扫描命中 180s 节流缓存、毫秒级返回；
/// 只有首个全量扫描或卡住的来源才会等满这段时间
const SCAN_WAIT: Duration = Duration::from_millis(2000);

/// 当前应使用的轮询间隔（秒）：固定模式直接用用户配置；
/// 自适应模式按本地用量活跃度在 1 分钟与用户配置间切换。
/// 用量扫描自带 180s 进程内节流（local_usage::scan），1 分钟 tick 下不会每轮都读盘；
/// 扫描线程 panic / 超时按旧结果容忍，轮询主循环不受影响
async fn current_interval_secs() -> u64 {
    let settings = storage::load_settings().unwrap_or_default();
    let user_secs = settings.refresh_interval_secs();
    let active = if settings.adaptive_refresh {
        let view = scan_or_latest(
            local_usage::scan_in_flight(),
            SCAN_WAIT,
            || tokio::task::spawn_blocking(local_usage::scan_times),
            local_usage::latest_times,
        )
        .await;
        usage_active(Utc::now().timestamp_millis(), view.machine_last_event_at)
    } else {
        false
    };
    poll_interval_secs(settings.adaptive_refresh, active, user_secs)
}

/// 等一次本地扫描，最多 `budget`（纯调度逻辑，扫描任务体入参便于单测）：
/// - 已有扫描在跑：不等也不排队，直接用最近一次完成的结果（`fallback`）；
/// - 预算内完成：用它的结果；
/// - 等不到（扫描卡住）或线程异常：同样回退，不重试、不积压——卡住的扫描线程
///   自己跑完会更新缓存，下一轮自然用上。
///
/// 轮询主循环因此永远不会被本地扫描拖住
async fn scan_or_latest<T, F, Fut>(
    in_flight: bool,
    budget: Duration,
    scan: F,
    fallback: impl FnOnce() -> T,
) -> T
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<T, tokio::task::JoinError>>,
{
    if in_flight {
        return fallback();
    }
    match tokio::time::timeout(budget, scan()).await {
        Ok(Ok(view)) => view,
        Ok(Err(_)) | Err(_) => fallback(),
    }
}

/// 活跃判定纯函数：最近一次 usage.record 事件距今 ≤ 10 分钟为活跃（恰好 10 分钟算活跃）。
/// None（从未扫到消耗）按静默；事件时间戳在未来（时钟回拨/写入方时钟偏快）差值为负，
/// 同样 ≤ 窗口按活跃——刚烧过 token 多刷几次无害
fn usage_active(now_ms: i64, last_event_ms: Option<i64>) -> bool {
    match last_event_ms {
        Some(ts) => now_ms - ts <= ACTIVE_WINDOW_MS,
        None => false,
    }
}

/// 轮询间隔选择纯函数：自适应模式且活跃 → 1 分钟；其余 → 用户配置间隔
fn poll_interval_secs(adaptive: bool, active: bool, user_secs: u64) -> u64 {
    if adaptive && active {
        ACTIVE_INTERVAL_SECS
    } else {
        user_secs
    }
}

/// 是否到达重置提醒时机：重置时刻在未来 0–15 分钟内（恰好 15 分钟算在内，
/// 已过期/恰好到点不算），且该重置时刻尚未提醒过。
/// 纯函数，时间全部入参化以便单测。
fn reset_remind_due(
    now: DateTime<Utc>,
    reset_time: DateTime<Utc>,
    last_reminded: Option<DateTime<Utc>>,
) -> bool {
    if last_reminded == Some(reset_time) {
        return false;
    }
    now < reset_time && reset_time - now <= chrono::Duration::minutes(RESET_REMIND_WINDOW_MIN)
}

fn evaluate_notices(
    account: &AccountPanel,
    settings: &storage::Settings,
    now: DateTime<Utc>,
    started_at: i64,
    skip_boot_low: bool,
) -> (Vec<(Event, &'static str)>, Option<i64>) {
    let id = &account.account.id;
    let mut state = NoticeState::load(id);
    let previous = state.clone();
    let mut events = decide_notices(&mut state, account, settings, now, started_at);
    if state != previous {
        if let Err(error) = state.save(id) {
            tracing::warn!("Could not persist quota notices for {id}: {error}");
            return (Vec::new(), previous.recovered_at);
        }
    }
    if skip_boot_low && previous == NoticeState::default() {
        events.retain(|(event, _)| *event != Event::Low);
    }
    (events, state.recovered_at)
}

fn apply_notice_policy(
    events: &mut Vec<(Event, &'static str)>,
    account: &AccountPanel,
    settings: &storage::Settings,
) {
    let prefs = &settings.quota_assistant;
    let policy = prefs
        .accounts
        .get(&account.account.id)
        .copied()
        .unwrap_or_default();
    events.retain(|(event, _)| {
        policy.allows(
            prefs.defaults,
            *event,
            settings.low_warn_enabled && !account.account.is_deepseek(),
        )
    });
}

fn decide_notices(
    state: &mut NoticeState,
    account: &AccountPanel,
    settings: &storage::Settings,
    now: DateTime<Utc>,
    started_at: i64,
) -> Vec<(Event, &'static str)> {
    let mut readings = Vec::new();
    let threshold = settings.warn_threshold_pct;
    if account.account.provider == "kimi"
        && !account
            .quota
            .as_ref()
            .is_some_and(|q| q.business || q.weekly.is_some())
        && (account
            .quota
            .as_ref()
            .is_some_and(|q| q.five_hour.is_some())
            || account.monthly_from_quota)
    {
        state.retire_weekly();
    }
    if let Some(quota) = &account.quota {
        let (five, week) = account.glm_window_trust.unwrap_or((true, true));
        for (window, detail, trusted) in [
            ("five_hour", &quota.five_hour, five),
            ("weekly", &quota.weekly, week),
        ] {
            if let Some(detail) = detail.as_ref().filter(|d| {
                trusted
                    && d.limit > 0.0
                    && d.percent_remaining.is_finite()
                    && d.reset_time.map_or(true, |reset| reset > now)
            }) {
                readings.push(Reading {
                    window,
                    reset: detail.reset_time.map(|reset| reset.timestamp()),
                    low: detail.percent_remaining < threshold,
                    empty: detail.remaining <= 0.0,
                });
            }
        }
        if let Some(total) = quota.total.as_ref().filter(|total| total.limit > 0.0) {
            readings.push(Reading {
                window: "total",
                reset: None,
                low: total.percent_remaining < threshold,
                empty: total.remaining <= 0.0,
            });
        }
    }
    if account
        .monthly_sampled_at
        .is_some_and(|at| at >= started_at)
    {
        if let Some(monthly) = account.active_monthly().filter(|monthly| {
            (0.0..=100.0).contains(&monthly.total_pct)
                && crate::commands::quota_view::reset_second(monthly)
                    .map_or(true, |t| t > now.timestamp())
        }) {
            readings.push(Reading {
                window: "monthly",
                reset: monthly
                    .reset_time
                    .as_deref()
                    .and_then(|time| DateTime::parse_from_rfc3339(time).ok())
                    .map(|time| time.timestamp()),
                low: monthly_needs_low_warning(monthly.total_pct, threshold),
                empty: monthly.total_pct >= 100.0,
            });
        }
    }
    if let Some(balance) = &account.deepseek_balance {
        let amount = kimicodebar::deepseek::models::valid_cny_amount(balance);
        let known_empty = amount.is_some_and(|amount| amount <= 0.0);
        if known_empty
            || (balance.availability_reported == Some(true)
                && (!balance.is_available || amount.is_some()))
        {
            readings.push(Reading {
                window: "balance",
                reset: None,
                low: account.low_warning,
                empty: !balance.is_available || known_empty,
            });
        }
    }
    let mut events = state.observe(now.timestamp(), &readings);
    if let Some((detail, reset)) = account
        .quota
        .as_ref()
        .and_then(|q| q.five_hour.as_ref())
        .and_then(|detail| Some((detail, detail.reset_time?)))
    {
        if account.glm_window_trust.map_or(true, |(five, _)| five)
            && !detail.conflicting
            && detail.remaining > 0.0
            && reset_remind_due(now, reset, None)
            && state.claim(
                Event::Reset,
                "five_hour",
                reset.timestamp(),
                now.timestamp(),
            )
        {
            events.push((Event::Reset, "five_hour"));
        }
    }
    for estimate in &account.estimates {
        // Validate the full short-window identity before consuming its one notification.
        if estimate.kind != WindowKind::FiveHour
            || estimate.sampled_at < started_at
            || estimate.sampled_at > now.timestamp()
            || !estimate.before_reset
            || estimate.stationary
            || estimate.sample_count < 3
            || estimate.span_seconds < 600
            || !estimate
                .rate_pph
                .is_some_and(|rate| rate.is_finite() && rate > 0.0)
            || account
                .quota
                .as_ref()
                .and_then(|q| q.five_hour.as_ref())
                .is_some_and(|d| d.conflicting)
            || !estimate
                .exhaust_at
                .is_some_and(|eta| now.timestamp() < eta && eta < estimate.reset)
            || !readings
                .iter()
                .any(|r| r.window == "five_hour" && !r.empty && r.reset == Some(estimate.reset))
        {
            continue;
        }
        let window = "five_hour";
        if state.claim(Event::Risk, window, estimate.reset, now.timestamp()) {
            events.push((Event::Risk, window));
        }
    }
    apply_notice_policy(&mut events, account, settings);
    events
}

fn send_notice(
    app: &AppHandle,
    account: &AccountPanel,
    event: Event,
    window: &str,
    settings: &storage::Settings,
    now: DateTime<Utc>,
    multi: bool,
) -> bool {
    let lang = i18n::resolve(settings.language.as_deref());
    let zh = lang == i18n::Lang::Zh;
    let quota = account.quota.as_ref();
    let window_label = match (window, zh) {
        ("five_hour", true) => "5 小时额度",
        ("five_hour", false) => "5-hour quota",
        ("weekly", true) => "7 天额度",
        ("weekly", false) => "7-day quota",
        ("monthly", true) => "月度额度",
        ("monthly", false) => "Monthly quota",
        (_, true) => "账号额度",
        (_, false) => "Account quota",
    };
    let (title, body) = match event {
        Event::Low => {
            let summary = if let Some(balance) = &account.deepseek_balance {
                i18n::deepseek_summary(lang, balance)
            } else if account.active_monthly().is_some() || quota.is_some() {
                format!("{window_label} · {}", account.quota_summary(lang))
            } else {
                window_label.to_owned()
            };
            (
                i18n::low_warning_title(lang),
                i18n::low_warning_body(lang, &summary),
            )
        }
        Event::Reset => {
            let Some(detail) = quota.and_then(|q| q.five_hour.as_ref()) else {
                return false;
            };
            let Some(reset) = detail.reset_time else {
                return false;
            };
            let mins = ((reset - now).num_seconds() as f64 / 60.0).round().max(1.0) as i64;
            (
                i18n::reset_reminder_title(lang),
                if detail.ratio_only {
                    let pct = detail.percent_remaining;
                    let at = detail.reset_time_text();
                    if zh {
                        format!("5 小时额度剩余 {pct:.1}%，约 {mins} 分钟后重置（{at}）")
                    } else {
                        format!("5h quota: {pct:.1}% left, resets in about {mins} min ({at})")
                    }
                } else {
                    i18n::reset_reminder_body(
                        lang,
                        detail.remaining,
                        detail.limit,
                        mins,
                        &detail.reset_time_text(),
                    )
                },
            )
        }
        Event::Recovered => {
            if zh {
                ("额度已恢复", "本次刷新确认账号额度已恢复可用。".to_owned())
            } else {
                (
                    "Quota available again",
                    "The latest refresh confirmed that the account has quota available.".to_owned(),
                )
            }
        }
        Event::Risk => {
            if zh {
                (
                    "预计重置前耗尽",
                    format!("{window_label} · 按近期消耗速度估算"),
                )
            } else {
                (
                    "Estimated to run out before reset",
                    format!("{window_label} · Based on recent usage"),
                )
            }
        }
    };
    // Recheck the system guards immediately before calling the notification API.
    if crate::commands::total_silence() || kimicodebar::fullscreen::fullscreen_app_active() {
        return false;
    }
    tracing::info!(
        "notification.show caller=polling event={event:?} window={window} account={}",
        account.account.name
    );
    let body = with_account_name(multi, &account.account.name, &body);
    app.notification()
        .builder()
        .title(title)
        .body(body)
        .show()
        .is_ok()
}
pub(crate) fn notify_zcode_discovery(app: &AppHandle) {
    let settings = storage::load_settings().unwrap_or_default();
    let now = Local::now();
    let allowed = || {
        !crate::commands::total_silence()
            && !kimicodebar::fullscreen::fullscreen_app_active()
            && !settings
                .quota_assistant
                .quiet
                .is_some_and(|schedule| schedule.contains((now.hour() * 60 + now.minute()) as u16))
    };
    if !allowed() {
        return;
    }
    if let Err(error) = kimicodebar::local_usage::zcode_attribution::deliver_notice(|| {
        if !allowed() {
            return false;
        }
        let (title, body) = if i18n::resolve(settings.language.as_deref()) == i18n::Lang::Zh {
            ("发现 ZCode 会员用量", "在账号管理中关联 GLM 账号")
        } else {
            (
                "ZCode membership usage found",
                "Link a GLM account in Account management",
            )
        };
        show_zcode_notice(app, title, body)
    }) {
        tracing::warn!("ZCode association discovery could not check the local ledger: {error}");
    }
}

#[cfg(windows)]
fn show_zcode_notice(app: &AppHandle, title: &str, body: &str) -> bool {
    use tauri_winrt_notification::Toast;

    // Match the notification plugin's application ID for local Tauri builds.
    let development_build = std::env::current_exe().ok().is_some_and(|exe| {
        exe.parent()
            .is_some_and(|path| path.ends_with("target/debug") || path.ends_with("target/release"))
    });
    let app_id = if development_build {
        Toast::POWERSHELL_APP_ID
    } else {
        &app.config().identifier
    };
    let activation = app.clone();
    let result = Toast::new(app_id)
        .title(title)
        .text1(body)
        .on_activated(move |_| {
            let window_app = activation.clone();
            let _ = activation.run_on_main_thread(move || {
                crate::commands::open_settings(window_app, Some("zcode-attribution".to_owned()));
            });
            Ok(())
        })
        .show();
    if let Err(error) = &result {
        tracing::warn!("ZCode association notification could not be shown: {error}");
    }
    result.is_ok()
}

#[cfg(not(windows))]
fn show_zcode_notice(app: &AppHandle, title: &str, body: &str) -> bool {
    app.notification()
        .builder()
        .title(title)
        .body(body)
        .show()
        .is_ok()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Instant;

    use super::*;
    use chrono::Duration;

    fn at(secs: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(secs, 0).unwrap()
    }

    #[test]
    fn due_exactly_15_minutes_before() {
        // 恰好 15 分钟：在提醒窗口内
        let now = at(1_000_000);
        let reset = now + Duration::minutes(15);
        assert!(reset_remind_due(now, reset, None));
    }

    #[test]
    fn due_14_9_minutes_before() {
        // 14.9 分钟：在窗口内
        let now = at(1_000_000);
        let reset = now + Duration::seconds(14 * 60 + 54);
        assert!(reset_remind_due(now, reset, None));
    }

    #[test]
    fn not_due_beyond_15_minutes() {
        // 超过 15 分钟：还没到提醒时机
        let now = at(1_000_000);
        let reset = now + Duration::minutes(15) + Duration::seconds(1);
        assert!(!reset_remind_due(now, reset, None));
    }

    #[test]
    fn not_due_when_reset_passed_or_now() {
        // 已过期不提醒；恰好到点（差值为 0）也不算"即将"重置
        let now = at(1_000_000);
        assert!(!reset_remind_due(now, now - Duration::seconds(1), None));
        assert!(!reset_remind_due(now, now, None));
    }

    #[test]
    fn not_due_when_same_reset_already_reminded() {
        // 同一重置时刻已提醒过：不重复提醒
        let now = at(1_000_000);
        let reset = now + Duration::minutes(10);
        assert!(!reset_remind_due(now, reset, Some(reset)));
    }

    #[test]
    fn due_again_for_new_reset_time() {
        // 提醒过的是旧时刻，进入窗口的是新重置时刻：仍需提醒
        let now = at(1_000_000);
        let old_reset = now - Duration::hours(5);
        let new_reset = now + Duration::minutes(10);
        assert!(reset_remind_due(now, new_reset, Some(old_reset)));
    }

    // ---- 多账号通知正文：账号名前缀 ----

    #[test]
    fn account_name_prefixed_only_when_multi() {
        // 多账号：前缀账号名消歧（GOAL 拍板"文案带账号名"）
        assert_eq!(
            with_account_name(true, "工作号", "7天剩余 8%"),
            "工作号 · 7天剩余 8%"
        );
        // 单账号：无前缀（无可消歧对象，保持旧版文案）
        assert_eq!(
            with_account_name(false, "账号 1", "7天剩余 8%"),
            "7天剩余 8%"
        );
    }

    // ---- 自适应刷新：活跃判定与间隔选择 ----

    #[test]
    fn adaptive_refresh_active_within_10_minutes() {
        let now_ms = at(1_000_000).timestamp_millis();
        // 9 分 59 秒前有消耗：活跃
        assert!(usage_active(now_ms, Some(now_ms - (9 * 60 + 59) * 1000)));
        // 事件时间戳在未来（时钟回拨）：差值为负，按活跃
        assert!(usage_active(now_ms, Some(now_ms + 60_000)));
    }

    #[test]
    fn adaptive_refresh_silent_beyond_10_minutes_or_no_events() {
        let now_ms = at(1_000_000).timestamp_millis();
        // 10 分 零 1 秒前的消耗：静默
        assert!(!usage_active(now_ms, Some(now_ms - (10 * 60 + 1) * 1000)));
        // 从未扫到消耗：静默
        assert!(!usage_active(now_ms, None));
    }

    #[test]
    fn adaptive_refresh_exactly_10_minutes_counts_active() {
        // 恰好 10 分钟归活跃侧（与 reset_remind_due"恰好 15 分钟算在内"同惯例：
        // "近 10 分钟内"含端点；偏向活跃只是多刷一次，代价低）
        let now_ms = at(1_000_000).timestamp_millis();
        assert!(usage_active(now_ms, Some(now_ms - 10 * 60 * 1000)));
    }

    #[test]
    fn adaptive_refresh_interval_choice() {
        // 自适应 + 活跃 → 写死 1 分钟
        assert_eq!(poll_interval_secs(true, true, 300), ACTIVE_INTERVAL_SECS);
        // 自适应 + 静默 → 用户配置间隔
        assert_eq!(poll_interval_secs(true, false, 300), 300);
        // 固定模式：无论活跃与否都按用户配置
        assert_eq!(poll_interval_secs(false, true, 300), 300);
        assert_eq!(poll_interval_secs(false, false, 300), 300);
    }

    // ---- 自适应活跃度取扫描结果：不被扫描拖住 ----

    fn budget(ms: u64) -> std::time::Duration {
        std::time::Duration::from_millis(ms)
    }

    /// 已有扫描在跑：不等待、不启动新扫描，直接用最近一次完成的结果
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn polling_does_not_wait_or_queue_behind_a_running_scan() {
        let polled = AtomicBool::new(false);
        let started = Instant::now();
        let view = scan_or_latest(
            true,
            budget(30_000),
            || {
                polled.store(true, Ordering::SeqCst);
                async { Ok(7u8) }
            },
            || 99u8,
        )
        .await;
        assert_eq!(view, 99);
        assert!(
            !polled.load(Ordering::SeqCst),
            "在途时不启动新扫描（不排队、不积压）"
        );
        assert!(started.elapsed() < budget(200));
    }

    /// 扫描卡住：只等到预算为止，回退到最近一次完成的结果；连续多轮每轮都只等一个预算，
    /// 等不到的那次扫描就地取消，不留下任何在途任务
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn polling_falls_back_to_latest_when_scan_hangs() {
        struct Probe(Arc<AtomicBool>);
        impl Drop for Probe {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        for round in 0..3 {
            let started = Instant::now();
            let cancelled = Arc::clone(&cancelled);
            let view = scan_or_latest(
                false,
                budget(50),
                || {
                    let cancelled = Arc::clone(&cancelled);
                    async move {
                        let _probe = Probe(cancelled);
                        std::future::pending::<Result<u8, tokio::task::JoinError>>().await
                    }
                },
                || 42u8,
            )
            .await;
            assert_eq!(view, 42, "第 {round} 轮：用旧结果判定活跃度");
            assert!(
                started.elapsed() < budget(2_000),
                "第 {round} 轮：只等一个预算，不随轮数累加"
            );
            assert!(
                cancelled.load(Ordering::SeqCst),
                "第 {round} 轮：等不到的扫描已被取消"
            );
        }
    }

    /// 预算内完成用新结果；扫描线程异常退出用旧结果
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn polling_uses_fresh_scan_and_tolerates_scan_failure() {
        let view = scan_or_latest(false, budget(5_000), || async { Ok(1u8) }, || 9u8).await;
        assert_eq!(view, 1);
        // 真实的任务异常：被 abort 的任务 await 得到 JoinError
        let view = scan_or_latest(
            false,
            budget(5_000),
            || {
                let handle = tokio::spawn(async { 1u8 });
                handle.abort();
                handle
            },
            || 9u8,
        )
        .await;
        assert_eq!(view, 9);
    }
}

#[cfg(test)]
mod quota_reliability_tests {
    use super::*;
    use kimicodebar::glm::models::parse_quota;

    fn glm_account(raw: &str) -> AccountPanel {
        let mut quota = parse_quota(raw).unwrap();
        let trust = kimicodebar::glm::models::prepare_assistant_quota(&mut quota, raw);
        let mut account = AccountPanel {
            quota: Some(quota),
            glm_window_trust: Some(trust),
            ..Default::default()
        };
        account.account.provider = "glm".into();
        account
    }

    fn monthly_account(used: f64, at: i64) -> AccountPanel {
        AccountPanel {
            credential: true,
            monthly_live: true,
            monthly_sampled_at: Some(at),
            monthly: Some(kimicodebar::kimi::web::MonthlyInfo {
                total_pct: used,
                kimi_pct: used,
                code_pct: 0.0,
                breakdown_unavailable: false,
                reset_time: Some(DateTime::from_timestamp(at + 3600, 0).unwrap().to_rfc3339()),
            }),
            quota_fetch: QuotaFetchStatus::Live,
            ..Default::default()
        }
    }

    #[test]
    fn monthly_low_threshold_controls_notification_delivery() {
        let at = 1_700_000_000;
        let mut settings = storage::Settings {
            low_warn_enabled: true,
            warn_threshold_pct: 30.0,
            ..Default::default()
        };
        for (threshold, used, low) in [
            (30.0, 70.0, false),
            (30.0, 70.1, true),
            (30.0, 69.9, false),
            (20.0, 80.1, true),
            (20.0, 80.0, false),
            (20.0, 79.9, false),
            (1.0, 99.0, false),
            (1.0, 99.1, true),
            (1.0, 100.0, true),
            (99.0, 1.0, false),
            (99.0, 1.1, true),
        ] {
            settings.warn_threshold_pct = threshold;
            let events = decide_notices(
                &mut NoticeState::default(),
                &monthly_account(used, at),
                &settings,
                DateTime::from_timestamp(at, 0).unwrap(),
                at,
            );
            let mut sink = Vec::new();
            DeliveryGate::default().deliver(events, |event, window| sink.push((event, window)));
            assert_eq!(
                sink,
                if low {
                    vec![(Event::Low, "monthly")]
                } else {
                    vec![]
                },
                "threshold {threshold}, used {used}"
            );
        }

        settings.warn_threshold_pct = 30.0;
        let mut state = NoticeState::default();
        let mut sink = Vec::new();
        let mut account = monthly_account(69.9, at);
        for (step, used, delivered) in [(0, 69.9, 0), (1, 70.0, 0), (2, 70.1, 1), (3, 70.2, 1)] {
            let now = at + step * 60;
            account.monthly.as_mut().unwrap().total_pct = used;
            account.monthly_sampled_at = Some(now);
            let events = decide_notices(
                &mut state,
                &account,
                &settings,
                DateTime::from_timestamp(now, 0).unwrap(),
                now,
            );
            DeliveryGate::default().deliver(events, |event, window| sink.push((event, window)));
            assert_eq!(sink.len(), delivered, "step {step}");
        }
        assert_eq!(sink, vec![(Event::Low, "monthly")]);
    }

    #[test]
    fn monthly_low_threshold_keeps_stale_credential_and_silence_guards() {
        let at = 1_700_000_000;
        let now = DateTime::from_timestamp(at, 0).unwrap();
        let settings = storage::Settings {
            low_warn_enabled: true,
            ..Default::default()
        };
        let live = monthly_account(90.0, at);
        for account in [
            AccountPanel {
                monthly_sampled_at: Some(at - 60),
                ..live.clone()
            },
            AccountPanel {
                monthly_live: false,
                ..live.clone()
            },
            AccountPanel {
                monthly_error: Some("expired web credential".into()),
                ..live.clone()
            },
        ] {
            let events = decide_notices(&mut NoticeState::default(), &account, &settings, now, at);
            assert!(events.is_empty());
        }
        let events = decide_notices(&mut NoticeState::default(), &live, &settings, now, at);
        assert_eq!(events, vec![(Event::Low, "monthly")]);
        let mut sink = Vec::new();
        DeliveryGate {
            silence: true,
            ..Default::default()
        }
        .deliver(events, |event, window| sink.push((event, window)));
        assert!(sink.is_empty());
    }

    #[test]
    fn glm_missing_reading_does_not_confirm_recovery() {
        let mut state = NoticeState::default();
        let mut settings = storage::Settings {
            low_warn_enabled: true,
            ..Default::default()
        };
        settings.quota_assistant.defaults.recovered = Some(true);
        let cases = [
            (r#","percentage":100"#, vec![(Event::Low, "five_hour")]),
            ("", vec![]),
            (r#","percentage":100"#, vec![]),
            (r#","percentage":0"#, vec![(Event::Recovered, "account")]),
            (r#","percentage":0"#, vec![]),
        ];
        for (step, (usage, expected)) in cases.into_iter().enumerate() {
            let raw = format!(
                r#"{{"success":true,"data":{{"limits":[{{"type":"TOKENS_LIMIT","unit":3,"number":5,"nextResetTime":1884900000000{usage}}}]}}}}"#
            );
            let account = glm_account(&raw);
            let at = 1884899000 + step as i64;
            let now = DateTime::from_timestamp(at, 0).unwrap();
            assert_eq!(
                decide_notices(&mut state, &account, &settings, now, at),
                expected,
                "step {step}"
            );
        }
    }
    #[test]
    fn glm_recovery_needs_all_known_windows_and_credit_does_not_need_reset() {
        let mut settings = storage::Settings::default();
        settings.quota_assistant.defaults.recovered = Some(true);
        let mut state = NoticeState::default();
        let at = 1884899000;
        let week_empty = r#",{"type":"TOKENS_LIMIT","unit":6,"percentage":100}"#;
        let week_available = r#",{"type":"TOKENS_LIMIT","unit":6,"percentage":20}"#;
        for (step, (usage, week, recovered)) in [
            (
                r#""usage":2000,"currentValue":2000,"remaining":0"#,
                week_empty,
                false,
            ),
            (r#""usage":2000,"currentValue":0"#, week_available, false),
            (r#""percentage":-10"#, week_available, false),
            (
                r#""usage":2000,"currentValue":0,"remaining":2100"#,
                week_available,
                false,
            ),
            (
                r#""usage":2000,"currentValue":0,"remaining":2000"#,
                "",
                false,
            ),
            (
                r#""usage":2000,"currentValue":0,"remaining":2000"#,
                week_available,
                true,
            ),
            (
                r#""usage":2000,"currentValue":2000,"remaining":0"#,
                week_available,
                false,
            ),
            (
                r#""usage":2000,"currentValue":0,"remaining":2000"#,
                week_available,
                true,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let raw = format!(
                r#"{{"success":true,"data":{{"limits":[{{"type":"CREDIT_LIMIT","unit":3,"number":5,{usage}}}{week}]}}}}"#
            );
            let at = at + step as i64;
            let events = decide_notices(
                &mut state,
                &glm_account(&raw),
                &settings,
                DateTime::from_timestamp(at, 0).unwrap(),
                at,
            );
            assert_eq!(
                events.contains(&(Event::Recovered, "account")),
                recovered,
                "step {step}"
            );
        }
        let fallback = glm_account(
            r#"{"success":true,"data":{"limits":[{"type":"TOKENS_LIMIT","unit":99,"number":5,"percentage":0}]}}"#,
        );
        assert_eq!(
            fallback
                .quota
                .as_ref()
                .unwrap()
                .five_hour
                .as_ref()
                .unwrap()
                .remaining,
            100.0
        );
        assert_eq!(fallback.glm_window_trust, Some((false, false)));
        assert!(decide_notices(
            &mut state,
            &fallback,
            &settings,
            DateTime::from_timestamp(at + 9, 0).unwrap(),
            at + 9
        )
        .is_empty());
    }

    #[test]
    fn stale_long_forecasts_never_consume_a_risk_claim() {
        use kimicodebar::quota_assistant::Estimate;
        let at = 1_800_000_000;
        let now = DateTime::from_timestamp(at, 0).unwrap();
        let mut settings = storage::Settings::default();
        settings.quota_assistant.defaults.risk = Some(true);
        let mut account = monthly_account(1.49, at);
        let mut state = NoticeState::default();
        let reset = at + 3600;
        for kind in [WindowKind::Weekly, WindowKind::Monthly] {
            account.estimates = vec![Estimate {
                kind,
                reset,
                sampled_at: at,
                remaining_pct: 98.51,
                sample_count: 22,
                span_seconds: 1386,
                rate_pph: Some(1.87),
                daily_budget_pct: None,
                stationary: false,
                exhaust_at: Some(at + 600),
                before_reset: true,
            }];
            assert!(decide_notices(&mut state, &account, &settings, now, at).is_empty());
        }
        assert!(state.claim(Event::Risk, "weekly", reset, at));
        assert!(state.claim(Event::Risk, "monthly", reset, at));
    }

    #[test]
    fn one_monthly_claim_survives_source_changes_and_web_expiry() {
        let at = 1_800_000_000;
        let now = DateTime::from_timestamp(at, 0).unwrap();
        let mut settings = storage::Settings::default();
        settings.quota_assistant.defaults.low = Some(true);
        let mut state = NoticeState::default();
        let mut account = monthly_account(99., at);
        account.monthly_from_quota = true;
        account.monthly_error = Some("expired".to_owned());
        assert_eq!(
            decide_notices(&mut state, &account, &settings, now, at),
            vec![(Event::Low, "monthly")]
        );
        account.monthly_from_quota = false;
        account.monthly_error = None;
        assert!(decide_notices(&mut state, &account, &settings, now, at).is_empty());
    }

    #[test]
    fn policy_and_recording_delivery_use_production_event_decisions() {
        use kimicodebar::quota_assistant::notifications::{Policy, QuietHours};
        use kimicodebar::quota_assistant::Estimate;

        let mut settings = storage::Settings {
            low_warn_enabled: false,
            ..Default::default()
        };
        settings.quota_assistant.analysis = false;
        settings.quota_assistant.defaults = Policy {
            low: Some(true),
            reset: Some(true),
            recovered: Some(false),
            risk: Some(true),
        };
        settings.quota_assistant.accounts.insert(
            "override".to_string(),
            Policy {
                low: Some(false),
                reset: Some(false),
                recovered: Some(true),
                risk: None,
            },
        );
        let at = 1884899400;
        let reset = at + 600;
        let mut sink = Vec::new();
        for (id, expected) in [
            ("default", vec![Event::Low, Event::Reset, Event::Risk]),
            ("override", vec![Event::Risk]),
        ] {
            let raw = format!(
                r#"{{"success":true,"data":{{"limits":[{{"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":99,"nextResetTime":{}}}]}}}}"#,
                reset * 1000
            );
            let mut account = glm_account(&raw);
            account.account.id = id.into();
            account.estimates.push(Estimate {
                kind: WindowKind::FiveHour,
                reset,
                sampled_at: at,
                remaining_pct: 1.0,
                sample_count: 3,
                span_seconds: 600,
                rate_pph: Some(12.0),
                daily_budget_pct: None,
                stationary: false,
                exhaust_at: Some(at + 300),
                before_reset: true,
            });
            let mut state = NoticeState::default();
            let now = DateTime::from_timestamp(at, 0).unwrap();
            let events = decide_notices(&mut state, &account, &settings, now, at);
            DeliveryGate::default().deliver(events, |event, _| sink.push((id, event)));
            let mut restored: NoticeState =
                serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
            assert!(decide_notices(&mut restored, &account, &settings, now, at).is_empty());
            assert_eq!(
                sink.iter()
                    .filter_map(|&(account_id, event)| (id == account_id).then_some(event))
                    .collect::<Vec<_>>(),
                expected
            );
        }

        let quiet = QuietHours {
            start: 22 * 60,
            end: 7 * 60,
        };
        let raw = r#"{"success":true,"data":{"limits":[{"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":100}]}}"#;
        for gate in [
            DeliveryGate {
                quiet: quiet.contains(5 * 60),
                ..Default::default()
            },
            DeliveryGate {
                fullscreen: true,
                ..Default::default()
            },
            DeliveryGate {
                silence: true,
                ..Default::default()
            },
        ] {
            let account = glm_account(raw);
            let mut state = NoticeState::default();
            let now = DateTime::from_timestamp(at, 0).unwrap();
            let events = decide_notices(&mut state, &account, &settings, now, at);
            assert_eq!(events, vec![(Event::Low, "five_hour")]);
            gate.deliver(events, |_, _| panic!("suppressed event delivered"));
            assert!(decide_notices(&mut state, &account, &settings, now, at).is_empty());
        }
    }
}
