//! Provider 能力表：三家提供商各自支持哪些数据来源。
//!
//! 设置页「数据来源与健康状态」列出的适用来源、刷新时哪些请求要发，都只查这张表
//! （唯一事实来源）。分派规则与 v1.12.0 的既有行为逐条对齐：
//! - `deepseek`：只查余额；
//! - `glm`：只查套餐额度（映射进配额契约）；
//! - `kimi`：额度 + 网页端月度总量 + 会员等级；
//! - 未识别的值（正常途径写不进 settings.json，手改 / 旧文件才可能出现）：额度照
//!   Kimi 接口请求，但不发网页端请求（月度 / 会员）。
//!
//! 「未识别值」单列一类而不是并入 Kimi：并入会让这类账号多发月度 / 会员请求，
//! 与既有行为不一致。

use serde::Serialize;

use crate::storage::Account;

/// 提供商（按 settings.json 的 `provider` 字符串分派）。
/// 序列化值与 `AccountProvider` 契约逐字一致（serde 的 snake_case 会把 DeepSeek
/// 写成 deep_seek，所以逐变体显式命名）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum Provider {
    #[default]
    #[serde(rename = "kimi")]
    Kimi,
    #[serde(rename = "deepseek")]
    DeepSeek,
    #[serde(rename = "glm")]
    Glm,
    /// 设置文件里未识别的 provider 值
    #[serde(rename = "unknown")]
    Unknown,
}

/// 刷新失败的错误类别（健康页展示用）：只说「哪一类问题」，
/// 不含凭证、响应原文、地址等细节
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCategory {
    /// 凭证无效 / 过期 / 被吊销，需要用户处理
    Unauthorized,
    /// 超过时间预算
    Timeout,
    /// 请求传输失败（断网 / 代理 / DNS）
    Network,
    /// 本地凭证读不到，或当前登录方式没有凭证
    Credential,
    /// 服务端错误 / 响应无法解析 / 限流
    Service,
}

/// 一个提供商支持的来源项
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ProviderCaps {
    /// 官方额度接口（Kimi usages / GLM Coding Plan）
    pub quota: bool,
    /// 网页端月度总量
    pub monthly: bool,
    /// 网页端会员等级
    pub membership: bool,
    /// 账户余额（DeepSeek）
    pub balance: bool,
}

impl Provider {
    /// 按存储的 provider 字符串分派（区分大小写，与既有判定一致）
    pub fn parse(raw: &str) -> Self {
        match raw {
            "deepseek" => Self::DeepSeek,
            "glm" => Self::Glm,
            "kimi" => Self::Kimi,
            _ => Self::Unknown,
        }
    }

    pub fn of(account: &Account) -> Self {
        Self::parse(&account.provider)
    }

    /// 该提供商支持的来源项
    pub fn caps(self) -> ProviderCaps {
        let (quota, monthly, membership, balance) = match self {
            Self::Kimi => (true, true, true, false),
            Self::Glm => (true, false, false, false),
            Self::DeepSeek => (false, false, false, true),
            // 既有行为：未识别值的配额走 Kimi 接口，网页端请求不发
            Self::Unknown => (true, false, false, false),
        };
        ProviderCaps {
            quota,
            monthly,
            membership,
            balance,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account_with_provider(raw: &str) -> Account {
        serde_json::from_str(&format!(
            r#"{{"id":"a1","name":"测试号","provider":"{raw}"}}"#
        ))
        .unwrap()
    }

    #[test]
    fn caps_follow_existing_dispatch() {
        assert_eq!(
            Provider::Kimi.caps(),
            ProviderCaps {
                quota: true,
                monthly: true,
                membership: true,
                balance: false
            }
        );
        assert_eq!(
            Provider::Glm.caps(),
            ProviderCaps {
                quota: true,
                monthly: false,
                membership: false,
                balance: false
            }
        );
        assert_eq!(
            Provider::DeepSeek.caps(),
            ProviderCaps {
                quota: false,
                monthly: false,
                membership: false,
                balance: true
            }
        );
    }

    /// 未识别值：额度照 Kimi 接口请求，但不发网页端请求（v1.12.0 的
    /// `provider != "kimi"` 跳过月度 / 会员）
    #[test]
    fn unknown_provider_keeps_kimi_quota_without_web_requests() {
        let unknown = Provider::parse("moonshot");
        assert_eq!(unknown, Provider::Unknown);
        assert_eq!(
            unknown.caps(),
            ProviderCaps {
                quota: true,
                monthly: false,
                membership: false,
                balance: false
            }
        );
        // 大小写 / 首尾空白不做宽容：与既有字符串判定一致
        assert_eq!(Provider::parse("DeepSeek"), Provider::Unknown);
        assert_eq!(Provider::parse(" glm"), Provider::Unknown);
        assert_eq!(Provider::parse(""), Provider::Unknown);
    }

    /// 旧版设置文件没有 provider 字段的账号按 Kimi 处理
    #[test]
    fn account_without_provider_field_is_kimi() {
        let account: Account = serde_json::from_str(r#"{"id":"a1","name":"旧号"}"#).unwrap();
        assert_eq!(Provider::of(&account), Provider::Kimi);
        assert_eq!(Provider::of(&account_with_provider("glm")), Provider::Glm);
        assert_eq!(
            Provider::of(&account_with_provider("deepseek")),
            Provider::DeepSeek
        );
    }

    /// 能力表与既有判定函数（is_deepseek / is_glm）逐值一致
    #[test]
    fn caps_agree_with_legacy_predicates() {
        for raw in ["kimi", "deepseek", "glm", "", "GLM", "moonshot"] {
            let account = account_with_provider(raw);
            let caps = Provider::of(&account).caps();
            assert_eq!(caps.balance, account.is_deepseek(), "provider={raw:?}");
            assert_eq!(caps.quota, !account.is_deepseek(), "provider={raw:?}");
            assert_eq!(
                caps.monthly,
                raw == "kimi",
                "月度只发给 provider == \"kimi\"，provider={raw:?}"
            );
        }
    }

    #[test]
    fn provider_and_categories_serialize_snake_case() {
        assert_eq!(
            serde_json::to_string(&Provider::DeepSeek).unwrap(),
            "\"deepseek\""
        );
        assert_eq!(serde_json::to_string(&Provider::Glm).unwrap(), "\"glm\"");
        assert_eq!(serde_json::to_string(&Provider::Kimi).unwrap(), "\"kimi\"");
        assert_eq!(
            serde_json::to_string(&Provider::Unknown).unwrap(),
            "\"unknown\""
        );
        assert_eq!(
            serde_json::to_string(&Provider::Glm.caps()).unwrap(),
            "{\"quota\":true,\"monthly\":false,\"membership\":false,\"balance\":false}"
        );
        assert_eq!(
            serde_json::to_string(&ErrorCategory::Unauthorized).unwrap(),
            "\"unauthorized\""
        );
    }
}
