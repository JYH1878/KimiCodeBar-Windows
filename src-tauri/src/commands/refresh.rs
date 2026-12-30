//! 账号刷新的编排与分派（从 commands.rs 抽出）。
//!
//! 一轮刷新边收边发，顺序固定：
//! 1. **收集**：每个账号一个任务，并发有界、逐步限时——哪个账号慢或挂起都不拖住
//!    别的账号，也不再出现「N 个账号串行、最坏 N × 45 秒」；同一账号内配额 / 余额、
//!    月度、会员等级各自完成即送入通道，不等后续网页端步骤；
//! 2. **应用 + 送达**：每收到一批结局就在单锁段落进运行时快照（沿用既有的月度代次
//!    闸门、缓存落盘与历史采样），随即广播 `quota-updated`——健康来源在卡住来源
//!    解除阻塞或超时之前就已可见；整轮全部结束后复位 loading 再做最终送达；
//! 3. **本地补扫**：远端结果送达之后，本地日志扫描在后台补扫，扫完再广播一次
//!    `local-usage-updated`——不可达的扫描目录不再拖住刷新结果送达。
//!
//! 不变的约束：单航班（refresh_lock 持满整轮）、锁顺序 refresh_lock → inner、
//! 月度代次在发起请求前记录、所有分支复位 loading、拉取失败的账号不触发低额告警。
//! 哪些请求要发只看 Provider 能力表（`kimicodebar::provider`）。

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kimicodebar::creds;
use kimicodebar::deepseek::client::DeepSeekClient;
use kimicodebar::deepseek::models::DeepSeekBalance;
use kimicodebar::glm::client::GlmClient;
use kimicodebar::kimi::client::KimiClient;
use kimicodebar::kimi::oauth;
use kimicodebar::kimi::web::{self, MonthlyInfo, WebError};
use kimicodebar::provider::{ErrorCategory, Provider};
use kimicodebar::quota::{KimiQuota, QuotaError};
use kimicodebar::quota_assistant::{Sample, WindowKind};
use kimicodebar::storage::{self, Account, CachedQuota};
use kimicodebar::{history, i18n, local_usage};
use tauri::{AppHandle, Emitter, Manager};

use super::{
    any_low_warning, apply_monthly_checked, has_any_credential, now_unix, quota_is_placeholder,
    total_silence, worst_account_tooltip, AccountRuntime, AppState, Inner, PanelState, PanelUpdate,
    QuotaFetchStatus,
};
use crate::tray;

/// 配额 / 余额请求超时时的用户文案（与 v1.12.0 一致）
const QUOTA_TIMEOUT_MESSAGE: &str = "请求超时，请检查网络";

/// 各步骤的时间预算。配额 / 余额沿用它一直以来的 45 秒；月度与会员等级在 v1.12.0
/// 没有任何超时（请求挂起会让整轮刷新无限期等待），现在各自限时。
/// 单个账号最坏 = 三者之和；账号之间并发，整轮最坏时长与账号个数无关
#[derive(Debug, Clone, Copy)]
pub(super) struct Budgets {
    pub quota: Duration,
    pub monthly: Duration,
    pub membership: Duration,
}

const LIVE_BUDGETS: Budgets = Budgets {
    quota: Duration::from_secs(45),
    monthly: Duration::from_secs(20),
    membership: Duration::from_secs(10),
};

/// 同时在刷新的账号数上限：超过的排队，轮到时才开始计自己的时间预算
pub(super) const MAX_PARALLEL_ACCOUNTS: usize = 4;

/// 单次单账号配额刷新的结局
pub(super) enum FetchOutcome {
    /// 未配置任何凭证
    NoCredential,
    /// 拉取成功（配额, epoch 秒, usages 原始响应）；装箱避免撑大枚举
    Success(Box<(KimiQuota, i64, String)>),
    /// DeepSeek 余额拉取成功（余额, epoch 秒）
    DeepSeekSuccess(Box<(DeepSeekBalance, i64)>),
    /// 拉取失败（面向用户的中文错误 + 错误类别）
    Failed {
        message: String,
        category: ErrorCategory,
    },
    /// 请求传输失败（含凭证续期请求）；独立于 API 拒绝和本地凭证错误
    Unreachable(String),
    /// 超过时间预算（在途请求已随 future 丢弃，不会有迟到结果）
    TimedOut,
}

impl FetchOutcome {
    pub(super) fn status(&self) -> QuotaFetchStatus {
        match self {
            Self::NoCredential => QuotaFetchStatus::Unfetched,
            Self::Success(_) | Self::DeepSeekSuccess(_) => QuotaFetchStatus::Live,
            // 超时与 v1.12.0 同款结局（Failed + 超时文案）
            Self::Failed { .. } | Self::TimedOut => QuotaFetchStatus::Failed,
            Self::Unreachable(_) => QuotaFetchStatus::Unreachable,
        }
    }

    /// 面向用户的失败（成功 / 未配置为 None）：(文案, 类别)
    fn failure(&self) -> Option<(&str, ErrorCategory)> {
        match self {
            Self::Failed { message, category } => Some((message.as_str(), *category)),
            Self::Unreachable(message) => Some((message.as_str(), ErrorCategory::Network)),
            Self::TimedOut => Some((QUOTA_TIMEOUT_MESSAGE, ErrorCategory::Timeout)),
            Self::NoCredential | Self::Success(_) | Self::DeepSeekSuccess(_) => None,
        }
    }
}

/// 单账号月度刷新的结局（独立于配额刷新结果处理）
pub(super) enum MonthlyOutcome {
    /// 未配置网页 token（新旧体系均无）
    NoToken,
    /// 拉取成功
    Success(MonthlyInfo),
    /// 网页登录态失效（401/403）：保留旧数据，提示更新
    Unauthorized,
    /// 其他失败（网络 / 超时 / 解析 / keyring），带类别；保留旧数据
    Failed(ErrorCategory),
}

impl MonthlyOutcome {
    /// 失败类别（成功 / 未配置为 None）
    pub(super) fn error_category(&self) -> Option<ErrorCategory> {
        match self {
            Self::Unauthorized => Some(ErrorCategory::Unauthorized),
            Self::Failed(category) => Some(*category),
            Self::NoToken | Self::Success(_) => None,
        }
    }
}

/// 单账号一轮刷新的收集产物（测试与契约样本生成器的批量入口消费；
/// 生产路径按 AccountUpdate 分步送达）
#[cfg(test)]
pub(super) struct AccountOutcomes {
    pub(super) account_id: String,
    /// 配额 / 余额结局
    pub(super) outcome: FetchOutcome,
    /// 发起月度请求前的月度代次快照（防主动清除后被在途结果复活）
    pub(super) monthly_epoch: u64,
    pub(super) monthly_outcome: MonthlyOutcome,
    /// 网页端补拉的会员等级
    pub(super) membership_level: Option<String>,
}

/// 单账号内逐步产出的刷新结局：哪一步先完成就先应用、先广播
enum AccountUpdate {
    Quota {
        account_id: String,
        outcome: FetchOutcome,
    },
    Monthly {
        account_id: String,
        /// 发起请求前记录的月度代次
        recorded_epoch: u64,
        outcome: MonthlyOutcome,
    },
    Membership {
        account_id: String,
        level: String,
    },
}

/// 账号任务异常退出（panic）时的兜底结局：按刷新失败处理，不拖累别的账号
fn panicked_updates(account_id: &str, monthly_epoch: u64, monthly: bool) -> Vec<AccountUpdate> {
    let mut updates = vec![AccountUpdate::Quota {
        account_id: account_id.to_string(),
        outcome: FetchOutcome::Failed {
            message: "刷新任务异常退出，请查看日志".to_string(),
            category: ErrorCategory::Service,
        },
    }];
    if monthly {
        updates.push(AccountUpdate::Monthly {
            account_id: account_id.to_string(),
            recorded_epoch: monthly_epoch,
            outcome: MonthlyOutcome::Failed(ErrorCategory::Service),
        });
    }
    updates
}

// ---------------------------------------------------------------------------
// 有界并发调度（与账号逻辑无关，任务体可注入）
// ---------------------------------------------------------------------------

/// 有界并发调度器：同时最多 `max_parallel` 个任务在跑，多出的排队（排队期间不消耗
/// 各自的时间预算）。单个任务 panic 不影响其他项（该项得 None）
struct BoundedScheduler<J, O> {
    jobs: std::iter::Enumerate<std::vec::IntoIter<J>>,
    remaining: usize,
    max_parallel: usize,
    running: tokio::task::JoinSet<O>,
    indices: HashMap<tokio::task::Id, usize>,
}

impl<J, O> BoundedScheduler<J, O>
where
    J: Send + 'static,
    O: Send + 'static,
{
    fn new(items: Vec<J>, max_parallel: usize) -> Self {
        let remaining = items.len();
        Self {
            jobs: items.into_iter().enumerate(),
            remaining,
            max_parallel: max_parallel.max(1),
            running: tokio::task::JoinSet::new(),
            indices: HashMap::new(),
        }
    }

    /// 全部任务已启动且已结束（含 panic）
    fn is_done(&self) -> bool {
        self.remaining == 0 && self.running.is_empty()
    }

    /// 补齐并发空位后等待下一个完成的任务，返回 (入参下标, 输出)；panic 得 None。
    /// 取消安全：被 select! 取消时不移除任何在途任务
    async fn next<F, Fut>(&mut self, mut task: F) -> Option<(usize, Option<O>)>
    where
        F: FnMut(J) -> Fut,
        Fut: Future<Output = O> + Send + 'static,
    {
        while self.running.len() < self.max_parallel {
            let Some((index, item)) = self.jobs.next() else {
                break;
            };
            self.remaining -= 1;
            let handle = self.running.spawn(task(item));
            self.indices.insert(handle.id(), index);
        }
        match self.running.join_next_with_id().await? {
            Ok((id, output)) => {
                let index = self.indices.remove(&id)?;
                Some((index, Some(output)))
            }
            Err(error) => {
                let index = self.indices.remove(&error.id())?;
                Some((index, None))
            }
        }
    }
}

/// 有界并发收集全部结局：返回顺序 = 入参顺序
#[cfg(test)]
pub(super) async fn run_bounded<T, F, Fut>(
    items: Vec<T>,
    max_parallel: usize,
    mut task: F,
) -> Vec<Option<Fut::Output>>
where
    T: Send + 'static,
    F: FnMut(T) -> Fut,
    Fut: Future + Send + 'static,
    Fut::Output: Send + 'static,
{
    let mut outcomes: Vec<Option<Fut::Output>> = (0..items.len()).map(|_| None).collect();
    let mut scheduler = BoundedScheduler::new(items, max_parallel);
    while let Some((index, output)) = scheduler.next(&mut task).await {
        outcomes[index] = output;
    }
    outcomes
}

/// 限时执行：预算内完成返回结果；超预算返回 None，future 就地丢弃
/// （在途请求随之取消，不会有迟到结果落进任何一轮）
async fn within_budget<T>(budget: Duration, future: impl Future<Output = T>) -> Option<T> {
    tokio::time::timeout(budget, future).await.ok()
}

// ---------------------------------------------------------------------------
// 账号阶段：三个网络步骤 + 分派
// ---------------------------------------------------------------------------

/// 发送一次即弃的异步结果（Send + 'static，可交给任务调度器）
pub(super) type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// 账号一轮内的三个网络步骤。生产实现走各 client；单测注入可控的
/// 卡住 / 失败 / 成功，用来验证调度与故障隔离
trait FetchSteps: Send + Sync + 'static {
    fn quota(&self, account: Account) -> BoxFuture<FetchOutcome>;
    fn monthly(&self, account_id: String) -> BoxFuture<MonthlyOutcome>;
    fn membership(&self, account_id: String) -> BoxFuture<Option<String>>;
}

/// 单个账号的收集：配额 / 余额 → 月度 → 会员等级，逐步限时、完成一步送一步。
/// 根据提供商能力和套餐空间选择请求。月度代次在请求前记录。
async fn fetch_account<S: FetchSteps>(
    steps: Arc<S>,
    account: Account,
    monthly_epoch: u64,
    budgets: Budgets,
    tx: tokio::sync::mpsc::UnboundedSender<AccountUpdate>,
) {
    let account_id = account.id.clone();
    let caps = Provider::of(&account).caps();
    let outcome = match within_budget(budgets.quota, steps.quota(account.clone())).await {
        Some(outcome) => outcome,
        None => FetchOutcome::TimedOut,
    };
    // Enterprise workspaces must not inherit a personal web subscription.
    let business = matches!(&outcome, FetchOutcome::Success(payload) if payload.0.business);
    let quota_has_level = matches!(&outcome, FetchOutcome::Success(payload)
        if payload.0.membership_level.as_ref().is_some_and(|level| !level.starts_with("LEVEL_")));
    // 配额 / 余额先送出，不等同账号的月度与会员请求
    if tx
        .send(AccountUpdate::Quota {
            account_id: account_id.clone(),
            outcome,
        })
        .is_err()
    {
        return;
    }
    // 月度总量（网页 token）：拿到配额后无论成败都继续尝试；
    // 没有这个来源的提供商（DeepSeek / GLM）直接跳过
    if caps.monthly && !business {
        let outcome = within_budget(budgets.monthly, steps.monthly(account_id.clone()))
            .await
            .unwrap_or(MonthlyOutcome::Failed(ErrorCategory::Timeout));
        if tx
            .send(AccountUpdate::Monthly {
                account_id: account_id.clone(),
                recorded_epoch: monthly_epoch,
                outcome,
            })
            .is_err()
        {
            return;
        }
    }
    if caps.membership && !business && !quota_has_level {
        if let Some(level) = within_budget(budgets.membership, steps.membership(account_id.clone()))
            .await
            .flatten()
        {
            let _ = tx.send(AccountUpdate::Membership { account_id, level });
        }
    }
}

/// 发起月度请求前的月度代次快照（锁内短读，无 await 持锁）——联网期间用户可能
/// 点清除（clear_monthly_state 递增代次并清空三态），应用结果时对不上即整单丢弃
fn monthly_epochs(state: &AppState, accounts: &[Account]) -> Vec<u64> {
    let inner = state.inner.lock().unwrap();
    accounts
        .iter()
        .map(|account| {
            inner
                .accounts
                .get(&account.id)
                .map(|runtime| runtime.monthly_epoch)
                .unwrap_or(0)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 应用阶段（同步，持 inner 锁的短锁段）
// ---------------------------------------------------------------------------

/// 把最新内存态落盘到该账号的 cache-<id>.json（月度/余额挂在配额缓存上；配额失败但
/// 月度成功时沿用旧配额数据，fetched_at 不变；DeepSeek 账号无配额，以空配额占位、
/// 余额落盘供断网显示）
fn save_runtime_cache(account_id: &str, runtime: &AccountRuntime) {
    let fetched_at = runtime
        .last_quota
        .as_ref()
        // 空占位不算配额：DeepSeek 账号顶层时间取余额刷新时间，
        // 否则缓存顶层 fetched_at 抄占位值自锁死、重启后又被预热回内存
        .filter(|(quota, _)| {
            !quota_is_placeholder(quota)
                || (runtime.monthly.is_some() && runtime.last_balance.is_none())
        })
        .map(|(_, at)| *at)
        .or_else(|| runtime.last_balance.as_ref().map(|(_, at)| *at));
    if let Some(fetched_at) = fetched_at {
        let _ = storage::save_cache(
            account_id,
            &CachedQuota {
                quota: runtime
                    .last_quota
                    .clone()
                    .map(|(quota, _)| quota)
                    .unwrap_or_default(),
                fetched_at,
                monthly: runtime.monthly.clone(),
                monthly_expired: runtime.monthly_expired,
                deepseek_balance: runtime.last_balance.clone().map(|(balance, _)| balance),
                monthly_fetched_at: runtime.monthly_fetched_at,
            },
        );
    }
}

fn save_quota_windows(account_id: &str, runtime: &AccountRuntime) {
    if let Err(error) = runtime.quota_windows.save(account_id) {
        tracing::warn!("Could not persist quota windows for {account_id}: {error}");
    }
}

/// Only record a fresh monthly reading. A later web update can fill the same point.
fn append_history_sample(account_id: &str, runtime: &AccountRuntime, fetched_at: i64) {
    if let Some((quota, _)) = &runtime.last_quota {
        let mut store = history::HistoryStore::load(account_id);
        store.append(history::sample_point(
            quota,
            quota.usage_monthly.as_ref().or_else(|| {
                runtime
                    .monthly
                    .as_ref()
                    .filter(|_| runtime.monthly_live && !quota.business)
            }),
            fetched_at,
        ));
        if let Err(e) = store.save(account_id) {
            tracing::warn!("保存用量历史失败: {e}");
        }
    }
}

/// 应用单账号的一步结局（不改 loading，由整轮开始 / 结束统一管理）。
/// 返回该步是否为配额刷新成功（决定是否触发后台本地补扫）。
/// `quota_fetched_at` 记录本轮配额成功的账号与时间，供同轮月度 / 会员补齐缓存与历史采样
fn apply_update(
    inner: &mut Inner,
    update: AccountUpdate,
    now: i64,
    quota_fetched_at: &mut HashMap<String, i64>,
) -> bool {
    let id = match &update {
        AccountUpdate::Quota { account_id, .. }
        | AccountUpdate::Monthly { account_id, .. }
        | AccountUpdate::Membership { account_id, .. } => account_id,
    };
    if inner.invalidated.contains(id) {
        return false;
    }
    match update {
        AccountUpdate::Quota {
            account_id,
            outcome,
        } => {
            let quota_success = matches!(outcome, FetchOutcome::Success(..));
            let balance_success = matches!(outcome, FetchOutcome::DeepSeekSuccess(..));
            let runtime = inner.accounts.entry(account_id.clone()).or_default();
            runtime.quota_fetch = outcome.status();
            let mut succeeded_quota_at = None;
            match outcome {
                // 当前登录方式无凭证：若另一种方式有凭证（用户刚切了方式），给引导文案；
                // 完全没有凭证则 error=None，面板该页显示未配置引导
                FetchOutcome::NoCredential => {
                    runtime.error = if has_any_credential(&account_id) {
                        Some("当前登录方式未配置凭证，请到设置页配置或切换".to_string())
                    } else {
                        None
                    };
                    runtime.error_category = None;
                }
                // 成功：清错误、更新 last_quota 与原始响应
                FetchOutcome::Success(payload) => {
                    let (mut quota, fetched_at, raw) = *payload;
                    runtime.error = None;
                    runtime.error_category = None;

                    if let Some(account) = storage::load_settings().ok().and_then(|settings| {
                        settings
                            .accounts
                            .into_iter()
                            .find(|account| account.id == account_id)
                    }) {
                        let mut changed = runtime.quota_windows.set_provider(&account.provider);
                        let (five_hour_trusted, weekly_trusted) = if account.is_glm() {
                            kimicodebar::glm::models::prepare_assistant_quota(&mut quota, &raw)
                        } else {
                            (true, true)
                        };
                        runtime.glm_window_trust = (five_hour_trusted, weekly_trusted);
                        if !account.is_glm() {
                            quota.apply_kimi_plan();
                        }
                        // Only the short window needs a persisted series.
                        changed |= runtime.quota_windows.keep_short_window();
                        // A percentage and a count can both have a numeric limit of 100.
                        // Never join them into the same slope, even if the reset is identical.
                        if runtime.last_quota.as_ref().is_some_and(|(prev, _)| {
                            prev.business != quota.business
                                || prev.five_hour.as_ref().map(|d| d.ratio_only)
                                    != quota.five_hour.as_ref().map(|d| d.ratio_only)
                        }) {
                            changed |= runtime.quota_windows.discard_short_window();
                        }
                        let sample = quota
                            .five_hour
                            .as_ref()
                            .filter(|d| five_hour_trusted && !d.conflicting)
                            .and_then(|detail| {
                                Some(Sample {
                                    at: fetched_at,
                                    reset: detail.reset_time?.timestamp(),
                                    used: detail.used,
                                    limit: detail.limit,
                                    remaining: detail.remaining,
                                })
                            });
                        changed |= runtime.quota_windows.observe_prediction(
                            WindowKind::FiveHour,
                            sample,
                            fetched_at,
                            Some(5 * 3600),
                        );
                        if changed {
                            save_quota_windows(&account_id, runtime);
                        }
                    }
                    runtime.last_raw_response = Some((truncate_raw_body(raw), fetched_at));
                    runtime.last_quota = Some((quota, fetched_at));
                    quota_fetched_at.insert(account_id.clone(), fetched_at);
                    succeeded_quota_at = Some(fetched_at);
                }
                // DeepSeek 余额成功：清错误、更新 last_balance（无原始响应/配额概念）
                FetchOutcome::DeepSeekSuccess(payload) => {
                    let (balance, fetched_at) = *payload;
                    runtime.error = None;
                    runtime.error_category = None;
                    runtime.last_balance = Some((balance, fetched_at));
                }
                // 失败：保留旧缓存数据与成功时间，只记错误文案与类别
                failed => {
                    let (message, category) = failed.failure().expect("失败结局必有文案与类别");
                    runtime.error = Some(message.to_string());
                    runtime.error_category = Some(category);
                }
            }
            if quota_success || balance_success {
                save_runtime_cache(&account_id, runtime);
            }
            // 配额刷新成功追加历史采样（纯事实不预测）。DeepSeek 不写历史；GLM 复用
            // Success 结局与 Kimi 一样写历史。派生数据读写失败只记日志
            if let Some(fetched_at) = succeeded_quota_at {
                append_history_sample(&account_id, runtime, fetched_at);
            }
            quota_success
        }
        AccountUpdate::Monthly {
            account_id,
            recorded_epoch,
            outcome,
        } => {
            let runtime = inner.accounts.entry(account_id.clone()).or_default();
            // 先过代次闸门再按矩阵迁移（apply_monthly_checked）；过时结果既不迁移状态、
            // 也不触发落盘或改写历史采样
            let (monthly_success, monthly_expired_entered) =
                apply_monthly_checked(runtime, recorded_epoch, outcome, now);
            if monthly_success || monthly_expired_entered {
                save_runtime_cache(&account_id, runtime);
            }
            runtime.monthly_live = monthly_success;
            if monthly_success {
                if let (Some(&fetched_at), Some((_, at))) = (
                    quota_fetched_at.get(&account_id),
                    runtime.last_quota.as_ref(),
                ) {
                    if *at == fetched_at {
                        append_history_sample(&account_id, runtime, fetched_at);
                    }
                }
            }
            false
        }
        AccountUpdate::Membership { account_id, level } => {
            let runtime = inner.accounts.entry(account_id.clone()).or_default();
            // If the Code request failed we may still be holding a business cache.
            if let Some((quota, _)) = runtime.last_quota.as_mut().filter(|(q, _)| !q.business) {
                quota.membership_level = Some(level);
                if quota_fetched_at.contains_key(&account_id) {
                    save_runtime_cache(&account_id, runtime);
                }
            }
            false
        }
    }
}

/// 把全部结局一次性落到运行时快照（批量入口）。返回 (面板快照, 是否有账号配额刷新成功)。
/// 所有分支必须先复位 loading（NoCredential 曾漏掉这行导致永久卡死）
#[cfg(test)]
pub(super) fn apply_outcomes(
    inner: &mut Inner,
    outcomes: Vec<AccountOutcomes>,
    now: i64,
) -> (PanelState, bool) {
    inner.loading = false;
    let mut any_quota_success = false;
    let mut quota_fetched_at = HashMap::new();
    for outcomes in outcomes {
        let AccountOutcomes {
            account_id,
            outcome,
            monthly_epoch,
            monthly_outcome,
            membership_level,
        } = outcomes;
        any_quota_success |= apply_update(
            inner,
            AccountUpdate::Quota {
                account_id: account_id.clone(),
                outcome,
            },
            now,
            &mut quota_fetched_at,
        );
        apply_update(
            inner,
            AccountUpdate::Monthly {
                account_id: account_id.clone(),
                recorded_epoch: monthly_epoch,
                outcome: monthly_outcome,
            },
            now,
            &mut quota_fetched_at,
        );
        if let Some(level) = membership_level {
            apply_update(
                inner,
                AccountUpdate::Membership { account_id, level },
                now,
                &mut quota_fetched_at,
            );
        }
    }
    (super::assemble_panel_state(inner), any_quota_success)
}

// ---------------------------------------------------------------------------
// 通知段 + 整轮编排
// ---------------------------------------------------------------------------

/// 一轮刷新里对外的动作（通知段）。生产实现联动悬浮球 / 托盘 / 事件 / 后台补扫；
/// 单测用记录器断言先后顺序
trait RoundHooks {
    fn needs_loading_panel(&self) -> bool {
        true
    }
    /// loading 置位后（悬浮球同步转圈态）
    fn started(&self, panel: &PanelState);
    /// 部分账号的结局已提交（整轮仍在进行，panel.loading == true）：立即更新悬浮球并广播
    fn progress(&self, panel: &PanelState);
    /// loading 复位后（悬浮球同步结果）
    fn finished(&self, panel: &PanelState);
    /// 远端结果已提交：更新托盘并广播 quota-updated
    fn delivered(&self, panel: &PanelState);
    fn broadcast(&self, _update: &PanelUpdate) {}
    /// 远端结果送达之后：后台补扫本地日志（不等待）
    fn scan_in_background(&self);
}

struct LiveHooks<'a>(&'a AppHandle);

impl RoundHooks for LiveHooks<'_> {
    fn needs_loading_panel(&self) -> bool {
        !total_silence()
            && self
                .0
                .get_webview_window(crate::widget::WIDGET_LABEL)
                .is_some()
    }

    fn started(&self, panel: &PanelState) {
        if !total_silence() {
            crate::widget::emit_widget_state(self.0, panel);
        }
    }

    fn progress(&self, panel: &PanelState) {
        if !total_silence() {
            crate::widget::emit_widget_state(self.0, panel);
        }
        self.delivered(panel);
    }

    fn finished(&self, panel: &PanelState) {
        if !total_silence() {
            crate::widget::emit_widget_state(self.0, panel);
        }
    }

    fn delivered(&self, panel: &PanelState) {
        // 更新托盘（图标 + tooltip 摘要）：任一账号低额即变红，tooltip 取最差账号摘要。
        // tooltip 文案语言随设置现读现解析，与 assemble_panel_state 的"设置现读"语义一致
        if total_silence() {
            tracing::info!(
                "KCB_TOTAL_SILENCE=1：本轮跳过 tray 更新与 quota-updated emit（网络与落盘照常）"
            );
            return;
        }
        let lang = i18n::resolve(
            storage::load_settings()
                .unwrap_or_default()
                .language
                .as_deref(),
        );
        tray::update_tray_state(
            self.0,
            any_low_warning(panel),
            worst_account_tooltip(panel, lang),
        );
    }

    fn broadcast(&self, update: &PanelUpdate) {
        if !total_silence() {
            let _ = self.0.emit("quota-updated", update);
        }
    }

    fn scan_in_background(&self) {
        kick_local_scan(self.0);
    }
}

/// 单锁段应用一批已就绪结局并立即广播（loading 保持整轮状态）
fn apply_and_publish<H: RoundHooks>(
    state: &AppState,
    batch: Vec<AccountUpdate>,
    quota_fetched_at: &mut HashMap<String, i64>,
    any_quota_success: &mut bool,
    hooks: &H,
) {
    let (panel, quota_ok) = {
        let mut inner = state.inner.lock().unwrap();
        let mut quota_ok = false;
        for update in batch {
            quota_ok |= apply_update(&mut inner, update, now_unix(), quota_fetched_at);
        }
        (PanelUpdate::capture(&mut inner, false), quota_ok)
    };
    *any_quota_success |= quota_ok;
    hooks.progress(&panel);
    hooks.broadcast(&panel);
}

/// 一轮刷新（不持刷新锁；锁由 do_refresh 持）：
/// 有界并发收集，哪一步先完成就先应用并广播；整轮结束后复位 loading 做最终送达，
/// 本地补扫排在最后且不等待
async fn refresh_round<S: FetchSteps, H: RoundHooks>(
    state: &AppState,
    steps: S,
    hooks: &H,
    budgets: Budgets,
) -> PanelUpdate {
    // Only the widget consumes this intermediate snapshot. Avoid a full
    // round of credential checks when it is absent. Keep window lookups
    // outside the state lock and recheck a concurrent widget creation.
    let needs_loading = hooks.needs_loading_panel();
    let (accounts, started) = {
        let mut inner = state.inner.lock().unwrap();
        let settings = storage::load_settings().unwrap_or_default();
        inner.invalidated.clear();
        // A first cache reply may still be in flight to the panel.
        if inner.sequence.usage_revision != 0 {
            inner.startup_read = None;
        }
        inner.loading = true;
        for runtime in inner.accounts.values_mut() {
            runtime.monthly_live = false;
        }
        let panel = needs_loading
            .then(|| super::assemble_panel_state_with(&inner, &settings, &has_any_credential));
        (settings.accounts, panel)
    };
    tracing::info!("开始刷新配额（{} 个账号）", accounts.len());
    if let Some(panel) = started.or_else(|| hooks.needs_loading_panel().then(|| state.snapshot())) {
        hooks.started(&panel);
    }

    let epochs = monthly_epochs(state, &accounts);
    let jobs: Vec<(Account, u64)> = accounts
        .iter()
        .cloned()
        .zip(epochs.iter().copied())
        .collect();
    let job_meta: Vec<(String, u64, bool)> = accounts
        .iter()
        .zip(epochs.iter())
        .map(|(account, &epoch)| {
            (
                account.id.clone(),
                epoch,
                Provider::of(account).caps().monthly,
            )
        })
        .collect();
    let steps = Arc::new(steps);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<AccountUpdate>();
    let mut scheduler = BoundedScheduler::new(jobs, MAX_PARALLEL_ACCOUNTS);
    let mut any_quota_success = false;
    let mut quota_fetched_at = HashMap::new();

    while !scheduler.is_done() {
        tokio::select! {
            update = rx.recv() => {
                if let Some(first) = update {
                    // 同一时刻已就绪的结局合并进同一个锁段与一次广播
                    let mut batch = vec![first];
                    while let Ok(next) = rx.try_recv() {
                        batch.push(next);
                    }
                    apply_and_publish(
                        state,
                        batch,
                        &mut quota_fetched_at,
                        &mut any_quota_success,
                        hooks,
                    );
                }
            }
            done = scheduler.next(|(account, epoch)| {
                let steps = Arc::clone(&steps);
                let tx = tx.clone();
                async move { fetch_account(steps, account, epoch, budgets, tx).await }
            }) => {
                if let Some((index, None)) = done {
                    // 账号任务 panic：补齐该账号未完成的步骤为失败结局，不拖累其他账号
                    let (account_id, epoch, monthly) = &job_meta[index];
                    let batch = panicked_updates(account_id, *epoch, *monthly);
                    apply_and_publish(
                        state,
                        batch,
                        &mut quota_fetched_at,
                        &mut any_quota_success,
                        hooks,
                    );
                }
            }
        }
    }

    // 全部账号任务已结束：排空通道里已发送的结局，复位 loading 后做最终送达
    let mut rest = Vec::new();
    while let Ok(update) = rx.try_recv() {
        rest.push(update);
    }
    let panel = {
        let mut inner = state.inner.lock().unwrap();
        for update in rest {
            any_quota_success |=
                apply_update(&mut inner, update, now_unix(), &mut quota_fetched_at);
        }
        inner.loading = false;
        inner.invalidated.clear();
        PanelUpdate::capture(&mut inner, true)
    };
    hooks.finished(&panel);

    // 远端结果先提交并送达
    if any_quota_success {
        tracing::info!("配额已更新");
    }
    hooks.delivered(&panel);
    hooks.broadcast(&panel);

    // 再补扫本地日志：v1.12.0 在广播前 await 扫描，一个不可达的扫描目录就能
    // 把全部账号的刷新结果扣住几十秒。扫描是派生数据，不该挡在远端结果前面
    if any_quota_success {
        hooks.scan_in_background();
    }
    panel
}

/// 扫完要不要广播（纯函数）：只有确实结算了一轮新扫描才通知前端补拉；
/// 被 180s 节流直接返回缓存时不打扰
fn scan_settled(before: Option<i64>, after: Option<i64>) -> bool {
    after.is_some() && before != after
}

/// 本地补扫任务已在排队 / 在跑的标志：同一时刻最多一个补扫任务
static LOCAL_SCAN_NOTIFY: AtomicBool = AtomicBool::new(false);

/// 后台补扫本地日志，扫完广播 `local-usage-updated`（不等待、不积压）：
/// - 已有补扫任务在等就不再起（在途扫描自己跑完会广播）；
/// - `scan()` 内部单航班 + 180s 节流：有扫描在跑就排队拿它的结果，否则按需新扫一轮；
/// - 没有结算出新扫描（节流命中）不广播
pub(crate) fn kick_local_scan(app: &AppHandle) {
    if LOCAL_SCAN_NOTIFY.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let before = local_usage::latest_times().last_scan_at;
        let settled = tokio::task::spawn_blocking(local_usage::scan_times).await;
        LOCAL_SCAN_NOTIFY.store(false, Ordering::SeqCst);
        let Ok(times) = settled else {
            return;
        };
        if !total_silence() {
            let notice_app = app.clone();
            let _ = tokio::task::spawn_blocking(move || {
                crate::polling::notify_zcode_discovery(&notice_app)
            })
            .await;
            if !publish_automatic_cleanup(&app) && scan_settled(before, times.last_scan_at) {
                let _ = app.emit("local-usage-updated", ());
            }
        }
    });
}

pub(super) fn publish_automatic_cleanup(app: &AppHandle) -> bool {
    if !local_usage::history::take_automatic_cleanup() {
        return false;
    }
    if app.emit("local-usage-updated", "history-cleared").is_err() {
        tracing::warn!("Could not invalidate expired usage history");
    }
    true
}

/// 刷新主流程（轮询 / 托盘菜单"刷新" / 面板显示时共用）：一轮刷新全部账号。
/// 单航班合并：并发调用排队等在途刷新完成，各自拿到完整新状态；
/// 每个账号逐步限时，保证 loading 永远不会被永久置位
pub(crate) async fn do_refresh(app: &AppHandle) -> PanelUpdate {
    let state = app.state::<AppState>();
    let _permit = state.refresh_lock.lock().await;
    refresh_round(&state, LiveSteps, &LiveHooks(app), LIVE_BUDGETS).await
}

// ---------------------------------------------------------------------------
// 生产网络步骤
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct LiveSteps;

impl FetchSteps for LiveSteps {
    fn quota(&self, account: Account) -> BoxFuture<FetchOutcome> {
        Box::pin(async move { fetch_with_credential(&account).await })
    }

    fn monthly(&self, account_id: String) -> BoxFuture<MonthlyOutcome> {
        Box::pin(async move { fetch_monthly(&account_id).await })
    }

    fn membership(&self, account_id: String) -> BoxFuture<Option<String>> {
        Box::pin(async move { fetch_web_membership_level(&account_id).await })
    }
}

// ---------------------------------------------------------------------------
// 网页端月度 / 会员等级（refresh_token 优先，access_token 进程内缓存）
// ---------------------------------------------------------------------------

/// 网页 access_token 提前续期余量（秒）：剩余有效期小于该值视为临期
const WEB_REFRESH_MARGIN_SECS: i64 = 300;
/// access_token 兜底有效期（秒）：JWT 解不出 exp 时按新体系 15 分钟估算
pub(super) const WEB_ACCESS_TOKEN_TTL_SECS: i64 = 15 * 60;
/// 进程内网页 access_token 缓存：账号 id → (access_token, expires_at 秒)。
/// BTreeMap::new 是 const，可直接静态初始化（无新依赖）。
/// refresh_token 轮换后的新值由调用方负责落盘（见 fetch_monthly_with_refresh）。
pub(super) static WEB_ACCESS_CACHE: Mutex<BTreeMap<String, (String, i64)>> =
    Mutex::new(BTreeMap::new());

/// 缓存命中（纯函数便于单测）：存在且剩余有效期大于续期余量才可用
pub(super) fn web_cache_fresh<'a>(
    cache: &'a BTreeMap<String, (String, i64)>,
    account_id: &str,
    now: i64,
) -> Option<&'a str> {
    cache
        .get(account_id)
        .filter(|(_, exp)| *exp - now > WEB_REFRESH_MARGIN_SECS)
        .map(|(token, _)| token.as_str())
}

/// 缓存兜底（纯函数）：未过期即可用（续期失败时的网络抖动场景）
pub(super) fn web_cache_stale<'a>(
    cache: &'a BTreeMap<String, (String, i64)>,
    account_id: &str,
    now: i64,
) -> Option<&'a str> {
    cache
        .get(account_id)
        .filter(|(_, exp)| *exp > now)
        .map(|(token, _)| token.as_str())
}

/// WebError → 月度结局（纯函数）：传输失败算网络错误，解析 / 续期异常算服务端问题
fn monthly_web_error(error: WebError) -> MonthlyOutcome {
    match error {
        WebError::Unauthorized => MonthlyOutcome::Unauthorized,
        WebError::Http(_) => MonthlyOutcome::Failed(ErrorCategory::Network),
        WebError::Parse(_) | WebError::Refresh(_) => MonthlyOutcome::Failed(ErrorCategory::Service),
    }
}

/// 取该账号的网页 token 并拉取月度总量；未配置 token → NoToken。
///
/// 新鉴权体系（refresh_token）优先：进程内按账号缓存 access_token，临期自动调
/// RefreshToken 续期并把轮换后的新 refresh_token 落盘（轮换制丢旧即失效）；
/// 旧体系（kimi-auth，未过期仍可作 Bearer 用）作为兼容路径保留。
async fn fetch_monthly(account_id: &str) -> MonthlyOutcome {
    if let Ok(Some(refresh_token)) = creds::load_web_refresh_token(account_id) {
        return fetch_monthly_with_refresh(account_id, &refresh_token).await;
    }
    let token = match creds::load_web_token(account_id) {
        Ok(Some(token)) => token,
        Ok(None) => return MonthlyOutcome::NoToken,
        Err(_) => return MonthlyOutcome::Failed(ErrorCategory::Credential),
    };
    match web::fetch_subscription_stats(&token).await {
        Ok(info) => MonthlyOutcome::Success(info),
        Err(error) => monthly_web_error(error),
    }
}

/// 新鉴权体系月度刷新：access_token 未临期直接用缓存，否则续期后查询。
async fn fetch_monthly_with_refresh(account_id: &str, refresh_token: &str) -> MonthlyOutcome {
    let now = now_unix();
    let access_token = match web_access_token(account_id, refresh_token, now).await {
        Ok(token) => token,
        Err(MonthlyOutcome::Unauthorized) => {
            // refresh_token 已失效：清掉本地凭证，下次引导重新粘贴
            tracing::warn!("网页 refresh_token 已失效，已清除本地凭证（账号 {account_id}）");
            let _ = creds::clear_web_refresh_token(account_id);
            return MonthlyOutcome::Unauthorized;
        }
        Err(other) => return other,
    };

    match web::fetch_subscription_stats(&access_token).await {
        Ok(info) => MonthlyOutcome::Success(info),
        // access_token 已过期（缓存判定后提前失效等罕见情况）：清该账号缓存，
        // 用当前 refresh_token 再续一次；仍 401 则判 refresh_token 失效
        Err(WebError::Unauthorized) => {
            WEB_ACCESS_CACHE.lock().unwrap().remove(account_id);
            match web_access_token(account_id, refresh_token, now_unix()).await {
                Ok(token) => match web::fetch_subscription_stats(&token).await {
                    Ok(info) => MonthlyOutcome::Success(info),
                    Err(WebError::Unauthorized) => {
                        tracing::warn!(
                            "网页 refresh_token 已失效，已清除本地凭证（账号 {account_id}）"
                        );
                        let _ = creds::clear_web_refresh_token(account_id);
                        MonthlyOutcome::Unauthorized
                    }
                    Err(error) => monthly_web_error(error),
                },
                Err(MonthlyOutcome::Unauthorized) => {
                    let _ = creds::clear_web_refresh_token(account_id);
                    MonthlyOutcome::Unauthorized
                }
                Err(other) => other,
            }
        }
        Err(error) => monthly_web_error(error),
    }
}

/// 取该账号的会员等级（网页端 GetSubscription）：复用月度同一套网页会话
/// （refresh_token 优先、access_token 进程内缓存、轮换落盘都在 web_access_token 里）。
/// 无网页凭证或任何失败 → None：等级缺失不影响配额/月度主流程。
async fn fetch_web_membership_level(account_id: &str) -> Option<String> {
    if let Ok(Some(refresh_token)) = creds::load_web_refresh_token(account_id) {
        return match web_access_token(account_id, &refresh_token, now_unix()).await {
            Ok(token) => web::fetch_membership_level(&token).await,
            Err(_) => None,
        };
    }
    // 旧体系 kimi-auth token（未过期仍可作 Bearer 用）兼容路径
    match creds::load_web_token(account_id) {
        Ok(Some(token)) => web::fetch_membership_level(&token).await,
        _ => None,
    }
}

/// 取该账号可用的网页 access_token：缓存未临期直接复用，否则调 RefreshToken 续期。
/// 续期成功后把轮换的新 refresh_token 落盘（丢旧即失效）。
async fn web_access_token(
    account_id: &str,
    refresh_token: &str,
    now: i64,
) -> Result<String, MonthlyOutcome> {
    let cached = {
        let cache = WEB_ACCESS_CACHE.lock().unwrap();
        web_cache_fresh(&cache, account_id, now).map(str::to_string)
    };
    if let Some(token) = cached {
        return Ok(token);
    }

    match web::refresh_access_token(refresh_token).await {
        Ok(session) => {
            // 轮换后的新 refresh_token 必须落盘，否则旧值失效后无法再续期
            if let Err(e) = creds::save_web_refresh_token(account_id, &session.refresh_token) {
                tracing::warn!("保存轮换后的 refresh_token 失败: {e}");
            }
            let exp =
                web::jwt_exp_secs(&session.access_token).unwrap_or(now + WEB_ACCESS_TOKEN_TTL_SECS);
            WEB_ACCESS_CACHE
                .lock()
                .unwrap()
                .insert(account_id.to_string(), (session.access_token.clone(), exp));
            // 续期成功留痕（严禁记录 token 本身），便于诊断"自动续期是否在跑"
            tracing::info!("网页 access_token 续期成功（账号 {account_id}）");
            Ok(session.access_token)
        }
        Err(WebError::Unauthorized) => {
            WEB_ACCESS_CACHE.lock().unwrap().remove(account_id);
            Err(MonthlyOutcome::Unauthorized)
        }
        // 网络/解析失败：若缓存里还有未过期的 access_token 可先用（网络抖动场景）
        Err(error) => {
            let stale = {
                let cache = WEB_ACCESS_CACHE.lock().unwrap();
                web_cache_stale(&cache, account_id, now).map(str::to_string)
            };
            match stale {
                Some(token) => Ok(token),
                None => Err(monthly_web_error(error)),
            }
        }
    }
}

/// 取该账号 token 并拉取配额；失败分支记 warn（错误类型与文案，严禁记录 token）。
/// 走哪个接口由 Provider 能力表决定
async fn fetch_with_credential(account: &Account) -> FetchOutcome {
    let token = match creds::get_active_token(account).await {
        Ok(Some((_, token))) => token,
        Ok(None) => return FetchOutcome::NoCredential,
        Err(e) => {
            tracing::warn!("配额刷新失败（账号 {}）: 读取凭证失败: {e}", account.id);
            return if matches!(&e, creds::CredError::OAuth(oauth::OAuthError::Http(_))) {
                FetchOutcome::Unreachable(e.to_string())
            } else {
                FetchOutcome::Failed {
                    message: e.to_string(),
                    category: ErrorCategory::Credential,
                }
            };
        }
    };
    let caps = Provider::of(account).caps();
    // DeepSeek 账号走余额接口（Kimi 逻辑零改动，下方原样）
    if caps.balance {
        return match DeepSeekClient::new().fetch_balance(&token).await {
            Ok(balance) => FetchOutcome::DeepSeekSuccess(Box::new((balance, now_unix()))),
            Err(QuotaError::Unauthorized) => {
                tracing::warn!(
                    "余额刷新失败（账号 {}）: 凭证无效或已过期 (Unauthorized)",
                    account.id
                );
                FetchOutcome::Failed {
                    message: "凭证无效或已过期，请在设置中重新配置".to_string(),
                    category: ErrorCategory::Unauthorized,
                }
            }
            Err(QuotaError::Http(e)) => {
                tracing::warn!("余额刷新失败（账号 {}）: 网络错误: {e}", account.id);
                FetchOutcome::Unreachable("网络错误，展示缓存数据".to_string())
            }
            // Parse / Api（含 429 限流）：展示原始错误文本
            Err(other) => {
                tracing::warn!("余额刷新失败（账号 {}）: {other}", account.id);
                FetchOutcome::Failed {
                    message: other.to_string(),
                    category: ErrorCategory::Service,
                }
            }
        };
    }
    // GLM 账号走套餐额度接口，产出映射进 KimiQuota 契约（five_hour/weekly/membership_level），
    // 成功结局复用 FetchOutcome::Success：下游与 Kimi 配额全链同构
    // （写缓存、写历史采样、低额判定、5h 重置提醒），只跳过月度拉取（无此接口）
    if Provider::of(account) == Provider::Glm {
        return match GlmClient::new()
            .fetch_quota_with_raw(&token, account.glm_team_params())
            .await
        {
            Ok((quota, raw)) => FetchOutcome::Success(Box::new((quota, now_unix(), raw))),
            Err(QuotaError::Unauthorized) => {
                tracing::warn!(
                    "GLM 额度刷新失败（账号 {}）: 凭证无效或已过期 (Unauthorized)",
                    account.id
                );
                FetchOutcome::Failed {
                    message: "凭证无效或已过期，请在设置中重新配置".to_string(),
                    category: ErrorCategory::Unauthorized,
                }
            }
            Err(QuotaError::Http(e)) => {
                tracing::warn!("GLM 额度刷新失败（账号 {}）: 网络错误: {e}", account.id);
                FetchOutcome::Unreachable("网络错误，展示缓存数据".to_string())
            }
            // Parse / Api（含 429 限流）：展示原始错误文本
            Err(other) => {
                tracing::warn!("GLM 额度刷新失败（账号 {}）: {other}", account.id);
                FetchOutcome::Failed {
                    message: other.to_string(),
                    category: ErrorCategory::Service,
                }
            }
        };
    }
    match KimiClient::new().fetch_quota_with_raw(&token).await {
        Ok((quota, raw)) => FetchOutcome::Success(Box::new((quota, now_unix(), raw))),
        Err(QuotaError::Unauthorized) => {
            tracing::warn!(
                "配额刷新失败（账号 {}）: 凭证无效或已过期 (Unauthorized)",
                account.id
            );
            FetchOutcome::Failed {
                message: "凭证无效或已过期，请在设置中重新配置".to_string(),
                category: ErrorCategory::Unauthorized,
            }
        }
        Err(QuotaError::Http(e)) => {
            tracing::warn!("配额刷新失败（账号 {}）: 网络错误: {e}", account.id);
            FetchOutcome::Unreachable("网络错误，展示缓存数据".to_string())
        }
        // Parse / Api：展示原始错误文本
        Err(other) => {
            tracing::warn!("配额刷新失败（账号 {}）: {other}", account.id);
            FetchOutcome::Failed {
                message: other.to_string(),
                category: ErrorCategory::Service,
            }
        }
    }
}

/// usages 原始响应内存截断：按 char 边界截到 20KB 内（诊断导出用）
fn truncate_raw_body(mut body: String) -> String {
    const MAX: usize = crate::diagnostics::MAX_RAW_BODY_LEN;
    if body.len() > MAX {
        let mut end = MAX;
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        body.truncate(end);
    }
    if body.capacity() > MAX {
        body.shrink_to_fit();
    }
    body
}

#[cfg(test)]
mod loading_tests;
#[cfg(test)]
mod memory_tests;
#[cfg(test)]
mod tests;
