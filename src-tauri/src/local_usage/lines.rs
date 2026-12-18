//! 日志行归类与计数口径（健康页「未识别日志」的数据源）。
//!
//! 一行日志落进且只落进一个类别：
//! - **用量事件**：解析成功并入账（归到账号或未归属桶）；
//! - **普通非用量事件**：合法日志行，只是不承载用量（请求开始、工具调用、其它事件类型、
//!   零 token 占位、被去重挡掉前的重复写……其中「重复写」单独计 `duplicates`）；
//! - **未识别日志**：看起来该承载用量却认不出来——坏 JSON、缺时间戳、缺身份键、字段损坏。
//!   只上报类别与条数，绝不保留原文（日志里可能有密钥和对话内容）。
//!
//! 文件尾部写入中的残行不计入任何类别：`read_new_lines` 不消费它，由扫描器单独计
//! `partial_tails`，与「文件中间的坏行」严格区分。

use serde::{Deserialize, Serialize};

/// 未识别日志的错误类别（IPC 只透出类别，不透出原文）
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnrecognizedKind {
    /// 整行不是合法 JSON（文件中间的残行、并发写交错、编码损坏）
    InvalidJson,
    /// 结构认得出来，但缺可用的时间戳，无法归入任何日期
    MissingTime,
    /// 缺去重/身份键（如 Claude 的 message.id），无法安全入账
    MissingIdentity,
    /// 字段类型或形状损坏（时间不是整数、usage 不是对象等）
    Malformed,
}

impl UnrecognizedKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidJson => "invalid_json",
            Self::MissingTime => "missing_time",
            Self::MissingIdentity => "missing_identity",
            Self::Malformed => "malformed",
        }
    }
}

/// 单行解析结果
#[derive(Debug, PartialEq)]
pub(super) enum Parsed<T> {
    /// 用量事件（已通过全部校验，可入账）
    Usage(T),
    /// 普通非用量事件
    NonUsage,
    /// 未识别日志
    Unrecognized(UnrecognizedKind),
}

/// 一批新行的分类计数
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineCounts {
    /// 用量事件条数（含随后被事件身份去重挡掉的重复写，后者另计 `duplicates`）
    pub usage: u64,
    /// 普通非用量事件
    pub non_usage: u64,
    /// 未识别日志
    pub unrecognized: u64,
    /// 被事件身份去重挡掉的重复记录（Claude 同 message.id 重写、OpenCode 已计消息）
    pub duplicates: u64,
}

impl LineCounts {
    /// 累加另一批计数
    pub fn add(&mut self, other: &Self) {
        self.usage += other.usage;
        self.non_usage += other.non_usage;
        self.unrecognized += other.unrecognized;
        self.duplicates += other.duplicates;
    }
}

/// 「类别 → 条数」（序列化为稳定排序的数组，便于前端直接渲染与测试比对）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindCount {
    pub kind: String,
    pub count: u64,
}

/// 按类别累计未识别日志条数（键固定为 `UnrecognizedKind::as_str`）
pub(super) type KindCounts = std::collections::BTreeMap<String, u64>;

pub(super) fn bump_kind(map: &mut KindCounts, kind: UnrecognizedKind) {
    *map.entry(kind.as_str().to_string()).or_insert(0) += 1;
}

/// BTreeMap → 有序数组（键序即类别名序，输出确定）
pub(super) fn kind_counts(map: &KindCounts) -> Vec<KindCount> {
    map.iter()
        .map(|(kind, count)| KindCount {
            kind: kind.clone(),
            count: *count,
        })
        .collect()
}
