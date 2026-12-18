//! 本地扫描的健康信息（设置页「数据来源与健康状态」的本地部分）。
//!
//! 只含汇总数字、脱敏来源标签与错误类别：不含路径、账号密钥或日志原文。
//! 「实测零」与「不知道」严格分开：`unassigned.measured` 只在本轮扫描覆盖完整时为真，
//! 前端据此决定 0 是「确实没有」还是「有来源没读到、数字不可信」。

use serde::{Deserialize, Serialize};

use super::lines::{KindCount, LineCounts};

/// 来源标签（前端按 kind + ordinal 本地化，后端不透出路径）
pub mod kinds {
    pub const KIMI_CLI: &str = "kimi_cli";
    pub const WSL: &str = "wsl";
    pub const EXTRA_DIR: &str = "extra_dir";
    pub const CLAUDE_CODE: &str = "claude_code";
    pub const CODEX: &str = "codex";
    pub const OPENCODE: &str = "opencode";
    pub const ZCODE: &str = "zcode";
}

/// 单个来源本轮的状态
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceState {
    /// 已扫描、文件可读（可能没有新事件）
    #[default]
    Ok,
    /// 目录在但没有日志文件 / 数据库
    Empty,
    /// 该工具未安装或未使用（目录不存在）
    NotFound,
    /// 未配置（如额外目录为空）
    NotConfigured,
    /// 探活失败（路径不存在 / 不可达）
    Unreachable,
    /// 隔离扫描超出时间预算，本轮无结果
    Timeout,
    /// 读取失败（占用 / 权限 / 任务异常）
    ReadError,
    /// 多笔用量存在尚未消解的跨来源配对歧义。
    AmbiguousPairing,
    /// 已登记但本轮不扫描（WSL 发行版未运行：访问会拉起 VM）
    Idle,
}

impl SourceState {
    /// 该状态是否意味着本轮结果可能不完整
    pub fn is_degraded(self) -> bool {
        matches!(
            self,
            Self::Unreachable | Self::Timeout | Self::ReadError | Self::AmbiguousPairing
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Empty => "empty",
            Self::NotFound => "not_found",
            Self::NotConfigured => "not_configured",
            Self::Unreachable => "unreachable",
            Self::Timeout => "timeout",
            Self::ReadError => "read_error",
            Self::AmbiguousPairing => "ambiguous_pairing",
            Self::Idle => "idle",
        }
    }
}

/// 整轮扫描的状态
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanStatus {
    /// 进程内尚无完成的扫描
    #[default]
    Never,
    /// 全部来源照常扫描
    Ok,
    /// 有来源不可达 / 超时 / 读失败：数字可能偏小
    Partial,
    /// 没有任何来源有日志（未装 CLI / 首次使用）
    Empty,
}

/// 单个来源的健康快照（本轮）
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LocalSourceHealth {
    /// 来源种类（`health::kinds` 常量）
    pub kind: String,
    /// 同类序号（1 起）
    pub ordinal: u32,
    /// 附加标签（仅 WSL 发行版名；其余 None）
    pub label: Option<String>,
    pub state: SourceState,
    /// 发现的文件数
    pub files: u32,
    /// 打不开 / 读失败的文件数
    pub files_failed: u32,
    /// 结尾有写入中残行的文件数
    pub partial_tails: u32,
    /// 本轮读到的最近一条用量事件时间（epoch 毫秒）；本轮无新事件为 None
    pub last_event_at: Option<i64>,
    /// 本轮行分类
    pub lines: LineCounts,
    /// 本轮未识别日志按类别
    pub unrecognized: Vec<KindCount>,
    /// 本轮解析成功但归属不到任何账号的用量事件条数
    pub unassigned_events: u64,
}

impl LocalSourceHealth {
    pub fn new(kind: &str, ordinal: u32, state: SourceState) -> Self {
        Self {
            kind: kind.to_string(),
            ordinal,
            state,
            ..Default::default()
        }
    }
}

/// 未归属 Token 汇总
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UnassignedSummary {
    /// 今日
    pub today_tokens: u64,
    /// 最近 7 天（含今日）
    pub week_tokens: u64,
    /// 账本保留窗口（30 天）内合计
    pub retained_tokens: u64,
    /// 账本建立以来解析成功但归属不到账号的用量事件累计条数
    pub events: u64,
    /// 统计时段起点：最早一条未归属记录所在日期；从未有过为 None
    pub period_start_date: Option<String>,
    /// 统计时段终点（本地今天）
    pub period_end_date: String,
    /// 本轮扫描覆盖完整，以上数字（含 0）是实测值；false = 有来源没读到，数字不可信
    pub measured: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ambiguous_pairing: bool,
}

/// 一轮扫描的健康快照（随 ScanView 返回）
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScanHealth {
    pub state: ScanStatus,
    /// 上次完成扫描时间（epoch 秒）
    pub last_scan_at: Option<i64>,
    /// 账本建立（上一次全量重扫）时间（epoch 秒）
    pub first_scan_at: Option<i64>,
    pub sources: Vec<LocalSourceHealth>,
    /// 本轮行分类
    pub lines: LineCounts,
    /// 账本建立以来行分类累计
    pub lines_total: LineCounts,
    /// 本轮未识别日志按类别
    pub unrecognized: Vec<KindCount>,
    /// 累计未识别日志按类别
    pub unrecognized_total: Vec<KindCount>,
    pub unassigned: UnassignedSummary,
    /// 账本跟踪的文件总数
    pub files_total: u32,
}

/// 由各来源状态归纳整轮状态（纯函数）
pub(super) fn scan_state_of(sources: &[LocalSourceHealth]) -> ScanStatus {
    let degraded = sources
        .iter()
        .any(|source| source.state.is_degraded() || source.files_failed > 0);
    if degraded {
        return ScanStatus::Partial;
    }
    // 只要有一个来源照常扫到文件（或数据库）就算有覆盖
    let covered = sources.iter().any(|source| source.state == SourceState::Ok);
    if covered {
        ScanStatus::Ok
    } else {
        ScanStatus::Empty
    }
}
