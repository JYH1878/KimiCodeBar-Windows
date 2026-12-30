//! 扫描状态（scan-state.json）：格式版本、文件游标表、分桶聚合与跨扫描记忆。
//! 从 local_usage.rs 抽出；读写规则不变——损坏/不存在容忍为空状态、版本不一致整体丢弃。
//!
//! 文件游标不再只是「路径 → 已读字节」。纯路径偏移会被三类真实场景破坏（回归样本见
//! regression_tests.rs）：
//! - 改名轮转（Codex 把会话文件从 sessions/ 移进 archived_sessions/）：旧路径条目被清理、
//!   新路径从 0 重读 → 同一批事件记两遍；
//! - 同名替换 / 原地重写（新文件不短于旧偏移）：按旧偏移续读 → 漏掉开头；
//! - 同一文件经两个路径进入扫描（硬链接）：记两遍。
//!
//! 现游标同时记录**文件身份**（NTFS 文件索引 + 卷序列号，取不到时退文件头指纹）、
//! **已计入前缀的内容哈希**与**锚点**（偏移前最后一段字节的哈希），续读前先验证，
//! 文件换了路径能认领回旧游标，文件换了内容则从头重读。判定实现在 tail.rs。

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize};

use super::lines::{KindCounts, LineCounts};
use super::UsageAggregator;

#[cfg(test)]
mod compact_tests;
#[cfg(test)]
mod compatibility_tests;
#[cfg(test)]
mod equivalence_tests;
mod validate;

/// scan-state.json 的格式版本：归属/聚合规则发生变化即 +1，load_state 发现不一致
/// 整体丢弃全量重扫（老用户的历史消耗按新规则重新归属）。
/// 1 = 分账号 buckets 时代（无 version 字段的隐式版本）；2 = 新增 GLM 归属路由；
/// 3 = 新增近 10 分钟 step.end 输出速率聚合（UsageAggregator 新增 step_samples）；
/// 4 = 缺 model 的 step.end 改随会话级模型记忆（kimi_models）归属——修 DeepSeek
///     模型会话的速率采样被 CLI 兜底（Kimi 优先）张冠李戴到 Kimi 桶；
/// 5 = WSL 抖动重复计账根修（四张表的 retain 清理从「全盘 disk_paths」改为
///     「按本轮已扫 root 前缀」，见 scan_full）+ 按日缓存命中率聚合
///     （by_date_cache_read / by_date_input）。存量虚高账本随版本不一致整体
///     丢弃、按现存文件全量重扫归位（拍板：立刻清净，不等 30 天自然衰减；
///     已被删除会话的历史消耗随之消失，诚实口径）；
/// 6 = ZCode（GLM）通道补缓存分量（cache_read = cacheReadTokens、input_total =
///     inputTokens，见 zcode.rs）+ tokens 口径修正（inputTokens 已含缓存读写，
///     原四项相加把缓存读/写加了第二遍、虚高约 1.9 倍）。同为升级即全量重扫：
///     已被 ZCode 轮转删除的旧日志随之出账（拍板接受，账面归真实）
/// 7 = 文件游标带身份与内容锚点（改名轮转 / 同名替换 / 同一文件多路径不再错计，
///     见 FileCursor）+ 用量事件计数（UsageAggregator.events）与行分类计数
///     （line_counts / unrecognized）。v1.12.0 及更早的账本里可能有改名轮转
///     造成的重复计数，升级即整体丢弃、按现存文件全量重扫归位（同 v5 / v6 先例）
/// 8 = 游标记录来源根（ScanState.origins）：内容认领只在同一扫描根内进行，
///     不同 home / 账号内容相同的独立日志不再跨来源共用游标而漏计。v7 及更早账本
///     可能已漏计独立来源，升级即整体丢弃、按现存日志全量重扫归位
/// 9 = Kimi 内容认领再限定同一会话，并在应用前缀比对次数上限前过滤无资格候选：
///     同 home 不同会话的相同日志各计一次，同会话真实副本不会因其他来源占满比对名额
///     而重复计入。v8 派生账本可能同时含漏计与重复计，升级即整体丢弃并重扫归位
/// 12 = ZCode SDK span replay protection persists after cross-source matching.
/// v13 rebooks ZCode rows when identity metadata arrives after their usage.
/// v14 tracks stable ZCode row IDs and preserves account history on revisions.
/// 16 imports surviving source records into the independent history database.
/// 20 replays surviving logs once to populate verified statistics fields.
/// The independent SQLite ledger, original account ownership and erasure
/// markers remain authoritative, including for logs no longer on disk.
pub(super) const STATE_VERSION: u32 = 20;

/// 日志格式（文件游标所属的解析通道）。内容认领（见 tail.rs / local_usage.rs 的
/// adopt_cursors）只在同格式之间进行：Kimi wire 与 Codex rollout 头部相同也不互认
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum LogKind {
    #[default]
    Kimi,
    Claude,
    Codex,
    ZCode,
}

/// 文件身份：文件索引 + 卷序列号（Windows `GetFileInformationByHandle` / Unix inode+dev；
/// 改名、大小写变体下不变，删除重建后改变），以及文件头内容指纹（给取不到文件索引的
/// 文件系统兜底：部分 UNC / SMB / 9P 回 0）。指纹 = 文件前 `head_len` 字节的哈希，
/// `head_len` = 建游标时的 min(4096, 文件长度)，之后追加不变——比对必须按同一
/// 长度进行，否则小文件一追加指纹就变了。
/// 三者全空 = 旧形态游标（只有偏移），按 v1.12.0 行为直接信任偏移
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct FileIdent {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_len: Option<u32>,
}

impl FileIdent {
    /// 可用于「同一文件换了路径」认领的强身份
    pub fn strong(&self) -> Option<(u64, u32)> {
        Some((self.index?, self.volume?))
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_none() && self.volume.is_none() && self.head.is_none()
    }
}

/// 单个日志文件的续读游标
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(super) struct FileCursor {
    /// 已消费字节数（停在最后一个换行之后）
    pub offset: u64,
    /// 记录偏移时的文件身份
    #[serde(skip_serializing_if = "FileIdent::is_empty")]
    pub ident: FileIdent,
    /// 已计入前缀 [0, offset) 的 FNV-1a 内容哈希（0 = 未知，仅旧形态游标）
    #[serde(skip_serializing_if = "is_zero")]
    pub prefix_hash: u64,
    /// 锚点：偏移前最后 ANCHOR_BYTES 字节的哈希（0 = 未知）
    #[serde(skip_serializing_if = "is_zero")]
    pub anchor: u64,
    #[serde(skip_serializing_if = "LogKind::is_kimi")]
    pub kind: LogKind,
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}

impl LogKind {
    fn is_kimi(&self) -> bool {
        matches!(self, Self::Kimi)
    }
}

impl Default for FileCursor {
    fn default() -> Self {
        Self::legacy(0)
    }
}

impl FileCursor {
    /// 旧形态游标：只有偏移，无身份、无内容哈希（v1.12.0 的 `路径 → 数字`）
    pub fn legacy(offset: u64) -> Self {
        Self {
            offset,
            ident: FileIdent::default(),
            prefix_hash: 0,
            anchor: 0,
            kind: LogKind::Kimi,
        }
    }

    /// 可验证：带已计入前缀的内容哈希（旧形态游标只有偏移，不可验证）
    pub fn is_verifiable(&self) -> bool {
        self.prefix_hash != 0
    }
}

// 兼容 `路径 → 数字` 的旧写法（裸偏移）；对象形态按字段读、缺省补默认
impl<'de> Deserialize<'de> for FileCursor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct CursorVisitor;

        impl<'de> serde::de::Visitor<'de> for CursorVisitor {
            type Value = FileCursor;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("文件游标对象或裸偏移数字")
            }

            fn visit_u64<E: serde::de::Error>(self, offset: u64) -> Result<FileCursor, E> {
                Ok(FileCursor::legacy(offset))
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<FileCursor, A::Error> {
                #[derive(Default, Deserialize)]
                #[serde(default)]
                struct Fields {
                    offset: u64,
                    ident: FileIdent,
                    prefix_hash: u64,
                    anchor: u64,
                    kind: LogKind,
                }
                let fields =
                    Fields::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
                Ok(FileCursor {
                    offset: fields.offset,
                    ident: fields.ident,
                    prefix_hash: fields.prefix_hash,
                    anchor: fields.anchor,
                    kind: fields.kind,
                })
            }
        }

        deserializer.deserialize_any(CursorVisitor)
    }
}

/// Codex 文件级累计快照（total_token_usage 差分基线；分量取 max 推进防快照回退）
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub(super) struct CodexTotals {
    #[serde(default)]
    pub project: Option<super::dimensions::Project>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub cached_input: Option<u64>,
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub parent_session: Option<String>,
    #[serde(default)]
    pub ordinal: u64,
    #[serde(default)]
    pub fork_start: Option<i64>,
    #[serde(default)]
    pub compacted: bool,
    #[serde(default)]
    pub output: u64,
}

impl CodexTotals {
    /// 当前值相对上次基线的正向差（负差按 0 丢弃）
    pub fn diff(&self, prev: &CodexTotals) -> u64 {
        self.input
            .saturating_sub(prev.input)
            .saturating_add(self.output.saturating_sub(prev.output))
    }

    /// 基线按分量 max 推进（限流刷新重发旧快照不让基线回退）
    pub fn merge_max(&mut self, other: &CodexTotals) {
        self.input = self.input.max(other.input);
        self.output = self.output.max(other.output);
    }
}

/// OpenCode 单库扫描状态：time_created 水位 + 已计消息 id → 其时间戳（保留期 裁剪）
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub(super) struct OpenCodeDbState {
    #[serde(default)]
    pub pending: HashMap<String, i64>,
    #[serde(default)]
    pub rowid: i64,
    #[serde(default)]
    pub sweep: i64,
    #[serde(default)]
    pub file: Option<(u64, u32)>,
    #[serde(default)]
    pub anchor: Option<String>,
    #[serde(default)]
    pub watermark_ms: i64,
    #[cfg(test)]
    #[serde(skip)]
    pub test_copies: HashMap<String, super::opencode::Copies>,
    #[serde(default)]
    pub observations: HashMap<String, super::opencode::Observation>,
    #[serde(default)]
    pub booked: HashMap<String, super::opencode::BookedMessage>,
}

/// 扫描状态（scan-state.json）：格式版本 + 文件游标 + 分桶累计聚合。
/// 损坏/不存在容忍为空状态重新全扫
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct ScanState {
    /// 格式版本（缺失按 0 = GLM 归属路由之前的旧版）：与 STATE_VERSION 不一致即整体丢弃
    #[serde(default)]
    pub version: u32,
    /// 上次完成扫描时间（epoch 秒）
    #[serde(default)]
    pub last_scan_at: Option<i64>,
    #[serde(default)]
    pub history_generation: i64,
    #[serde(skip)]
    pub history_changes: Vec<super::history::Change>,
    /// 本账本建立（上一次全量重扫）时间（epoch 秒）：健康页「统计时段」的起点
    #[serde(default)]
    pub first_scan_at: Option<i64>,
    /// 文件路径 → 续读游标（Kimi wire.jsonl + Claude/Codex/ZCode 的 jsonl 共用）
    #[serde(default)]
    pub files: HashMap<String, FileCursor>,
    /// 文件路径 → 来源根（tail::path_key 归一化的扫描根：Kimi 各 home 的 sessions 目录、
    /// Claude/Codex/ZCode 配置根、额外目录的 sessions 根）。跨重启稳定，不依赖每轮
    /// sources 下标；内容认领只允许同一来源根内的副本共用游标
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub origins: HashMap<String, String>,
    /// 分桶累计聚合：键 = 账号 id，未归属桶键为 UNASSIGNED_BUCKET
    /// （增量读取下全时间统计的来源；旧版机器级 totals 合计见 load_state 的迁移）
    pub buckets: HashMap<String, UsageAggregator>,
    /// Claude message.id → 已计入（跨文件全局去重：resume 会话文件会复制旧消息）
    #[serde(default)]
    pub claude_ids: HashMap<String, super::claude::ClaudeIdEntry>,
    /// Codex 文件路径 → 最近 turn_context 模型（增量续扫下跨批次记忆）
    #[serde(default)]
    pub codex_models: HashMap<String, String>,
    /// Codex 文件路径 → 上次 total_token_usage 累计（差分基线）
    #[serde(default)]
    pub codex_totals: HashMap<String, CodexTotals>,
    /// Kimi wire.jsonl 文件路径 → 会话最近所见模型（usage.record / 带 model 的
    /// step.end 推进；增量续扫下跨批次记忆，供缺 model 的 step.end 归属用）
    #[serde(default)]
    pub kimi_models: HashMap<String, String>,
    /// OpenCode 数据目录 → 扫描水位与已计消息 id
    #[serde(default)]
    pub oc_copies: HashMap<String, super::opencode::Copies>,
    #[serde(default)]
    pub zdb: super::zcode_db::Cursor,
    #[serde(default)]
    pub requests: HashMap<String, i64>,
    #[serde(default)]
    pub opencode: HashMap<String, OpenCodeDbState>,
    /// 行分类累计计数（自账本建立以来，跨扫描持久）
    #[serde(default)]
    pub line_counts: LineCounts,
    /// 未识别日志「类别 → 条数」累计（自账本建立以来）
    #[serde(default)]
    pub unrecognized: KindCounts,
}

/// 空状态（等价首次全扫）：带当前格式版本，save_state 落盘后下次 load 不再被判为旧版
pub(super) fn fresh_state() -> ScanState {
    ScanState {
        version: STATE_VERSION,
        ..Default::default()
    }
}

/// 读扫描状态：文件不存在/损坏 → 空状态（等价首次全扫）。
/// 旧版状态（机器级 totals 合计、无 buckets 键；或 version 与 STATE_VERSION 不一致）
/// 整体丢弃：返回空状态即「清空聚合 + 全部文件偏移归零」，本次扫描全量重读重建分桶
/// （拍板：旧合计不做任何保留；版本不一致 = 归属规则已变，历史按新规则重新归属）
pub(super) fn load_state(path: &Path) -> ScanState {
    read_state(path).unwrap_or_else(fresh_state)
}

/// Only a successfully decoded state can be reused across the extra-root
/// discovery phase. A transient failure still gets the normal main read.
pub(super) fn read_state(path: &Path) -> Option<ScanState> {
    let text = std::fs::read_to_string(path).ok()?;
    // Type-directed decoding skips unknown values. Check every token first
    // so malformed unicode, excessive nesting or overflow still invalidate
    // the entire checkpoint, including small files.
    if !validate::object(&text) {
        return None;
    }
    let state = match serde_json::from_str::<ScanState>(&text) {
        Ok(state) => state,
        Err(_) => collapsed_state(text)?,
    };
    (state.version == STATE_VERSION).then_some(state)
}

// A prior writer could repeat a field, even after an ill-typed earlier
// value. Collapse duplicates in memory with the original last-wins parser,
// then reuse the same typed decoder. No second disk read or checkpoint edit.
#[cold]
fn collapsed_state(text: String) -> Option<ScanState> {
    let object = serde_json::from_str::<serde_json::Value>(&text).ok()?;
    object.get("buckets")?;
    let mut bytes = text.into_bytes();
    bytes.clear();
    serde_json::to_writer(&mut bytes, &object).ok()?;
    drop(object);
    serde_json::from_str(std::str::from_utf8(&bytes).ok()?).ok()
}

/// Preserve the readable `"version": 20` header of the existing checkpoints.
/// The first member is ScanState::version. Stream all other values compactly.
struct CheckpointFormat {
    first: bool,
}

impl serde_json::ser::Formatter for CheckpointFormat {
    fn begin_object_value<W: ?Sized + std::io::Write>(
        &mut self,
        writer: &mut W,
    ) -> std::io::Result<()> {
        writer.write_all(if std::mem::take(&mut self.first) {
            b": "
        } else {
            b":"
        })
    }
}

/// 原子写 scan-state.json（临时文件 + rename，替换失败保留旧状态）
pub(super) fn save_state(path: &Path, state: &ScanState) -> Result<(), String> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| format!("创建配置目录失败: {e}"))?;
    // 每轮仍需推进时间覆盖。省去游标表的缩进和换行，保留完整 v20 检查点。
    let mut json = Vec::with_capacity(128);
    state
        .serialize(&mut serde_json::Serializer::with_formatter(
            &mut json,
            CheckpointFormat { first: true },
        ))
        .map_err(|e| format!("序列化失败: {e}"))?;
    let tmp_path = dir.join("scan-state.json.tmp");
    std::fs::write(&tmp_path, json).map_err(|e| format!("写入临时文件失败: {e}"))?;
    std::fs::rename(&tmp_path, path).map_err(|e| format!("重命名临时文件失败: {e}"))
}
