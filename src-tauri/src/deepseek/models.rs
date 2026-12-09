//! DeepSeek 余额的 wire 模型与领域模型：`GET /user/balance` 响应 → 面板契约对象。
//!
//! 接口返回（金额均为字符串）：
//! `{"is_available":true,"balance_infos":[{"currency":"CNY","total_balance":"12.34",
//! "granted_balance":"2.00","topped_up_balance":"10.34"}]}`
//! 多币种只认领 CNY；无可靠人民币金额时保留未知，不跨币种求和或换算。

use serde::{Deserialize, Serialize};

use crate::quota::QuotaError;

/// 余额接口 wire 响应
#[derive(Debug, Deserialize)]
pub struct BalanceResponseWire {
    /// 账户是否可用（false 视为低额，走红点 + 托盘红）
    #[serde(default)]
    pub is_available: Option<bool>,
    #[serde(default)]
    pub balance_infos: Vec<BalanceInfoWire>,
}

/// 单币种余额（金额是字符串，如 "12.34"）
#[derive(Debug, Deserialize)]
pub struct BalanceInfoWire {
    #[serde(default)]
    pub currency: String,
    #[serde(default)]
    pub total_balance: String,
    #[serde(default)]
    pub granted_balance: String,
    #[serde(default)]
    pub topped_up_balance: String,
}

/// 面板契约对象（与 src/types.ts 的 DeepSeekBalance 一一对应，snake_case；金额单位元，f64）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DeepSeekBalance {
    /// 账户是否可用（false 面板显示不可用横幅并计为低额）
    pub is_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability_reported: Option<bool>,
    /// 币种（如 "CNY" / "USD"）
    pub currency: String,
    /// 总余额（元）
    pub total_balance: f64,
    /// Tracks whether the API supplied a valid amount. Older cache entries lack
    /// this flag, so their zero fallback cannot be distinguished from a real zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_balance_reported: Option<bool>,
    /// 其中赠金余额（元）
    pub granted_balance: f64,
    /// 其中充值余额（元）
    pub topped_up_balance: f64,
}

/// 解析 `/user/balance` 响应 JSON 为领域模型：金额字符串转 f64。
/// 多币种只认领 CNY；无 CNY、空列表或非法总金额均保留未知标记。
pub fn parse_balance(json: &str) -> Result<DeepSeekBalance, QuotaError> {
    let resp: BalanceResponseWire =
        serde_json::from_str(json).map_err(|e| QuotaError::Parse(e.to_string()))?;
    Ok(pick_balance(resp.is_available, &resp.balance_infos))
}

/// 多币种只认领 CNY；没有可靠人民币金额时保留未知，不用外币或零值代替。
fn pick_balance(availability: Option<bool>, infos: &[BalanceInfoWire]) -> DeepSeekBalance {
    let is_available = availability.unwrap_or(false);
    let availability_reported = Some(availability.is_some());
    let picked = infos.iter().find(|info| is_cny_currency(&info.currency));
    match picked {
        Some(info) => {
            let total = reported_amount(&info.total_balance);
            DeepSeekBalance {
                is_available,
                availability_reported,
                currency: "CNY".to_string(),
                total_balance: total.unwrap_or(0.0),
                total_balance_reported: Some(total.is_some()),
                granted_balance: parse_amount(&info.granted_balance),
                topped_up_balance: parse_amount(&info.topped_up_balance),
            }
        }
        None => DeepSeekBalance {
            is_available,
            availability_reported,
            currency: "CNY".to_string(),
            total_balance: 0.0,
            total_balance_reported: Some(false),
            granted_balance: 0.0,
            topped_up_balance: 0.0,
        },
    }
}

pub fn is_cny_currency(currency: &str) -> bool {
    currency.trim().eq_ignore_ascii_case("CNY") || currency.trim().eq_ignore_ascii_case("RMB")
}

/// 有效人民币金额：币种明确、数值有限且接口确实报告过；旧缓存的非零值继续可读。
pub fn valid_cny_amount(balance: &DeepSeekBalance) -> Option<f64> {
    let amount = balance.total_balance;
    let reported = balance.total_balance_reported.unwrap_or(amount != 0.0);
    (is_cny_currency(&balance.currency) && reported && amount.is_finite()).then_some(amount)
}

/// 金额字符串 → f64；空白/非法按 0（与 quota::parse_num 的容忍语义一致），NaN/inf 按 0
/// （f64 parse 接受 "NaN"/"inf"，而 NaN 比较恒 false 会永久关掉低余额告警）
fn parse_amount(s: &str) -> f64 {
    reported_amount(s).unwrap_or(0.0)
}

fn reported_amount(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_explicit_zero_distinct_from_a_missing_or_invalid_total() {
        for (value, reported) in [("0.00", true), ("", false), ("NaN", false), ("inf", false)] {
            let json = serde_json::json!({ "is_available": true, "balance_infos": [
                { "currency": "CNY", "total_balance": value }
            ] });
            let balance = parse_balance(&json.to_string()).unwrap();
            assert_eq!(balance.total_balance, 0.0);
            assert_eq!(balance.total_balance_reported, Some(reported));
            let cached: DeepSeekBalance =
                serde_json::from_str(&serde_json::to_string(&balance).unwrap()).unwrap();
            assert_eq!(cached.total_balance_reported, Some(reported));
        }
        let empty = parse_balance(r#"{"is_available":true,"balance_infos":[]}"#).unwrap();
        assert_eq!(empty.total_balance_reported, Some(false));
        let missing_availability =
            parse_balance(r#"{"balance_infos":[{"currency":"CNY","total_balance":"12"}]}"#)
                .unwrap();
        assert_eq!(missing_availability.availability_reported, Some(false));
        assert_eq!(missing_availability.total_balance_reported, Some(true));
    }

    #[test]
    fn only_cny_is_a_reportable_amount_and_legacy_cache_stays_conservative() {
        let mixed = parse_balance(r#"{"is_available":true,"balance_infos":[{"currency":"USD","total_balance":"99.00"},{"currency":"CNY","total_balance":"3.20"}]}"#).unwrap();
        assert_eq!(valid_cny_amount(&mixed), Some(3.2));

        for currency in ["USD", "EUR"] {
            let only = parse_balance(&format!(r#"{{"is_available":true,"balance_infos":[{{"currency":"{currency}","total_balance":"8.50"}}]}}"#)).unwrap();
            assert_eq!(valid_cny_amount(&only), None);
            assert_eq!(only.total_balance_reported, Some(false));
        }

        let explicit_zero = parse_balance(
            r#"{"is_available":true,"balance_infos":[{"currency":"CNY","total_balance":"0.00"}]}"#,
        )
        .unwrap();
        assert_eq!(valid_cny_amount(&explicit_zero), Some(0.0));

        let mut legacy: DeepSeekBalance = serde_json::from_str(
            r#"{"is_available":true,"currency":"USD","total_balance":8.5,"granted_balance":0.0,"topped_up_balance":8.5}"#,
        )
        .unwrap();
        assert_eq!(valid_cny_amount(&legacy), None);
        legacy.currency = "CNY".into();
        assert_eq!(valid_cny_amount(&legacy), Some(8.5));
        legacy.total_balance = 0.0;
        assert_eq!(valid_cny_amount(&legacy), None);
    }

    #[test]
    fn parses_string_amounts_to_f64() {
        let json = r#"{"is_available":true,"balance_infos":[{"currency":"CNY","total_balance":"12.34","granted_balance":"2.00","topped_up_balance":"10.34"}]}"#;
        let b = parse_balance(json).unwrap();
        assert!(b.is_available);
        assert_eq!(b.currency, "CNY");
        assert!((b.total_balance - 12.34).abs() < 1e-9);
        assert!((b.granted_balance - 2.0).abs() < 1e-9);
        assert!((b.topped_up_balance - 10.34).abs() < 1e-9);
    }

    #[test]
    fn multi_currency_prefers_cny() {
        // 多币种取 CNY，即使它排在后面且金额更小（不跨币种求和）
        let json = r#"{"is_available":true,"balance_infos":[{"currency":"USD","total_balance":"99.00","granted_balance":"0.00","topped_up_balance":"99.00"},{"currency":"CNY","total_balance":"3.20","granted_balance":"1.00","topped_up_balance":"2.20"}]}"#;
        let b = parse_balance(json).unwrap();
        assert_eq!(b.currency, "CNY");
        assert!((b.total_balance - 3.20).abs() < 1e-9);
    }

    #[test]
    fn no_cny_keeps_amount_unknown() {
        // 无 CNY：USD/EUR 金额不能替代人民币，也不按汇率猜测。
        let json = r#"{"is_available":true,"balance_infos":[{"currency":"EUR","total_balance":"0.00","granted_balance":"0.00","topped_up_balance":"0.00"},{"currency":"USD","total_balance":"8.50","granted_balance":"8.50","topped_up_balance":"0.00"}]}"#;
        let b = parse_balance(json).unwrap();
        assert_eq!(b.currency, "CNY");
        assert_eq!(b.total_balance_reported, Some(false));
        assert_eq!(valid_cny_amount(&b), None);
    }

    #[test]
    fn nan_and_inf_amounts_fall_back_to_zero() {
        // Rust 的 f64 parse 接受 "NaN"/"inf"：NaN 比较恒 false 会永久关掉低余额告警，
        // 非有限值一律按 0 处理
        for bad in ["NaN", "inf", "-inf", "Infinity"] {
            let json = format!(
                r#"{{"is_available":true,"balance_infos":[{{"currency":"CNY","total_balance":"{bad}","granted_balance":"0.00","topped_up_balance":"0.00"}}]}}"#
            );
            let b = parse_balance(&json).unwrap();
            assert_eq!(b.total_balance, 0.0, "{bad} 应按 0 处理");
            assert!(b.total_balance.is_finite());
        }
    }

    #[test]
    fn no_cny_all_zero_is_not_an_authoritative_zero() {
        let json = r#"{"is_available":true,"balance_infos":[{"currency":"USD","total_balance":"0.00","granted_balance":"0.00","topped_up_balance":"0.00"}]}"#;
        let b = parse_balance(json).unwrap();
        assert_eq!(b.currency, "CNY");
        assert_eq!(b.total_balance_reported, Some(false));
        assert_eq!(valid_cny_amount(&b), None);
    }

    #[test]
    fn is_available_false_propagates() {
        // 余额不可用：标志原样透出（上层据此判低额 + 显示不可用横幅）
        let json = r#"{"is_available":false,"balance_infos":[{"currency":"CNY","total_balance":"0.00","granted_balance":"0.00","topped_up_balance":"0.00"}]}"#;
        let b = parse_balance(json).unwrap();
        assert!(!b.is_available);
    }

    #[test]
    fn empty_balance_infos_yields_zero_cny() {
        let b = parse_balance(r#"{"is_available":true,"balance_infos":[]}"#).unwrap();
        assert!(b.is_available);
        assert_eq!(b.currency, "CNY");
        assert_eq!(b.total_balance, 0.0);
    }

    #[test]
    fn invalid_amount_string_tolerated_as_zero() {
        let json = r#"{"is_available":true,"balance_infos":[{"currency":"CNY","total_balance":"abc","granted_balance":"","topped_up_balance":" 10.5 "}]}"#;
        let b = parse_balance(json).unwrap();
        assert_eq!(b.total_balance, 0.0);
        assert_eq!(b.granted_balance, 0.0);
        assert!((b.topped_up_balance - 10.5).abs() < 1e-9);
    }

    #[test]
    fn invalid_json_is_parse_error() {
        assert!(matches!(
            parse_balance("not json"),
            Err(QuotaError::Parse(_))
        ));
    }
}
