//! 配额领域模型与解析：wire JSON → 统一"剩余%"语义的领域对象。
//!
//! 注意：Mac 版显示"已用%"，本应用按需求统一为**剩余百分比**。

use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::kimi::models::{BoosterWalletWire, Money, UsageResponse};
use crate::kimi::web::MonthlyInfo;

#[derive(Debug, Error)]
pub enum QuotaError {
    #[error("网络错误: {0}")]
    Http(String),
    #[error("API 错误 (HTTP {status}): {message}")]
    Api { status: u16, message: String },
    #[error("凭证无效或已过期 (HTTP 401/403)")]
    Unauthorized,
    #[error("响应解析失败: {0}")]
    Parse(String),
}

/// 单个时间窗口（7 天 / 5 小时）的用量
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QuotaDetail {
    /// A percentage has no provider-reported count or token limit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ratio_only: bool,
    /// Do not extrapolate if the provider representations disagree.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub conflicting: bool,
    pub used: f64,
    pub limit: f64,
    pub remaining: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_time: Option<DateTime<Utc>>,
    /// 剩余百分比 0–100
    pub percent_remaining: f64,
}

impl QuotaDetail {
    /// 距离重置还有多久，格式如 "3天2小时后重置" / "即将重置"。
    /// （移植 C# QuotaDetail.TimeUntilReset：取天/小时/分钟组件逐级降档）
    pub fn time_until_reset(&self) -> String {
        let Some(reset) = self.reset_time else {
            return "未知".to_string();
        };
        let now = Utc::now();
        if reset <= now {
            return "即将重置".to_string();
        }

        let span = reset - now;
        let days = span.num_days();
        let hours = span.num_hours() % 24;
        let minutes = span.num_minutes() % 60;

        if days > 0 {
            return format!("{}天{}小时后重置", days, hours);
        }
        if hours > 0 {
            return format!("{}小时{}分钟后重置", hours, minutes);
        }
        if minutes > 0 {
            return format!("{}分钟后重置", minutes);
        }
        "即将重置".to_string()
    }

    /// 重置时间的展示文本，格式 MM-dd HH:mm（本地时区，对齐 Mac 版 DateFormatter 行为）。
    pub fn reset_time_text(&self) -> String {
        match self.reset_time {
            Some(t) => t.with_timezone(&Local).format("%m-%d %H:%M").to_string(),
            None => "未知".to_string(),
        }
    }
}

/// 总额度（无 resetTime）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TotalQuotaInfo {
    pub limit: f64,
    pub remaining: f64,
    pub percent_remaining: f64,
}

/// Booster 钱包（金额已换算为元）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BoosterInfo {
    pub enabled: bool,
    pub balance_yuan: f64,
    pub monthly_charge_limit_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monthly_charge_limit_yuan: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monthly_used_yuan: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topup_limit_yuan: Option<f64>,
}

/// 解析后的完整配额
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KimiQuota {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub business: bool,
    /// From /usages. Cache separately from web credentials, expose once in the panel/CLI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_monthly: Option<MonthlyInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weekly: Option<QuotaDetail>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub five_hour: Option<QuotaDetail>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<TotalQuotaInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub membership_level: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub booster: Option<BoosterInfo>,
}

/// 解析 /coding/v1/usages。只按当前套餐生效的窗口组装，保留旧版 5 小时明细。
pub fn parse_usage(json: &str) -> Result<KimiQuota, QuotaError> {
    let resp: UsageResponse =
        serde_json::from_str(json).map_err(|e| QuotaError::Parse(e.to_string()))?;
    let business = resp
        .user
        .as_ref()
        .and_then(|u| u.business_id.as_deref())
        .is_some_and(|id| !id.trim().is_empty());
    // Top-level usage can be a leftover row even when the personal weekly cap is gone.
    let entry = |key: &str| ratio_window(resp.usages.as_ref()?.get(key)?);
    let weekly = if business { entry("limit_7d") } else { None };
    let legacy = resp
        .limits
        .as_deref()
        .unwrap_or_default()
        .iter()
        .find(|l| l.window.as_ref().and_then(|w| w.duration) == Some(300))
        .and_then(|l| l.detail.as_ref())
        .filter(|d| {
            parse_num(d.used.as_deref())
                .or_else(|| parse_num(d.remaining.as_deref()))
                .is_some_and(|v| v >= 0.0)
        })
        .and_then(|d| {
            make_detail(
                d.limit.as_deref(),
                d.used.as_deref(),
                d.remaining.as_deref(),
                d.reset_time.as_deref(),
            )
        });
    let five_hour = match (entry("limit_5h"), legacy) {
        (Some(mut current), Some(old)) => {
            // Old quantities can be rounded to whole points. Never mix the two clocks.
            current.conflicting = (current.percent_remaining - old.percent_remaining).abs() > 1.0
                || matches!((current.reset_time, old.reset_time), (Some(a),Some(b)) if a.timestamp() != b.timestamp());
            Some(current)
        }
        (new, old) => new.or(old),
    };
    let usage_monthly = entry("limit_month_total").map(|total| {
        let code = entry("limit_month_code").filter(|c| {
            c.used <= total.used
                && c.reset_time.map(|d| d.timestamp()) == total.reset_time.map(|d| d.timestamp())
        });
        let code_pct = code.as_ref().map_or(0.0, |c| c.used);
        MonthlyInfo {
            total_pct: total.used,
            code_pct,
            kimi_pct: total.used - code_pct,
            breakdown_unavailable: code.is_none(),
            reset_time: total.reset_time.map(|d| d.to_rfc3339()),
        }
    });

    // 总额度：无 resetTime，used 由 remaining 反推（与 C# 一致）；
    // totalQuota:{}（limit/remaining 均缺失）视为无总额度，产出 None
    let total = resp.total_quota.as_ref().and_then(|t| {
        if t.limit.is_none() && t.remaining.is_none() {
            return None;
        }
        let d = make_detail(t.limit.as_deref(), None, t.remaining.as_deref(), None)?;
        Some(TotalQuotaInfo {
            limit: d.limit,
            remaining: d.remaining,
            percent_remaining: d.percent_remaining,
        })
    });

    let membership_level = resp
        .user
        .as_ref()
        .and_then(|u| u.membership.as_ref())
        .and_then(|m| m.level.clone());

    let booster = resp.booster_wallet.as_ref().map(make_booster);

    Ok(KimiQuota {
        business,
        usage_monthly,
        weekly,
        five_hour,
        total,
        membership_level,
        booster,
    })
}

/// 比例窗口使用 0..1 小数。缺失和非法比例不代表零消耗。
fn ratio_window(value: &serde_json::Value) -> Option<QuotaDetail> {
    let ratio = value.get("used_ratio")?;
    let ratio = ratio
        .as_f64()
        .or_else(|| ratio.as_str()?.trim().parse::<f64>().ok())?;
    if !(0.0..=1.0).contains(&ratio) {
        return None;
    }
    let used = crate::kimi::web::ratio_to_pct(ratio);
    let remaining = 100.0 - used;
    Some(QuotaDetail {
        ratio_only: true,
        used,
        limit: 100.0,
        remaining,
        percent_remaining: remaining,
        reset_time: parse_reset_time(value.get("reset_time").and_then(|v| v.as_str())),
        ..Default::default()
    })
}

impl KimiQuota {
    /// Deserializing an old account cache must not bring back a retired personal window.
    pub fn apply_kimi_plan(&mut self) {
        if !self.business {
            self.weekly = None;
        }
    }
}

/// 任一已存在配额项（weekly / five_hour / total）的剩余百分比低于阈值
/// （如 20.0）时返回 true，用于托盘变红告警。缺失的段不参与判定。
pub fn needs_low_warning(quota: &KimiQuota, threshold_pct: f64) -> bool {
    quota
        .weekly
        .as_ref()
        .is_some_and(|w| w.percent_remaining < threshold_pct)
        || quota
            .five_hour
            .as_ref()
            .is_some_and(|f| f.percent_remaining < threshold_pct)
        || quota
            .total
            .as_ref()
            .is_some_and(|t| t.percent_remaining < threshold_pct)
}

/// 月度接口以已用百分比表示额度。与月度卡片一致，按剩余百分比严格小于阈值判定。
pub fn monthly_needs_low_warning(used_pct: f64, threshold_pct: f64) -> bool {
    100.0 - used_pct < threshold_pct
}

/// DeepSeek 低余额判定（仅在最近一次获取成功的前提下调用，失败账号永不低额）：
/// 明确报告服务不可用，或有效人民币余额严格低于人民币告警线。
/// 外币、缺失金额及未报告不可用状态的旧缓存不参与金额告警。
pub fn deepseek_needs_low_warning(
    balance: &crate::deepseek::models::DeepSeekBalance,
    threshold_yuan: f64,
) -> bool {
    let unavailable = balance.availability_reported == Some(true) && !balance.is_available;
    unavailable
        || (threshold_yuan > 0.0
            && crate::deepseek::models::valid_cny_amount(balance)
                .is_some_and(|amount| amount < threshold_yuan))
}

/// 构造单条用量明细（移植 C# `MakeDetail`，百分比改为剩余语义）。
fn make_detail(
    limit: Option<&str>,
    used: Option<&str>,
    remaining: Option<&str>,
    reset_time: Option<&str>,
) -> Option<QuotaDetail> {
    let li = parse_num(limit).filter(|limit| *limit > 0.0)?;

    // used 缺失（或非法）时用 limit - remaining 反推；两者都缺则保留 proto3 的零值兼容。
    let us = match parse_num(used) {
        Some(v) => v,
        None => match parse_num(remaining) {
            Some(re) => (li - re).max(0.0),
            None => 0.0,
        },
    };
    // remaining 一律由 limit - used 反推（与 C# 一致，不信任两端同时给出的不一致数据）
    let re = (li - us).max(0.0);
    let pct = re / li * 100.0;

    Some(QuotaDetail {
        used: us,
        limit: li,
        remaining: re,
        reset_time: parse_reset_time(reset_time),
        percent_remaining: pct,
        ..Default::default()
    })
}

/// 构造加油包钱包（处理余额 1e-8 换算与 proto3 缺省布尔）。
fn make_booster(raw: &BoosterWalletWire) -> BoosterInfo {
    let status = raw.status.as_deref().unwrap_or("STATUS_UNKNOWN");
    let upper = status.to_uppercase();
    let enabled = upper == "STATUS_ACTIVE" || upper == "STATUS_ENABLED";

    // 真实余额：仅当加油包启用且接口返回 amountLeft（单位 1e-8 元）时读取；
    // 未启用时接口可能返回"月度上限 - 月度消费"相关值（如 ¥75）而非真实余额，显示 ¥0。
    let balance_yuan = if enabled {
        raw.balance
            .as_ref()
            .and_then(|b| b.amount_left.as_deref())
            .and_then(|s| s.trim().parse::<f64>().ok())
            .map(|v| (v / 100_000_000.0).max(0.0))
            .unwrap_or(0.0)
    } else {
        0.0
    };

    BoosterInfo {
        enabled,
        balance_yuan,
        // proto3 JSON 中 false 会被省略，缺省即"未启用月度上限"
        monthly_charge_limit_enabled: raw.monthly_charge_limit_enabled.unwrap_or(false),
        monthly_charge_limit_yuan: money_yuan(raw.monthly_charge_limit.as_ref()),
        monthly_used_yuan: money_yuan(raw.monthly_used.as_ref()),
        topup_limit_yuan: money_yuan(raw.topup_limit.as_ref()),
    }
}

/// priceInCents（字符串形式的分）→ 元；字段缺失或解析失败为 None。
fn money_yuan(m: Option<&Money>) -> Option<f64> {
    m.and_then(|m| m.price_in_cents.as_deref())
        .and_then(|s| s.trim().parse::<i64>().ok())
        .map(|c| c as f64 / 100.0)
}

/// 解析含毫秒的 ISO8601 resetTime；失败容忍为 None。
fn parse_reset_time(s: Option<&str>) -> Option<DateTime<Utc>> {
    let s = s?;
    if s.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .ok()
}

/// 解析数值字符串（接口返回字符串形式的整数），非法按 None 处理（对齐 C# TryParse 落空分支）。
fn parse_num(s: Option<&str>) -> Option<f64> {
    s.and_then(|v| v.trim().parse::<i64>().ok())
        .map(|v| v as f64)
}

#[cfg(test)]
mod tests {
    use crate::deepseek::models::DeepSeekBalance;

    use super::deepseek_needs_low_warning;

    fn balance(is_available: bool, total: f64) -> DeepSeekBalance {
        DeepSeekBalance {
            is_available,
            availability_reported: Some(true),
            currency: "CNY".to_string(),
            total_balance: total,
            total_balance_reported: Some(true),
            granted_balance: 0.0,
            topped_up_balance: total,
        }
    }

    #[test]
    fn deepseek_low_when_below_threshold_or_unavailable() {
        // 低于阈值（元）：低额
        assert!(deepseek_needs_low_warning(&balance(true, 3.20), 5.0));
        // 余额不可用：无论金额都低额
        assert!(deepseek_needs_low_warning(&balance(false, 100.0), 5.0));
    }

    #[test]
    fn foreign_missing_and_unreported_amounts_never_trigger_amount_alerts() {
        let mut foreign = balance(true, 1.0);
        foreign.currency = "USD".into();
        assert!(!deepseek_needs_low_warning(&foreign, 5.0));
        foreign.currency = "EUR".into();
        assert!(!deepseek_needs_low_warning(&foreign, 5.0));

        let mut missing = balance(true, 0.0);
        missing.total_balance_reported = Some(false);
        assert!(!deepseek_needs_low_warning(&missing, 5.0));
        missing.total_balance_reported = None;
        assert!(!deepseek_needs_low_warning(&missing, 5.0));

        let mut legacy_availability = balance(false, 100.0);
        legacy_availability.availability_reported = Some(false);
        assert!(!deepseek_needs_low_warning(&legacy_availability, 5.0));
    }

    #[test]
    fn deepseek_not_low_at_or_above_threshold() {
        // 恰好等于阈值不算低额（严格小于触发，与 needs_low_warning 语义一致）
        assert!(!deepseek_needs_low_warning(&balance(true, 5.0), 5.0));
        assert!(!deepseek_needs_low_warning(&balance(true, 12.34), 5.0));
    }
}
