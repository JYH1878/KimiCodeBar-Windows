//! 「数据来源与健康状态」的快照模型与判定（设置页用，`get_data_health` 的返回）。
//!
//! 回答三个问题：数据从哪来、上次何时刷新成功、现在能不能信。输入只有时间戳、
//! 结局类别与能力表——不含凭证、原始响应或本地路径。判定全部是纯函数，时钟入参。
//!
//! 状态口径（`HealthState`）：
//! - 有过成功：旧值与成功时间永远保留，按「距上次成功是否超出刷新周期」分
//!   新鲜 / 陈旧；刷新失败只追加错误类别，不改写这两项；
//! - 没有过成功：未配置（没有凭证，不会发请求）/ 从未成功（已配置，还没有结果）/
//!   不可用（已配置，最近一次刷新失败，没有任何数据）；有数据但不知道多久以前
//!   （v1.12.0 升级上来的月度缓存）按陈旧处理。
//!
//! 新鲜阈值复用各来源既有的刷新周期：远端 = 自动刷新间隔，本地 = 扫描周期。

use serde::Serialize;

use crate::local_usage::ScanHealth;
use crate::provider::{ErrorCategory, Provider, ProviderCaps};

/// 单个来源的可信状态
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    /// 上次成功在刷新周期内
    Fresh,
    /// 有数据，但上次成功已超出刷新周期
    Stale,
    /// 该来源没有配置凭证，不会发起请求
    NotConfigured,
    /// 已配置但还没有任何结果（尚未刷新 / 首次刷新进行中）
    Never,
    /// 已配置，最近一次刷新失败，没有任何数据
    Unavailable,
}

/// 单个来源的判定输入（由运行时快照整理）
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceInput {
    /// 当前方式下凭证可用（false = 拉取直接短路，不发请求）
    pub configured: bool,
    /// 手上有上次成功留下的数据。v1.12.0 升级上来的月度缓存没有记成功时间：
    /// 有数据但年龄未知时按「陈旧」处理，不能说成「从未成功」
    pub has_data: bool,
    /// 上次成功时间（epoch 秒）
    pub last_success_at: Option<i64>,
    /// 最近一次刷新失败的类别；上次刷新成功（或还没刷新过）为 None
    pub error: Option<ErrorCategory>,
    /// 鉴权已过期：数据保留但不再更新，需重新授权
    pub auth_expired: bool,
}

/// 单个账号的判定输入
#[derive(Debug, Clone)]
pub struct AccountInput {
    pub account_id: String,
    pub account_name: String,
    pub provider: Provider,
    /// 官方额度（Kimi / GLM）或余额（DeepSeek）
    pub quota: SourceInput,
    /// 月度总量；该提供商没有这个来源时为 None
    pub monthly: Option<SourceInput>,
}

/// 单个来源的健康快照
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceHealth {
    pub state: HealthState,
    /// 上次成功时间（epoch 秒）；从未成功为 None
    pub last_success_at: Option<i64>,
    /// 距上次成功的秒数（0 = 刚刚成功）；从未成功为 None
    pub age_secs: Option<i64>,
    /// 最近一次刷新失败的类别；上次刷新成功为 None
    pub error: Option<ErrorCategory>,
    /// 鉴权已过期（数据保留但不再更新，需重新授权）
    pub auth_expired: bool,
}

/// 单个账号的健康快照
#[derive(Debug, Clone, Serialize)]
pub struct AccountHealth {
    pub account_id: String,
    pub account_name: String,
    pub provider: Provider,
    /// 能力表：这家提供商适用哪些来源
    pub caps: ProviderCaps,
    /// 官方额度（Kimi / GLM）或余额（DeepSeek）
    pub quota: SourceHealth,
    /// 月度总量；该提供商没有这个来源时为 None
    pub monthly: Option<SourceHealth>,
}

/// 整体健康快照
#[derive(Debug, Clone, Serialize)]
pub struct DataHealth {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zcode: Option<crate::local_usage::zcode_attribution::Status>,
    /// 生成时刻（epoch 秒），前端换算「多久以前」的基准
    pub now: i64,
    /// 是否有一轮刷新在进行中
    pub loading: bool,
    /// 远端来源，顺序 = 账号列表顺序
    pub accounts: Vec<AccountHealth>,
    /// 本地日志来源（汇总、脱敏标签、错误类别）
    pub local: ScanHealth,
    /// 本地扫描整体新鲜度（never = 还没有完成过扫描）
    pub local_state: HealthState,
    /// 远端来源的新鲜阈值（秒）= 自动刷新间隔
    pub remote_fresh_secs: i64,
    /// 本地来源的新鲜阈值（秒）= 扫描周期
    pub local_fresh_secs: i64,
}

/// 「距上次成功是否还在周期内」（纯函数）：恰好等于周期算陈旧。
/// 成功时刻在未来（时钟回拨 / 写入方时钟偏快）同样算新鲜——刚刷新过的数据不会
/// 因为本机时钟回拨被判成陈旧
fn within_period(now: i64, last_success_at: i64, fresh_secs: i64) -> bool {
    now - last_success_at < fresh_secs.max(1)
}

/// 单个来源的状态判定（纯函数）
pub fn source_state(input: &SourceInput, now: i64, fresh_secs: i64) -> HealthState {
    match (input.configured, input.last_success_at, input.has_data) {
        // 有过成功：旧值与时间保留，只按年龄分新鲜 / 陈旧
        (_, Some(at), _) => {
            if within_period(now, at, fresh_secs) {
                HealthState::Fresh
            } else {
                HealthState::Stale
            }
        }
        // 有数据但不知道多久以前（v1.12.0 的月度缓存没有记成功时间）：按陈旧处理
        (_, None, true) => HealthState::Stale,
        (false, None, false) => HealthState::NotConfigured,
        (true, None, false) if input.error.is_none() => HealthState::Never,
        (true, None, false) => HealthState::Unavailable,
    }
}

fn source_health(input: &SourceInput, now: i64, fresh_secs: i64) -> SourceHealth {
    SourceHealth {
        state: source_state(input, now, fresh_secs),
        last_success_at: input.last_success_at,
        // 未来时刻按 0 秒计（「刚刚」），不显示负数
        age_secs: input.last_success_at.map(|at| (now - at).max(0)),
        error: input.error,
        auth_expired: input.auth_expired,
    }
}

/// 组装健康快照（纯函数，时钟与阈值入参）
pub fn build_health(
    accounts: Vec<AccountInput>,
    local: ScanHealth,
    now: i64,
    remote_fresh_secs: i64,
    local_fresh_secs: i64,
    loading: bool,
) -> DataHealth {
    let local_state = match local.last_scan_at {
        Some(at) if within_period(now, at, local_fresh_secs) => HealthState::Fresh,
        Some(_) => HealthState::Stale,
        None => HealthState::Never,
    };
    DataHealth {
        history_bytes: None,
        zcode: None,
        now,
        loading,
        accounts: accounts
            .into_iter()
            .map(|account| {
                let caps = account.provider.caps();
                AccountHealth {
                    account_id: account.account_id,
                    account_name: account.account_name,
                    provider: account.provider,
                    caps,
                    quota: source_health(&account.quota, now, remote_fresh_secs),
                    monthly: account
                        .monthly
                        .map(|monthly| source_health(&monthly, now, remote_fresh_secs)),
                }
            })
            .collect(),
        local,
        local_state,
        remote_fresh_secs,
        local_fresh_secs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;
    const PERIOD: i64 = 300;

    fn input(
        configured: bool,
        last_success_at: Option<i64>,
        error: Option<ErrorCategory>,
    ) -> SourceInput {
        SourceInput {
            configured,
            has_data: last_success_at.is_some(),
            last_success_at,
            error,
            auth_expired: false,
        }
    }

    /// 有数据但没有成功时间（v1.12.0 升级上来的月度缓存）：按陈旧处理，
    /// 不能说成「从未成功」；失败类别照常透出
    #[test]
    fn data_without_known_success_time_is_stale_not_never() {
        let mut legacy = input(true, None, Some(ErrorCategory::Unauthorized));
        legacy.has_data = true;
        legacy.auth_expired = true;
        let health = source_health(&legacy, NOW, PERIOD);
        assert_eq!(health.state, HealthState::Stale);
        assert_eq!((health.last_success_at, health.age_secs), (None, None));
        assert_eq!(health.error, Some(ErrorCategory::Unauthorized));
        assert!(health.auth_expired);
        // 没有数据时同样的输入才是「不可用」
        let nodata = input(true, None, Some(ErrorCategory::Unauthorized));
        assert_eq!(source_state(&nodata, NOW, PERIOD), HealthState::Unavailable);
    }

    fn account(
        provider: Provider,
        quota: SourceInput,
        monthly: Option<SourceInput>,
    ) -> AccountInput {
        AccountInput {
            account_id: "acc-1".to_string(),
            account_name: "测试号".to_string(),
            provider,
            quota,
            monthly,
        }
    }

    /// 新鲜 / 陈旧的边界：差 1 秒新鲜，恰好等于周期陈旧
    #[test]
    fn freshness_boundary_is_the_refresh_period() {
        let inside = input(true, Some(NOW - (PERIOD - 1)), None);
        let exactly = input(true, Some(NOW - PERIOD), None);
        let outside = input(true, Some(NOW - PERIOD - 1), None);
        assert_eq!(source_state(&inside, NOW, PERIOD), HealthState::Fresh);
        assert_eq!(source_state(&exactly, NOW, PERIOD), HealthState::Stale);
        assert_eq!(source_state(&outside, NOW, PERIOD), HealthState::Stale);
        // 刚刚成功
        let just_now = input(true, Some(NOW), None);
        assert_eq!(source_state(&just_now, NOW, PERIOD), HealthState::Fresh);
        let health = source_health(&just_now, NOW, PERIOD);
        assert_eq!(health.age_secs, Some(0));
    }

    /// 阈值跟随各来源的刷新周期：同一份数据在 1 分钟周期下陈旧、在 10 分钟周期下新鲜
    #[test]
    fn freshness_follows_each_period() {
        let data = input(true, Some(NOW - 120), None);
        assert_eq!(source_state(&data, NOW, 60), HealthState::Stale);
        assert_eq!(source_state(&data, NOW, 600), HealthState::Fresh);
        // 本地扫描周期 180 秒
        assert_eq!(source_state(&data, NOW, 180), HealthState::Fresh);
    }

    /// 时钟回拨：成功时刻在未来，同样算新鲜，且年龄不显示负数
    #[test]
    fn future_success_time_counts_as_fresh() {
        let skewed = input(true, Some(NOW + 3600), None);
        assert_eq!(source_state(&skewed, NOW, PERIOD), HealthState::Fresh);
        assert_eq!(source_health(&skewed, NOW, PERIOD).age_secs, Some(0));
    }

    /// 刷新失败：保留上次成功值与时间，只追加错误类别
    #[test]
    fn failed_refresh_keeps_last_success_time_and_adds_category() {
        for category in [
            ErrorCategory::Unauthorized,
            ErrorCategory::Timeout,
            ErrorCategory::Network,
            ErrorCategory::Credential,
            ErrorCategory::Service,
        ] {
            let failed = input(true, Some(NOW - 30), Some(category));
            let health = source_health(&failed, NOW, PERIOD);
            assert_eq!(health.state, HealthState::Fresh, "{category:?}");
            assert_eq!(health.last_success_at, Some(NOW - 30), "{category:?}");
            assert_eq!(health.age_secs, Some(30), "{category:?}");
            assert_eq!(health.error, Some(category), "{category:?}");
            // 失败持续到超出周期 → 陈旧，成功时间仍是原来那次
            let old = input(true, Some(NOW - PERIOD * 20), Some(category));
            let health = source_health(&old, NOW, PERIOD);
            assert_eq!(health.state, HealthState::Stale, "{category:?}");
            assert_eq!(
                health.last_success_at,
                Some(NOW - PERIOD * 20),
                "{category:?}"
            );
        }
        // 上次刷新成功：没有错误类别
        assert_eq!(
            source_health(&input(true, Some(NOW - 5), None), NOW, PERIOD).error,
            None
        );
    }

    /// 从未成功时三分：未配置 / 尚无结果 / 不可用
    #[test]
    fn without_success_state_separates_unconfigured_never_unavailable() {
        assert_eq!(
            source_state(&input(false, None, None), NOW, PERIOD),
            HealthState::NotConfigured
        );
        // 没有凭证时即使记着失败类别，口径仍是「未配置」（不发请求）
        assert_eq!(
            source_state(
                &input(false, None, Some(ErrorCategory::Credential)),
                NOW,
                PERIOD
            ),
            HealthState::NotConfigured
        );
        assert_eq!(
            source_state(&input(true, None, None), NOW, PERIOD),
            HealthState::Never
        );
        assert_eq!(
            source_state(
                &input(true, None, Some(ErrorCategory::Timeout)),
                NOW,
                PERIOD
            ),
            HealthState::Unavailable
        );
        let never = source_health(&input(true, None, None), NOW, PERIOD);
        assert_eq!((never.last_success_at, never.age_secs), (None, None));
    }

    /// 月度鉴权过期是与年龄并列的独立信号：刚过期时数据仍算新鲜，但标记已过期
    #[test]
    fn monthly_auth_expired_is_reported_alongside_age() {
        let mut expired = input(true, Some(NOW - 60), Some(ErrorCategory::Unauthorized));
        expired.auth_expired = true;
        let health = source_health(&expired, NOW, PERIOD);
        assert_eq!(health.state, HealthState::Fresh);
        assert!(health.auth_expired);
        assert_eq!(health.error, Some(ErrorCategory::Unauthorized));
    }

    /// 整体快照：能力表决定列哪些来源；本地状态按扫描周期判定；序列化形态稳定
    #[test]
    fn build_lists_sources_by_caps_and_serializes() {
        let accounts = vec![
            account(
                Provider::Kimi,
                input(true, Some(NOW - 10), None),
                Some(input(true, Some(NOW - 2000), None)),
            ),
            account(
                Provider::DeepSeek,
                input(true, None, Some(ErrorCategory::Network)),
                None,
            ),
            account(Provider::Glm, input(false, None, None), None),
        ];
        let local = ScanHealth {
            last_scan_at: Some(NOW - 100),
            ..Default::default()
        };
        let health = build_health(accounts, local, NOW, PERIOD, 180, true);

        assert_eq!(health.local_state, HealthState::Fresh);
        assert!(health.loading);
        assert_eq!(health.remote_fresh_secs, PERIOD);
        assert_eq!(health.local_fresh_secs, 180);

        let kimi = &health.accounts[0];
        assert_eq!(kimi.quota.state, HealthState::Fresh);
        assert_eq!(
            kimi.monthly.as_ref().map(|m| m.state),
            Some(HealthState::Stale)
        );
        assert!(kimi.caps.monthly && kimi.caps.membership && kimi.caps.quota);
        let deepseek = &health.accounts[1];
        assert_eq!(deepseek.quota.state, HealthState::Unavailable);
        assert_eq!(deepseek.quota.error, Some(ErrorCategory::Network));
        assert!(deepseek.monthly.is_none(), "DeepSeek 没有月度来源，不列");
        let glm = &health.accounts[2];
        assert_eq!(glm.quota.state, HealthState::NotConfigured);
        assert!(glm.monthly.is_none());

        let json = serde_json::to_value(&health).unwrap();
        assert_eq!(json["accounts"][0]["provider"], "kimi");
        assert_eq!(json["accounts"][0]["quota"]["state"], "fresh");
        assert_eq!(json["accounts"][0]["quota"]["age_secs"], 10);
        assert_eq!(json["accounts"][1]["quota"]["error"], "network");
        assert_eq!(
            json["accounts"][1]["quota"]["last_success_at"],
            serde_json::Value::Null
        );
        assert_eq!(json["accounts"][2]["monthly"], serde_json::Value::Null);
        assert_eq!(json["local_state"], "fresh");
    }

    /// 还没有完成过扫描：本地状态 never
    #[test]
    fn local_state_is_never_before_first_scan() {
        let health = build_health(Vec::new(), ScanHealth::default(), NOW, PERIOD, 180, false);
        assert_eq!(health.local_state, HealthState::Never);
        assert!(!health.loading);
        assert!(health.accounts.is_empty());
    }
}
