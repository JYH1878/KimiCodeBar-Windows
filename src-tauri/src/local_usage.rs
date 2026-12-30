//! 本地 Token 消耗统计：增量扫描 Kimi Code 会话的 wire.jsonl 用量事件，
//! 聚合为今日/昨日/最近 7 天/分模型累计（语义移植自 macOS 版 KimiLocalUsage.swift）。
//!
//! 数据源：枚举全部 CLI home（默认 `{userprofile}/.kimi-code` + glob `.kimi-code-*`，
//! 见 cli_homes；另含 WSL 侧 home——发行版名单读注册表 Lxss 键，经 `\\wsl.localhost`
//! 枚举各发行版 home/ 下用户目录与 root/ 的 .kimi-code，见 wsl_homes；再加设置里
//! 手填的远程额外目录 extra_scan_dirs，UNC/Samba 路径，只认 Kimi Code，见 scan_fresh），
//! 递归遍历各 home 的 `sessions/**/wire.jsonl`，逐行 JSON，
//! 只认 `{"type":"usage.record",...}` 事件，实测样例：
//! `{"type":"usage.record","model":"kimi-code/k3","usage":{"inputOther":11592,"output":504,"inputCacheRead":11264,"inputCacheCreation":0},"usageScope":"turn","time":1784973672311}`
//! （time 为 epoch 毫秒；tokens = inputOther + output + inputCacheRead + inputCacheCreation；
//! usageScope 实测恒为 "turn"，不作过滤）
//!
//! 另认嵌套的 `{"type":"context.append_loop_event","event":{"type":"step.end",...,
//! "usage":{...与 usage.record 同形...},"llmStreamDurationMs":2000},"time":...}` 行
//! （实测样例见 parse_step_end_line）：只取 output 与流式时长存为窗口内采样，
//! 聚合「近 10 分钟输出速率 tok/s」（滑动窗口，每次扫描按扫描时刻裁剪；
//! 不进 by_date/by_model 逐日累计，活跃判定 last_event_at 语义也不变）。
//! step.end 的 model 实测常缺：归属链 = 自带 model → 会话最近所见模型
//! （usage.record / 带 model 的 step.end 推进，随 scan-state 的 kimi_models
//! 跨批次记忆）→ CLI 级兜底（attribute_cli）；v1.10.0 直接退兜底会把
//! DeepSeek 模型会话的速率采样张冠李戴到 Kimi 桶（CLI 兜底 Kimi 优先）
//!
//! `__secondary__` 哨兵：开启 Kimi Code 的 secondary_model 实验后，子 agent 的用量事件
//! model 落为字面量 `"__secondary__"`（实测：
//! `{"type":"usage.record","model":"__secondary__","usage":{"inputOther":9322,"output":132,...},...}`）。
//! 出统计视图后把该桶并入真实模型（resolve_secondary_model + fold_secondary_model）：
//! 环境变量 KIMI_SECONDARY_MODEL（非空）优先，其次 `~/.kimi-code/config.toml` 的
//! `[secondary_model].model`；折叠只在展示层做、不落盘——scan-state.json 保留原始哨兵桶，
//! 用户改配 secondary 后下次扫描自动按新映射显示；两处都解析不到时保留原样展示。
//!
//! 增量扫描：`{config_dir}/scan-state.json` 记录每个文件的续读游标与分账号累计聚合，
//! 每次只读各文件游标之后的新字节；游标带文件身份与内容锚点（改名轮转、同名替换、
//! 同一文件多路径都不错计，规则见 state.rs / tail.rs）。状态全量原子写
//! （临时文件 + rename，与 storage.rs 同款）。
//! 扫描节流：进程内缓存结果（ScanView），距上次扫描 < 180 秒直接返回缓存；
//! 整轮扫描单航班（并发调用排队，不会两轮同时读盘）。
//!
//! 分账号归属：每次增量扫描按 home 各快照一次 CLI 凭证（snapshot_attribution(home)），
//! 该 home 的新事件按自己 home 的快照归入对应桶
//! （键 = 账号 id；比对全不中的进 "unassigned" 未归属桶）：
//! - 模型路由：先查该 home config.toml 的 [models] 表拿 provider（含 "kimi" → Kimi 路由，
//!   覆盖 "managed:kimi-code"；"deepseek" 开头 → DeepSeek；其余 provider 下模型名小写
//!   含 "glm" → GLM 路由；dashscope 等第三方 → 未归属）；
//!   查不到按前缀兜底——deepseek 开头 → DeepSeek、glm 开头 → GLM，其余 → Kimi；
//! - Kimi 路由：该 home 的 kimi api_key 与各 Kimi 账号登记的任一 key（主 key 或
//!   任一额外 key，见 creds.rs 的 api_key_extra 槽位）精确相等 → 归该账号；
//!   否则解该 home OAuth access_token（JWT）的 user_id（缺失退 sub）与各账号 OAuth token 的
//!   user_id 比对，相等 → 归该账号；都不中 → 未归属；
//! - DeepSeek 路由：CLI 的 deepseek api_key 与各 DeepSeek 账号登记的任一 key
//!   （主 key 或任一额外 key）精确相等 → 归该账号，否则未归属；
//! - GLM 路由：该 home config.toml [providers] 全部段里凡 api_key 与某 GLM 账号
//!   （Account::is_glm()）主 key 或任一额外 key 精确相等的 key 集合（段名不限、
//!   反向提取；managed:kimi-code / deepseek 两段维持原通道），任一把命中该账号
//!   → 归该账号，否则未归属；GLM 账号与 Kimi 账号同列在 kimi_accounts 里不拆；
//! - 归属判定时机 = 扫描时快照：扫描 ≤3 分钟一轮，换号存在对应误差窗（拍板接受，
//!   不保证逐条精确）；JWT 只解 payload 不验签、不联网；
//! - CLI 与各账号的 key / user_id 只在内存比对，绝不落盘进 scan-state.json。
//!
//! 与 macOS 原版的已知差异（原版仓库不在本机，按钉死的契约语义实现）：
//! - daily 固定输出最近 7 个自然日（无消耗的日子补 0），保证前端折线图逐日连续；
//! - 按日×模型的累计聚合随游标一起持久化在 scan-state.json：
//!   增量读取下"今日分模型 by_model"必须靠落盘的按日×模型累计值，否则每次都得全量重读；
//!   by_model 语义为今日（与卡片主体"今日/近 7 天"一致），不是全部时间累计；
//! - 旧版状态（机器级 totals 合计、无 buckets 键）下次扫描时整体丢弃：清空聚合 +
//!   全部文件从头全量重扫（拍板：旧合计不做任何保留）；
//! - 已删账号的桶不主动清，30 天保留窗口自然衰减；
//! - 文件截断回退为整文件重读，该文件的旧贡献理论上可能重复计数一次
//!   （会话文件按 uuid 命名、只增不改，实际不会触发）；
//! - 已消失文件的游标按「本轮已扫 root 前缀」清理（见 engine::cleanup_missing）：
//!   root 整轮不可达（停止的 WSL 发行版、探活失败或超时的额外目录）≠ 文件删除，其下
//!   既有游标与模型记忆条目原样保留，恢复可见后从旧游标续扫、不重复计账；
//!   root 长期不可达时其下真被删的条目随之休眠（不占 CPU 不读盘，无害）；
//! - 缓存命中率：Kimi wire 事件（inputOther+inputCacheRead+inputCacheCreation，
//!   不含 output）与 ZCode 通道（inputTokens 已含缓存读写，见 zcode.rs）按日
//!   另记缓存读与输入总量两条映射；Claude/Codex/OpenCode 事件按 0/0 计入
//!   （不进命中率分子分母）。
//!
//! 跨 Harness 扩展（Claude Code / Codex / OpenCode / ZCode 四家本地日志，解析实现见
//! local_usage/ 子模块）：四家日志与 Kimi home 并列喂同一套分桶聚合器，事件语义
//! 不变（ts 毫秒 / model / tokens），UI 零改动。归属：按各家配置文件里的 API key
//! 与**全部账号（不分 provider）**登记的任一 key（keyring 主 key 或任一额外 key）
//! 精确相等 → 归该账号；
//! 取不到 key 或全不中进未归属桶（OAuth 形态登录设计内落此桶）。扫描状态新增
//! 键覆盖 Claude 请求分量、Codex 文件累计与 fork 阶段、OpenCode 水位与未完成消息、
//! 跨库消息 ID 和 ZCode 请求尝试。去重状态覆盖整个保留期。
//!
//! 健康信息（v1.13.0）：每轮扫描随 ScanView 产出 `health::ScanHealth`——各来源状态、
//! 行分类计数（用量 / 普通非用量 / 未识别 / 重复）、未归属汇总与统计时段。
//! 只含汇总数字、脱敏来源标签与错误类别，不含路径、密钥或日志原文。
//!
//! 模块划分：state.rs（落盘状态与游标形状）、tail.rs（文件身份与续读判定）、
//! lines.rs（行分类口径）、health.rs（健康快照形状）、isolate.rs（阻塞来源的隔离执行）、
//! engine.rs（发现 → 认领 → 续读解析 → 清理落盘的编排）、四家 harness 子模块。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};

use crate::history::HistoryPoint;

mod claude;
mod codex;
#[cfg(test)]
mod day_tests;
mod dimensions;
mod engine;
mod health;
pub mod history;
mod isolate;
mod lines;
mod opencode;
mod state;
pub mod statistics;
mod tail;
mod zcode;
pub mod zcode_attribution;
mod zcode_db;
mod zcode_pairing;

pub use health::{
    kinds, LocalSourceHealth, ScanHealth, ScanStatus, SourceState, UnassignedSummary,
};
use lines::{bump_kind, KindCounts, Parsed};
pub use lines::{KindCount, LineCounts, UnrecognizedKind};
// 以下仅供测试模块经 `use super::*` 取用（测试直接驱动状态读写与续读判定）
#[cfg(test)]
use engine::scan_full;
#[cfg(test)]
use state::{fresh_state, load_state, save_state, FileCursor, STATE_VERSION};
#[cfg(test)]
use tail::read_new_lines;

/// 扫描节流：距上次扫描小于该秒数直接返回进程内缓存结果
const THROTTLE_SECS: i64 = 180;
/// 最近 N 个自然日逐日消耗
const DAILY_DAYS: i64 = 7;
/// 按日聚合在状态文件里的保留窗口（天）；展示只用最近 7 天，多留冗余
const BY_DATE_RETENTION_DAYS: i64 = 30;
/// 分模型展示上限（今日，tokens 降序）
const TOP_MODELS: usize = 5;
/// 副模型哨兵：secondary_model 实验下子 agent 的 usage.record model 落该字面值
const SECONDARY_SENTINEL: &str = "__secondary__";
/// 跨 Harness 去重集（Claude message.id / OpenCode 消息 id）的保留窗口（毫秒）
const HARNESS_DEDUP_MS: i64 = (BY_DATE_RETENTION_DAYS + 2) * 24 * 3600 * 1000;
/// 输出速率滑动窗口：只统计扫描时刻近该窗口内的 step.end 采样
const RECENT_RATE_WINDOW_MS: i64 = 10 * 60 * 1000;
/// CSV 表头（与导出约定一致）：时间为本地 ISO（YYYY-MM-DDTHH:mm:ss）
const CSV_HEADER: &str = "time,weekly,five_hour,monthly";
/// 单个额外目录（UNC 阻塞 IO）一轮扫描的时间预算：超出即按「超时」上报，不再等待
const EXTRA_DIR_BUDGET: Duration = Duration::from_secs(5);

/// 某一天的消耗（与 src/types.ts 的 DailyUsage 一一对应）
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DailyUsage {
    /// 本地日期 YYYY-MM-DD
    pub date: String,
    pub tokens: u64,
    /// 当日缓存命中率（缓存读 / 输入总量，Kimi wire 与 ZCode 通道参与）；
    /// 当日输入总量为 0（无事件 / 纯 output / 其余 harness 事件）为 null
    pub cache_hit_rate: Option<f64>,
}

/// 某模型的累计消耗（与 src/types.ts 的 ModelUsage 一一对应）
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ModelUsage {
    pub model: String,
    pub tokens: u64,
}

/// 单账号的本地 token 消耗统计（get_local_usage 的返回，与 types.ts LocalUsageStats 一一对应）
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct LocalUsageStats {
    /// 今日总消耗
    pub today_tokens: u64,
    /// 昨日总消耗
    pub yesterday_tokens: u64,
    /// 最近 7 天逐日消耗（升序，无消耗的日子补 0）
    pub daily: Vec<DailyUsage>,
    /// 按模型累计（今日，tokens 降序 top 5）
    pub by_model: Vec<ModelUsage>,
    /// 上次扫描时间（epoch 秒），未扫过为 null
    pub last_scan_at: Option<i64>,
    /// 该账号最近一次 usage.record 事件时间（epoch 毫秒），从未扫到为 null；
    /// 机器级活跃判定位在 ScanView.machine_last_event_at
    pub last_event_at: Option<i64>,
    /// 近 10 分钟输出速率（tok/s，嵌套 step.end 采样聚合）；窗口内无有效采样为 null
    pub recent_output_tok_per_sec: Option<f64>,
    /// 今日缓存命中率（即 daily 末位那天的 cache_hit_rate，前端免翻 daily）；
    /// 今日输入总量为 0 为 null
    pub today_cache_hit_rate: Option<f64>,
    /// 这份统计的覆盖是否完整，决定 0 能不能当「实测零」显示：
    /// true = 全部本地来源都读到了，0 是实测值；false = 有来源不可达 / 超时 / 读失败，
    /// 数字只算下界；null = 还没有完成过扫描。后端每次扫描都会填写，null 只出现在
    /// 旧版本后端与「从未扫描」的占位上
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured: Option<bool>,
    /// Some usage observations have competing identities.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ambiguous_pairing: bool,
}

/// 扫描结果视图（scan 的返回）：机器级最近事件时间 + 各桶统计 + 健康快照。
/// by_account 的键 = 账号 id 或未归属桶 UNASSIGNED_BUCKET（面板只按账号 id 取，
/// 未归属数字只出现在设置页健康区）
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScanView {
    /// 全部桶（含未归属）最近 usage.record 事件时间的 max（epoch 毫秒）；
    /// 机器级语义，自适应刷新的活跃判定依据（polling.rs），与旧版机器级 last_event_at 等价
    pub machine_last_event_at: Option<i64>,
    /// 桶键（账号 id / 未归属）→ 该桶的统计视图
    pub by_account: HashMap<String, LocalUsageStats>,
    /// 上次扫描时间（epoch 秒），未扫过为 null
    pub last_scan_at: Option<i64>,
    /// 无桶账号的空统计模板：daily 补全最近 7 天零值、last_scan_at 照填（诚实零）
    pub empty: LocalUsageStats,
    /// 本轮扫描的健康快照（来源状态 / 行分类 / 未归属汇总）
    pub health: ScanHealth,
}

/// 覆盖是否完整（纯函数）：有来源没读到 → false；从未完成过扫描 → None
pub(super) fn coverage_of(state: ScanStatus) -> Option<bool> {
    match state {
        ScanStatus::Never => None,
        ScanStatus::Partial => Some(false),
        ScanStatus::Ok | ScanStatus::Empty => Some(true),
    }
}

impl ScanView {
    /// 取某账号的统计：无桶（该账号从未归属到消耗）给空统计模板（7 天零值，last_scan_at 照填）
    pub fn for_account(&self, account_id: &str) -> LocalUsageStats {
        self.by_account
            .get(account_id)
            .cloned()
            .unwrap_or_else(|| self.empty.clone())
    }

    /// 给全部分桶统计与空模板打上覆盖标记（视图组装完调用一次）
    pub(super) fn mark_coverage(&mut self) {
        let measured = coverage_of(self.health.state);
        let ambiguous = self.health.unassigned.ambiguous_pairing;
        for stats in self
            .by_account
            .values_mut()
            .chain(std::iter::once(&mut self.empty))
        {
            stats.measured = measured;
            stats.ambiguous_pairing = ambiguous;
        }
    }
}

/// 本地扫描的结果节流周期（秒）：距上次完成的扫描不足这么久，`scan` 直接返回缓存。
/// 健康页据此判定本地数据新鲜 / 陈旧
pub const SCAN_THROTTLE_SECS: i64 = THROTTLE_SECS;

/// 进程内结果缓存（节流用）：上次扫描完成时刻（epoch 秒）+ 结果
static SCAN_CACHE: Mutex<Option<(i64, ScanView)>> = Mutex::new(None);
/// 扫描单航班锁：整轮扫描串行——节流判断与全量扫描之间不再有重入窗口
/// （v1.12.0 两处调用可同时通过节流判断、各自全量读盘，先发后至的那轮还会覆盖缓存）
static SCAN_LOCK: Mutex<()> = Mutex::new(());
/// 扫描在途标志（供刷新编排判断「要不要再踢一次扫描」：在途就不再启动新任务）
static SCAN_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
/// 发布代次：每轮全量扫描递增；只有仍是最新一轮的结果才允许进缓存（迟到结果不得覆盖）
static SCAN_SEQ: AtomicU64 = AtomicU64::new(0);

fn cache_guard() -> std::sync::MutexGuard<'static, Option<(i64, ScanView)>> {
    SCAN_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 节流窗口内的缓存结果
fn cached_view<T>(now_secs: i64, select: &impl Fn(&ScanView) -> T) -> Option<T> {
    cache_guard()
        .as_ref()
        .filter(|(scanned_at, _)| now_secs - *scanned_at < THROTTLE_SECS)
        .map(|(_, view)| select(view))
}

/// 发布闸门（纯函数便于单测）：本轮序号仍是最新一轮才允许写入缓存
fn should_publish(scan_seq: u64, latest_seq: u64) -> bool {
    scan_seq == latest_seq
}

/// 测试探针：同时在跑的全量扫描数与历史峰值（证明整轮扫描单航班）
#[cfg(test)]
mod test_support {
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub(super) static FRESH_SCAN_ACTIVE: AtomicUsize = AtomicUsize::new(0);
    pub(super) static FRESH_SCAN_PEAK: AtomicUsize = AtomicUsize::new(0);

    pub(super) struct ActiveScan;

    impl ActiveScan {
        pub(super) fn enter() -> Self {
            let active = FRESH_SCAN_ACTIVE.fetch_add(1, Ordering::SeqCst) + 1;
            FRESH_SCAN_PEAK.fetch_max(active, Ordering::SeqCst);
            ActiveScan
        }
    }

    impl Drop for ActiveScan {
        fn drop(&mut self) {
            FRESH_SCAN_ACTIVE.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// 扫描一次本地用量：距上次 < 180 秒返回进程内缓存，否则增量扫描并落盘状态。
/// 整轮扫描单航班：并发调用排队，不会两轮同时读盘。永不失败：sessions 目录不存在、
/// 单文件读失败、状态写失败、凭证快照读取失败均容忍为（部分）空结果——统计是派生
/// 数据，丢了重扫即可。额外目录在独立线程、5 秒预算内完成，卡住的来源不会拖住本轮
/// （按「超时」上报，既有游标保留）。
pub fn scan() -> ScanView {
    scan_result(Clone::clone)
}

/// Take just the caller's data. Never retain a previous generation or
/// serialize, inspect credentials or touch disk with SCAN_CACHE locked.
pub fn scan_for_account(id: &str) -> LocalUsageStats {
    scan_result(|view| view.for_account(id))
}

#[derive(Clone, Copy, Default)]
pub struct ScanTimes {
    pub machine_last_event_at: Option<i64>,
    pub last_scan_at: Option<i64>,
}

fn times(view: &ScanView) -> ScanTimes {
    ScanTimes {
        machine_last_event_at: view.machine_last_event_at,
        last_scan_at: view.health.last_scan_at,
    }
}

pub fn scan_times() -> ScanTimes {
    scan_result(times)
}

pub fn latest_times() -> ScanTimes {
    cache_guard()
        .as_ref()
        .map(|(_, view)| times(view))
        .unwrap_or_default()
}

fn scan_result<T>(select: impl Fn(&ScanView) -> T) -> T {
    let now_secs = chrono::Local::now().timestamp();
    if let Some(view) = cached_view(now_secs, &select) {
        return view;
    }
    let _guard = SCAN_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // 等锁期间可能已有同轮扫描完成：再查一次缓存，不重复全量读盘
    if let Some(view) = cached_view(chrono::Local::now().timestamp(), &select) {
        return view;
    }
    let seq = SCAN_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    SCAN_IN_FLIGHT.store(true, Ordering::SeqCst);
    #[cfg(test)]
    let _active = test_support::ActiveScan::enter();
    let view = scan_fresh(chrono::Local::now().timestamp_millis(), &chrono::Local);
    let result = select(&view);
    // 代次闸门：持锁期间 seq 恒为最新；闸门是为「将来有人把扫描挪到锁外」设的防线
    if should_publish(seq, SCAN_SEQ.load(Ordering::SeqCst)) {
        // 全量重扫可能超过节流周期，等待中的请求仍应共享刚完成的结果。
        *cache_guard() = Some((chrono::Local::now().timestamp(), view));
    }
    SCAN_IN_FLIGHT.store(false, Ordering::SeqCst);
    result
}

/// Clear the local token details for a removed account and invalidate its scan view.
pub fn erase_account_history(account: &str) -> Result<(), String> {
    let _guard = SCAN_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    history::erase_account(&state_file_path(), account)
        .map_err(|_| "local_history_unavailable".to_owned())?;
    *cache_guard() = None;
    Ok(())
}

/// 最近一次完成扫描的结果（进程内，不触发新扫描）；进程启动后尚未扫过为 None
pub fn latest_view() -> Option<ScanView> {
    cache_guard().as_ref().map(|(_, view)| view.clone())
}

/// 是否有扫描在途（刷新编排据此决定要不要再踢一次：在途就不启动新任务，避免积压）
pub fn scan_in_flight() -> bool {
    SCAN_IN_FLIGHT.load(Ordering::SeqCst)
}

/// 当前健康快照（不触发扫描）：进程内有完成结果取其健康部分；尚未扫过则由落盘状态
/// 拼一份（状态 = never，带重启前的 last_scan_at 与累计数字），健康页首屏用
pub fn health() -> ScanHealth {
    let cached = cache_guard().as_ref().map(|(_, view)| view.health.clone());
    cached.unwrap_or_else(|| {
        engine::persisted_health(&state_file_path(), chrono::Local::now().date_naive())
    })
}

/// 不节流的完整扫描（scan 去掉进程内缓存的部分，测试可直接驱动）：
/// 枚举全部 CLI home → 每个 home 用自己的凭证快照 → 逐 home 增量扫描；
/// 另采集四家 harness（Claude Code / Codex / OpenCode / ZCode）的扫描输入一并扫。
/// home 枚举失败（取不到用户目录）容忍为空目标，按空结果扫描。
/// 额外目录（UNC 阻塞 IO）全部在独立线程同时启动、共用 EXTRA_DIR_BUDGET 一个截止时间
fn scan_fresh<Tz: TimeZone>(now_ms: i64, tz: &Tz) -> ScanView
where
    Tz::Offset: std::fmt::Display,
{
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    let mut sources: Vec<LocalSourceHealth> = Vec::new();
    let mut targets: Vec<(PathBuf, Attribution)> = Vec::new();

    // 本机 Kimi CLI home：该 home 的事件用该 home 的快照归属（凭证三处全在该 home 内）
    let local_homes = home
        .as_deref()
        .map(Path::new)
        .map(cli_homes)
        .unwrap_or_default();
    if local_homes.is_empty() {
        sources.push(LocalSourceHealth::new(
            kinds::KIMI_CLI,
            1,
            SourceState::NotFound,
        ));
    }
    for (idx, cli_home) in local_homes.iter().enumerate() {
        let attribution = snapshot_attribution(cli_home);
        targets.push((cli_home.join("sessions"), attribution));
        sources.push(LocalSourceHealth::new(
            kinds::KIMI_CLI,
            idx as u32 + 1,
            SourceState::Ok,
        ));
    }

    // WSL 侧 CLI home 并列进扫描目标：与本地 home 同一节流节奏，各用自己 home 的
    // 凭证快照归属（同账号自然归同桶）；WSL 未装/关机时无目标，只留一条状态
    match wsl_homes() {
        WslScan::NotFound => {
            sources.push(LocalSourceHealth::new(kinds::WSL, 1, SourceState::NotFound));
        }
        WslScan::Idle => {
            sources.push(LocalSourceHealth::new(kinds::WSL, 1, SourceState::Idle));
        }
        WslScan::Homes(homes) if homes.is_empty() => {
            sources.push(LocalSourceHealth::new(kinds::WSL, 1, SourceState::Empty));
        }
        WslScan::Homes(homes) => {
            for (idx, (wsl_home, label)) in homes.into_iter().enumerate() {
                let attribution = snapshot_attribution(&wsl_home);
                targets.push((wsl_home.join("sessions"), attribution));
                sources.push(LocalSourceHealth {
                    label,
                    ..LocalSourceHealth::new(kinds::WSL, idx as u32 + 1, SourceState::Ok)
                });
            }
        }
    }

    // 远程额外扫描目录（设置里手填的 UNC/Samba 路径，issue #57 上半）：只覆盖 Kimi Code
    // 的 sessions/**/wire.jsonl，ZCode/Claude 等 harness 目录仍只认本机、不做远程。
    // 铁规：走独立只读扫描通道，绝不并进本机 cli_homes 枚举。
    // UNC 是阻塞 IO 无超时：服务器睡眠/断网会卡住，所以每个目录在独立线程里扫，
    // 本轮最多等 EXTRA_DIR_BUDGET——卡住的目录按「超时」上报，其余来源照常出数。
    let state_path = state_file_path();
    let mut extra_results: Vec<engine::ExtraRootScan> = Vec::new();
    let mut saved = None;
    let extra_dirs = crate::storage::load_settings()
        .unwrap_or_default()
        .extra_scan_dirs;
    if extra_dirs.is_empty() {
        sources.push(LocalSourceHealth::new(
            kinds::EXTRA_DIR,
            1,
            SourceState::NotConfigured,
        ));
    } else {
        // SCAN_LOCK covers both discovery and the following ledger update.
        // Workers only get independent slices, never a reference to saved.
        saved = state::read_state(&state_path);
        // 全部目录同时启动、共用一个截止时间：10 个目录都不可达时最坏也只等
        // EXTRA_DIR_BUDGET，而不是每个各等一遍。先按设置顺序占位，结论回填
        let deadline = Instant::now() + EXTRA_DIR_BUDGET;
        let mut pending = Vec::new();
        for (idx, dir) in extra_dirs.iter().enumerate() {
            let home = PathBuf::from(dir);
            let root = tail::path_key(&home);
            let ordinal = idx as u32 + 1;
            let source_index = sources.len();
            sources.push(LocalSourceHealth::new(
                kinds::EXTRA_DIR,
                ordinal,
                // 占位即「超时」：上一轮的同目录线程还没结束时 start 不会再启动，
                // 结论仍是超时
                SourceState::Timeout,
            ));
            pending.push((
                source_index,
                isolate::start_prepared(&format!("{}:{root}", kinds::EXTRA_DIR), || {
                    let slice = saved
                        .as_ref()
                        .map(|state| engine::state_slice_under(state, &root))
                        .unwrap_or_else(state::fresh_state);
                    move || engine::scan_extra_root(&home, slice, source_index)
                }),
            ));
        }
        for (source_index, started) in pending {
            let source = &mut sources[source_index];
            match started {
                // 线程起不来：读取失败
                Err(isolate::StartError::SpawnFailed) => source.state = SourceState::ReadError,
                // 上一轮的同目录线程还没结束：保持占位的「超时」，不重复启动
                Err(isolate::StartError::AlreadyRunning) => {}
                Ok(job) => match job.wait_until(deadline) {
                    isolate::Isolated::Done(scan) => {
                        source.state = scan.state;
                        extra_results.push(scan);
                    }
                    // 到点没结果（线程仍在跑或异常退出）：本轮无结论，保持超时
                    isolate::Isolated::TimedOut => {}
                },
            }
        }
    }

    let harness = harness_input(home.as_deref());
    let mut view = engine::scan_full_with(
        &targets,
        &harness,
        extra_results,
        sources,
        (&state_path, saved),
        now_ms,
        tz,
    );
    // __secondary__ 桶并入真实副模型（展示层折叠，不落盘；解析不到保留原样）：逐桶折叠
    if let Some(target) = resolve_secondary_model() {
        for stats in view.by_account.values_mut() {
            fold_secondary_model(&mut stats.by_model, &target);
        }
    }
    view
}

/// 四家 harness 的扫描输入（根目录与账号 key 快照，测试可整体伪造绕开环境解析）：
/// - Claude / Codex 只认默认路径（CLAUDE_CONFIG_DIR / CODEX_HOME 指走的 home
///   探测不到，拍板接受）；ZCode 同只认 `{home}/.zcode`；
/// - OpenCode 候选目录存在几个扫几个（按优先级去重）；
/// - key_accounts = 全部账号（不分 provider）的 api_key 快照：harness 事件按
///   key 精确匹配归属，只在内存比对、不落盘
#[derive(Default)]
struct HarnessInput {
    claude_dir: Option<PathBuf>,
    codex_dir: Option<PathBuf>,
    zcode_dir: Option<PathBuf>,
    opencode_data_dirs: Vec<PathBuf>,
    opencode_config_dirs: Vec<PathBuf>,
    /// (api_key, 账号 id)
    key_accounts: Vec<(String, String)>,
    zcode_bindings: Vec<(String, String, i64)>,
    zcode_guard: Option<String>,
}

/// 从环境解析三家 harness 的扫描输入（归属 key 的采集在扫描函数内做）
fn harness_input(home: Option<&std::ffi::OsStr>) -> HarnessInput {
    let home = home.map(Path::new);
    let mut input = HarnessInput {
        claude_dir: home.map(|h| h.join(".claude")),
        codex_dir: home.map(|h| h.join(".codex")),
        zcode_dir: home.map(|h| h.join(".zcode")),
        ..HarnessInput::default()
    };
    let mut data_dirs: Vec<PathBuf> = Vec::new();
    push_existing(
        &mut data_dirs,
        std::env::var_os("XDG_DATA_HOME").map(|p| PathBuf::from(p).join("opencode")),
    );
    if let Some(h) = home {
        push_existing(
            &mut data_dirs,
            Some(h.join(".local").join("share").join("opencode")),
        );
    }
    push_existing(
        &mut data_dirs,
        std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("opencode")),
    );
    push_existing(
        &mut data_dirs,
        std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("opencode")),
    );
    input.opencode_data_dirs = data_dirs;

    let mut config_dirs: Vec<PathBuf> = Vec::new();
    push_existing(
        &mut config_dirs,
        std::env::var_os("XDG_CONFIG_HOME").map(|p| PathBuf::from(p).join("opencode")),
    );
    if let Some(h) = home {
        push_existing(&mut config_dirs, Some(h.join(".config").join("opencode")));
    }
    push_existing(
        &mut config_dirs,
        std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("opencode")),
    );
    input.opencode_config_dirs = config_dirs;

    // 全部账号（不分 provider）的 api_key：harness 归属比对的账号侧快照。
    // 主 key 与每把额外 key 各自成一条目，命中任一即归该账号
    let settings = crate::storage::load_settings().unwrap_or_default();
    if let Some(root) = &input.zcode_dir {
        let guard = zcode_attribution::binding_guard(root);
        input.zcode_bindings = zcode_attribution::bindings(&state_file_path(), root)
            .unwrap_or_default()
            .into_iter()
            .filter(|binding| {
                binding.active && zcode_attribution::valid_account(&settings, &binding.account)
            })
            .map(|binding| (binding.channel, binding.account, binding.since_ms))
            .collect();
        if !input.zcode_bindings.is_empty() {
            if guard.is_some() && zcode_attribution::binding_guard(root) == guard {
                input.zcode_guard = guard;
            } else {
                input.zcode_bindings.clear();
            }
        }
    }
    for account in &settings.accounts {
        if let Some(key) = crate::creds::load_api_key(&account.id)
            .ok()
            .flatten()
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
        {
            input.key_accounts.push((key, account.id.clone()));
        }
        for key in crate::creds::load_api_key_extra(&account.id).unwrap_or_default() {
            let key = key.trim().to_string();
            if !key.is_empty() {
                input.key_accounts.push((key, account.id.clone()));
            }
        }
    }
    input
}

/// 候选目录去重入表：仅收存在目录（opencode.db / auth.json 的存在性后续读取时判）
fn push_existing(dirs: &mut Vec<PathBuf>, candidate: Option<PathBuf>) {
    if let Some(path) = candidate {
        if path.is_dir() && !dirs.contains(&path) {
            dirs.push(path);
        }
    }
}

/// 导出用量报告：每个账号的历史采样各写一个 CSV 到 `{config_dir}/exports/`
/// （`usage-YYYYMMDD-HHmmss-<账号名>.csv`），并把对应 history-<id>.json 原文复制到同目录；
/// 返回 exports 目录路径（reveal 由命令层负责）
pub fn export_usage_report() -> Result<PathBuf, String> {
    let config_dir = crate::storage::config_dir();
    let settings = crate::storage::load_settings().unwrap_or_default();
    let exports_dir = config_dir.join("exports");
    let now = chrono::Local::now();
    let mut any = false;
    for account in &settings.accounts {
        let points = crate::history::HistoryStore::load(&account.id).into_points();
        let history_src = config_dir.join(format!("history-{}.json", account.id));
        if points.is_empty() && !history_src.exists() {
            continue;
        }
        export_report_to(
            &exports_dir,
            &history_src,
            &points,
            now,
            Some(&account.name),
        )?;
        any = true;
    }
    if !any {
        // 无账号或全无历史：仍产出一个空 CSV（保持旧版"空历史也导出空表"的行为）
        export_report_to(
            &exports_dir,
            &config_dir.join("history.json"),
            &[],
            now,
            None,
        )?;
    }
    Ok(exports_dir)
}

// ---------------------------------------------------------------------------
// 以下为内部实现
// ---------------------------------------------------------------------------

/// 一条 usage.record 事件的解析结果
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct UsageEvent {
    /// epoch 毫秒
    ts_ms: i64,
    model: String,
    tokens: u64,
    /// 缓存读分量（缓存命中率分子；Kimi wire 与 ZCode 通道携带，其余 harness 事件恒 0）
    cache_read: u64,
    /// 输入总量（缓存命中率分母，不含 output；Kimi 为 inputOther+inputCacheRead+
    /// inputCacheCreation 之和，ZCode 即 inputTokens——已含缓存读写，见 zcode.rs）
    input_total: u64,
    #[serde(default, skip_serializing_if = "history::Identity::is_empty")]
    history: history::Identity,
}

/// usage 字段（usage.record 与嵌套 step.end 的 usage 同形）：camelCase 原文映射
#[derive(Default, Deserialize)]
struct UsageFields {
    #[serde(rename = "inputOther", default)]
    input_other: u64,
    #[serde(default)]
    output: u64,
    #[serde(rename = "inputCacheRead", default)]
    input_cache_read: u64,
    #[serde(rename = "inputCacheCreation", default)]
    input_cache_creation: u64,
}

impl UsageFields {
    /// Separate cache counters on the wire, inclusive input for the tray.
    fn input_total(&self) -> Option<u64> {
        self.input_other
            .checked_add(self.input_cache_read)?
            .checked_add(self.input_cache_creation)
    }
}

/// 一批新行的分类计数（harness 子模块回传编排层）
#[derive(Debug, Default, Clone)]
pub(super) struct HarnessCounts {
    pub lines: LineCounts,
    /// 未识别日志「类别 → 条数」
    pub unrecognized: KindCounts,
}

impl HarnessCounts {
    /// 记一条未识别日志
    pub fn unrecognized(&mut self, kind: UnrecognizedKind) {
        self.lines.unrecognized += 1;
        bump_kind(&mut self.unrecognized, kind);
    }
}

/// Kimi wire 行里承载用量的两种事件
enum KimiUsage {
    /// usage.record：入账
    Record(Box<UsageEvent>),
    /// 嵌套 step.end：只进近 10 分钟速率采样
    Step(StepEndEvent),
}

/// 由已解析的 JSON 取 usage.record（`type` 已由调用方判定）：
/// 缺 time → 未识别（缺时间：无法定位日期）；字段类型损坏 → 未识别；
/// 缺 model 计 "unknown" 桶（token 是真实烧掉的，不该因缺标签丢弃）；usage 字段缺失按 0 计
fn usage_event_from_value(value: serde_json::Value) -> Result<UsageEvent, UnrecognizedKind> {
    #[derive(Deserialize)]
    struct WireLine {
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        usage: Option<UsageFields>,
        #[serde(default)]
        time: Option<i64>,
    }
    let fields = &value["usage"];
    let output = fields["output"].as_u64();
    let cache = fields["inputCacheRead"].as_u64();
    let raw_input = fields["inputOther"].as_u64();
    let cache_write = fields["inputCacheCreation"].as_u64();
    let all_inputs = raw_input.is_some() && cache.is_some() && cache_write.is_some();
    let details = history::Details {
        raw_input,
        cache_write,
        complete: all_inputs && output.is_some(),
        project: value["cwd"]
            .as_str()
            .and_then(dimensions::Project::directory),
        agent: value["agentId"]
            .as_str()
            .and_then(|id| dimensions::agent_id("kimi", id)),
        ..Default::default()
    };
    let line: WireLine = serde_json::from_value(value).map_err(|_| UnrecognizedKind::Malformed)?;
    // 无法定位日期的事件没有统计价值（真实数据 time 恒存在）
    let ts_ms = line.time.ok_or(UnrecognizedKind::MissingTime)?;
    let usage = line.usage.unwrap_or_default();
    let input_total = usage.input_total().ok_or(UnrecognizedKind::Malformed)?;
    Ok(UsageEvent {
        ts_ms,
        model: line.model.unwrap_or_else(|| "unknown".to_string()),
        tokens: input_total
            .checked_add(usage.output)
            .ok_or(UnrecognizedKind::Malformed)?,
        cache_read: usage.input_cache_read,
        input_total,
        history: history::Identity {
            input: all_inputs.then_some(input_total),
            output,
            cache,
            details: Some(Box::new(details)),
            ..Default::default()
        },
    })
}

/// 解析单行 wire.jsonl：合法 usage.record 返回事件；其他类型 / 坏 JSON / 缺 time 返回 None。
/// 缺 model 计入 "unknown" 桶（token 是真实烧掉的，不该因缺标签丢弃）；
/// usage 字段缺失按 0 计。纯函数（测试专用入口，生产走 classify_kimi_line）。
#[cfg(test)]
fn parse_usage_line(line: &str) -> Option<UsageEvent> {
    let value = serde_json::from_str::<serde_json::Value>(line).ok()?;
    if value.get("type").and_then(|kind| kind.as_str()) != Some("usage.record") {
        return None;
    }
    usage_event_from_value(value).ok()
}

/// 一条嵌套 step.end 事件的解析结果（输出速率的原料）
#[derive(Debug, PartialEq)]
struct StepEndEvent {
    /// epoch 毫秒（行顶层 time）
    ts_ms: i64,
    /// 嵌套事件可带 model（实测常缺）：带则走模型路由归属；缺则跟随会话最近
    /// 所见模型（扫描循环的 session_model），仍无才退 CLI 级兜底归属
    model: Option<String>,
    output_tokens: u64,
    /// 流式时长（毫秒；解析层已滤 0）
    duration_ms: u64,
}

/// 解析单行 wire.jsonl 里的嵌套 step.end（context.append_loop_event 行 event 键内）：
/// 实测样例 `{"type":"context.append_loop_event","event":{"type":"step.end","turnId":"0",
/// "step":1,"finishReason":"tool_use","usage":{"inputOther":100,"output":10,
/// "inputCacheRead":0,"inputCacheCreation":0},"llmStreamDurationMs":2000},"time":1786600148000}`。
/// llmStreamDurationMs 为 0/缺失的丢弃（速率分母防除零）；usage 缺失按 0 计。
/// 纯函数（测试专用入口，生产走 classify_kimi_line）。
#[cfg(test)]
fn parse_step_end_line(line: &str) -> Option<StepEndEvent> {
    let value = serde_json::from_str::<serde_json::Value>(line).ok()?;
    if value.get("type").and_then(|kind| kind.as_str()) != Some("context.append_loop_event") {
        return None;
    }
    step_end_from_value(value)
}

/// 由已解析的 JSON 取嵌套 step.end（`type` 已由调用方判定）。
/// 窗口时间取行顶层 time（实测在此层）；个别形态带在嵌套事件里时兜底
fn step_end_from_value(value: serde_json::Value) -> Option<StepEndEvent> {
    #[derive(Deserialize)]
    struct WireLine {
        #[serde(default)]
        time: Option<i64>,
        #[serde(default)]
        event: Option<LoopEvent>,
    }

    #[derive(Deserialize)]
    struct LoopEvent {
        #[serde(rename = "type")]
        kind: String,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        time: Option<i64>,
        #[serde(default)]
        usage: Option<UsageFields>,
        #[serde(rename = "llmStreamDurationMs", default)]
        duration_ms: u64,
    }

    let line: WireLine = serde_json::from_value(value).ok()?;
    let event = line.event?;
    if event.kind != "step.end" {
        return None;
    }
    let ts_ms = line.time.or(event.time)?;
    if event.duration_ms == 0 {
        return None;
    }
    Some(StepEndEvent {
        ts_ms,
        model: event.model,
        output_tokens: event.usage.map_or(0, |u| u.output),
        duration_ms: event.duration_ms,
    })
}

/// 单行归类（每行只做一次 JSON 解析）：usage.record / 嵌套 step.end 是用量事件；
/// 其余合法行是普通非用量事件；坏 JSON 是未识别日志
fn classify_kimi_line(line: &str) -> Parsed<KimiUsage> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
        return Parsed::Unrecognized(UnrecognizedKind::InvalidJson);
    };
    match value.get("type").and_then(|kind| kind.as_str()) {
        Some("usage.record") => match usage_event_from_value(value) {
            Ok(event) => Parsed::Usage(KimiUsage::Record(Box::new(event))),
            Err(kind) => Parsed::Unrecognized(kind),
        },
        Some("context.append_loop_event") => match step_end_from_value(value) {
            Some(step) => Parsed::Usage(KimiUsage::Step(step)),
            // 零时长 / 缺时间的 step.end：认得出来但不承载可用采样，按普通事件计
            None => Parsed::NonUsage,
        },
        _ => Parsed::NonUsage,
    }
}

/// epoch 毫秒 → 指定时区的本地日期键 YYYY-MM-DD；时间戳溢出为 None
fn date_key<Tz: TimeZone>(ts_ms: i64, tz: &Tz) -> Option<String>
where
    Tz::Offset: std::fmt::Display,
{
    let dt = tz.timestamp_millis_opt(ts_ms).single()?;
    Some(dt.format("%Y-%m-%d").to_string())
}

/// step.end 采样（近 10 分钟输出速率的原料，随聚合器落盘、每次扫描按窗口裁剪）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct StepSample {
    /// epoch 毫秒
    ts_ms: i64,
    /// 该步 output tokens
    output: u64,
    /// 流式时长（毫秒，恒 > 0：解析层已滤 0）
    duration_ms: u64,
}

/// 按日累计聚合器：扫描产出的事件逐条喂入，最后按"今天"出统计视图。
/// 聚合结果随扫描状态一起落盘（增量读取下今日分模型 by_model 的前提）。
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct UsageAggregator {
    /// 本地日期（YYYY-MM-DD）→ 累计 tokens
    #[serde(default)]
    by_date: HashMap<String, u64>,
    /// 本地日期（YYYY-MM-DD）→ 模型 → 该日累计 tokens（今日分模型占比的来源）
    #[serde(default)]
    by_date_model: HashMap<String, HashMap<String, u64>>,
    /// 见过的最近一条 usage.record 事件时间（epoch 毫秒，单调取 max）；
    /// 不受按日窗口裁剪影响，自适应刷新靠它判"近 10 分钟有无新消耗"
    #[serde(default)]
    last_event_at: Option<i64>,
    /// 本地日期（YYYY-MM-DD）→ 缓存读 tokens（缓存命中率分子；Kimi wire 与
    /// ZCode 通道携带分量，其余 harness 事件恒加 0）
    #[serde(default)]
    by_date_cache_read: HashMap<String, u64>,
    /// 本地日期（YYYY-MM-DD）→ 输入总量 tokens（缓存命中率分母，不含 output）
    #[serde(default)]
    by_date_input: HashMap<String, u64>,
    /// 近 10 分钟滑动窗口内的 step.end 采样（输出速率原料；每次扫描裁剪防膨胀）
    #[serde(default)]
    step_samples: Vec<StepSample>,
    /// 账本建立以来入账的用量事件条数（健康页「未归属记录」的口径）
    #[serde(default)]
    events: u64,
}

impl UsageAggregator {
    /// 喂入一条事件：按本地日期与按日×模型分别累计。
    /// 日期键取不出（时间戳溢出）时丢弃该事件（与解析层缺 time 同策略）
    fn add<Tz: TimeZone>(&mut self, event: &UsageEvent, tz: &Tz)
    where
        Tz::Offset: std::fmt::Display,
    {
        // 活跃判定时钟与日期分桶无关：时间戳合法即更新 max（溢出值比较无害）
        self.last_event_at = Some(
            self.last_event_at
                .map_or(event.ts_ms, |old| old.max(event.ts_ms)),
        );
        self.events += 1;
        if let Some(date) = date_key(event.ts_ms, tz) {
            // Only a new day or a new model needs an owned key. Retain
            // measured zeros on first observation just like any other value.
            fn add_to(map: &mut HashMap<String, u64>, key: &str, amount: u64) {
                match map.get_mut(key) {
                    Some(total) => *total += amount,
                    None => {
                        map.insert(key.to_owned(), amount);
                    }
                }
            }
            add_to(&mut self.by_date, &date, event.tokens);
            // 命中率分子分母：Kimi/ZCode 携带真实分量，Claude/Codex/OpenCode
            // 为 0/0 不影响比率（全 0/0 日分母为 0 → None）
            add_to(&mut self.by_date_cache_read, &date, event.cache_read);
            add_to(&mut self.by_date_input, &date, event.input_total);
            let models = self.by_date_model.entry(date).or_default();
            add_to(models, &event.model, event.tokens);
        }
    }

    /// 喂入一条 step.end 采样（零时长已在解析层滤除，不进 here）
    fn add_step(&mut self, sample: StepSample) {
        self.step_samples.push(sample);
    }

    /// 裁剪 10 分钟窗口外的采样（滑动窗口：每次扫描以当前时刻为锚，控制状态体积）
    fn prune_steps(&mut self, now_ms: i64) {
        let cutoff = now_ms.saturating_sub(RECENT_RATE_WINDOW_MS);
        self.step_samples.retain(|s| s.ts_ms >= cutoff);
    }

    /// 近 10 分钟输出速率（tok/s）：窗口内采样 output 总和 ÷ duration 总和 × 1000。
    /// 窗口内无有效采样（零时长事件解析层即丢弃）或总时长为 0 → None
    fn recent_output_rate(&self, now_ms: i64) -> Option<f64> {
        let cutoff = now_ms.saturating_sub(RECENT_RATE_WINDOW_MS);
        let (tokens, duration) = self
            .step_samples
            .iter()
            .filter(|s| s.ts_ms >= cutoff)
            .fold((0u64, 0u64), |(t, d), s| (t + s.output, d + s.duration_ms));
        if duration == 0 {
            return None;
        }
        Some(tokens as f64 / duration as f64 * 1000.0)
    }

    /// 丢弃 30 天前的按日聚合（四条映射同一窗口），控制状态文件体积
    fn prune(&mut self, today: NaiveDate) {
        let cutoff = (today - chrono::Duration::days(BY_DATE_RETENTION_DAYS))
            .format("%Y-%m-%d")
            .to_string();
        // 日期键零填充定长，字符串序即日期序
        self.by_date.retain(|date, _| date >= &cutoff);
        self.by_date_model.retain(|date, _| date >= &cutoff);
        self.by_date_cache_read.retain(|date, _| date >= &cutoff);
        self.by_date_input.retain(|date, _| date >= &cutoff);
    }

    /// 由累计聚合出统计视图：today 为本地今天；now_ms 为扫描时刻（输出速率窗口锚点）；
    /// daily 为最近 7 个自然日（升序、缺日补 0）；by_model 为今日分模型降序 top 5
    fn finish(&self, today: NaiveDate, last_scan_at: Option<i64>, now_ms: i64) -> LocalUsageStats {
        // Each calendar label is both the display value and the lookup key.
        let daily: Vec<_> = (0..DAILY_DAYS)
            .rev()
            .map(|i| {
                use std::fmt::Write;
                let mut date = String::with_capacity(10);
                write!(date, "{}", today - chrono::Duration::days(i)).unwrap();
                let input = self.by_date_input.get(&date).copied().unwrap_or(0);
                DailyUsage {
                    tokens: self.by_date.get(&date).copied().unwrap_or(0),
                    cache_hit_rate: (input != 0).then(|| {
                        self.by_date_cache_read.get(&date).copied().unwrap_or(0) as f64
                            / input as f64
                    }),
                    date,
                }
            })
            .collect();
        let current = &daily[daily.len() - 1];
        // A same-generation scan cache may predate today's label checks.
        // Merge unsafe spellings before the top-five cutoff, without changing
        // any cursor or re-reading the ledger in the tray.
        let mut totals = HashMap::<&str, u64>::new();
        if let Some(models) = self.by_date_model.get(&current.date) {
            for (name, &tokens) in models {
                let total = totals.entry(history::safe_model(name)).or_default();
                let Some(sum) = total.checked_add(tokens) else {
                    tracing::warn!("Cached usage model breakdown exceeds the counter range");
                    totals.clear();
                    break;
                };
                *total = sum;
            }
        }
        // The published view may live for many polling cycles. Keep a
        // bounded ranking instead of retaining slots for every seen model.
        let mut by_model = Vec::<ModelUsage>::with_capacity(TOP_MODELS.min(totals.len()));
        for (model, tokens) in totals {
            let pos = by_model.partition_point(|m| {
                m.tokens > tokens || (m.tokens == tokens && m.model.as_str() < model)
            });
            if pos < TOP_MODELS {
                if by_model.len() == TOP_MODELS {
                    by_model.pop();
                }
                by_model.insert(
                    pos,
                    ModelUsage {
                        model: model.to_owned(),
                        tokens,
                    },
                );
            }
        }
        LocalUsageStats {
            today_tokens: current.tokens,
            yesterday_tokens: daily[daily.len() - 2].tokens,
            today_cache_hit_rate: current.cache_hit_rate,
            daily,
            by_model,
            last_scan_at,
            last_event_at: self.last_event_at,
            recent_output_tok_per_sec: self.recent_output_rate(now_ms),
            // 视图组装完由 ScanView::mark_coverage 统一填写
            measured: None,
            ambiguous_pairing: false,
        }
    }
}

/// 把 by_model 里的 __secondary__ 桶并入 target 桶（tokens 相加；target 不在榜则顶替进来）。
/// 合并后按 finish 同款规则重排（tokens 降序、并列按名升序）并重截 top 5
fn fold_secondary_model(by_model: &mut Vec<ModelUsage>, target: &str) {
    let Some(idx) = by_model.iter().position(|m| m.model == SECONDARY_SENTINEL) else {
        return;
    };
    let target = history::safe_model(target);
    let secondary = by_model.remove(idx);
    match by_model.iter_mut().find(|m| m.model == target) {
        Some(m) => m.tokens += secondary.tokens,
        None => by_model.push(ModelUsage {
            model: target.to_string(),
            tokens: secondary.tokens,
        }),
    }
    by_model.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.model.cmp(&b.model)));
    by_model.truncate(TOP_MODELS);
}

// ---------------------------------------------------------------------------
// 分账号归属（纯函数 + 凭证快照入参化，可直接单测；快照实现见 snapshot_attribution）
// ---------------------------------------------------------------------------

/// 未归属桶的键：凭证比对全不中 / 第三方路由的事件进此桶；面板不展示，
/// 汇总数字只出现在设置页健康区
const UNASSIGNED_BUCKET: &str = "unassigned";

/// 归属路由（模型 → 哪条凭证比对通道）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    Kimi,
    DeepSeek,
    /// GLM 模型（[models] 表命中且 provider 无 kimi/deepseek 标记、模型名小写含 "glm"；
    /// 或查不到表时前缀兜底 glm 开头）：走 config.toml [providers] 各段的 GLM key 反向比对
    Glm,
    /// 第三方 provider（dashscope 等）：直接未归属，不比凭证
    Unassigned,
}

/// CLI 侧凭证快照（每次增量扫描开头读一次，本批新事件统一按它归属）。
/// 只在内存参与比对，绝不落盘进 scan-state.json
#[derive(Debug, Default, Clone, PartialEq)]
struct CliCredentials {
    /// config.toml [providers."managed:kimi-code"] 的 api_key（空白按未配置）
    kimi_api_key: Option<String>,
    /// credentials/kimi-code.json 的 access_token（JWT）解出的 user_id（缺失退 sub；过期也能解）
    kimi_user_id: Option<String>,
    /// config.toml [providers.deepseek] 的 api_key（空白按未配置）
    deepseek_api_key: Option<String>,
    /// config.toml [providers] 全部段里与某 GLM 账号（is_glm()）主 key 或任一额外 key
    /// 精确相等的 api_key 集合（段名不限、反向提取；managed:kimi-code / deepseek 两段
    /// 维持各自原通道，Kimi/DeepSeek 路由不读本字段）
    glm_api_keys: Vec<String>,
}

/// 账号侧凭证快照（比对用，只在内存）
#[derive(Debug, Default, Clone, PartialEq)]
struct AccountCreds {
    /// creds::load_api_key（空白按未配置）
    api_key: Option<String>,
    /// OAuth access_token（JWT）解出的 user_id（仅 Kimi 账号有意义）
    user_id: Option<String>,
    /// creds::load_api_key_extra（额外 key，与主 key 同权参与归属；只在内存比对）
    extra_api_keys: Vec<String>,
}

/// 一次扫描的归属上下文：CLI 凭证快照 + 各账号凭证快照 + 模型路由表。
#[derive(Debug, Default, Clone)]
struct Attribution {
    cli: CliCredentials,
    /// (账号 id, 凭证)，Kimi 与 GLM 账号
    kimi_accounts: Vec<(String, AccountCreds)>,
    /// (账号 id, 凭证)，DeepSeek 账号
    deepseek_accounts: Vec<(String, AccountCreds)>,
    /// config.toml [models] 表：模型名 → provider（如 "managed:kimi-code" / "deepseek" / "dashscope"）
    model_providers: HashMap<String, String>,
}

/// JWT payload 的 user_id（缺失退 sub）：取第二段 base64url（无填充）解 JSON。
/// 不验签、不联网；任何一步失败（段数不够 / 解码失败 / 非 JSON / 字段缺失或非字符串）按 None 容忍
fn jwt_user_id(token: &str) -> Option<String> {
    use base64::Engine;
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    ["user_id", "sub"]
        .iter()
        .find_map(|key| value.get(key)?.as_str().map(str::to_string))
}

/// 模型路由：先查 [models] 表拿 provider——含 "kimi" → Kimi 路由（覆盖 "managed:kimi-code"），
/// "deepseek" 开头 → DeepSeek，其余 provider 下模型名小写含 "glm" → GLM 路由，
/// dashscope 等第三方 → 未归属；查不到按前缀兜底——deepseek 开头 → DeepSeek、
/// glm 开头 → GLM，其余 → Kimi
fn route_model(model: &str, attribution: &Attribution) -> Route {
    match attribution.model_providers.get(model) {
        Some(provider) if provider.contains("kimi") => Route::Kimi,
        Some(provider) if provider.starts_with("deepseek") => Route::DeepSeek,
        Some(_) if model.to_lowercase().contains("glm") => Route::Glm,
        Some(_) => Route::Unassigned,
        None if model.starts_with("deepseek") => Route::DeepSeek,
        None if model.to_lowercase().starts_with("glm") => Route::Glm,
        None => Route::Kimi,
    }
}

/// 该账号登记的 key 集合（主 key + 全部额外 key）是否含给定 key（精确相等）
fn account_has_key(creds: &AccountCreds, key: &str) -> bool {
    creds.api_key.as_deref() == Some(key) || creds.extra_api_keys.iter().any(|k| k == key)
}

/// 单条事件的归属桶键：按路由把 CLI 快照与各账号凭证做精确比对，全不中 → 未归属。
/// kimi 侧 api_key（主或任一额外）先比、OAuth user_id 后比（都是精确匹配，顺序无副作用）
fn attribute(model: &str, attribution: &Attribution) -> String {
    match route_model(model, attribution) {
        Route::Kimi => {
            if let Some(key) = &attribution.cli.kimi_api_key {
                if let Some((id, _)) = attribution
                    .kimi_accounts
                    .iter()
                    .find(|(_, creds)| account_has_key(creds, key))
                {
                    return id.clone();
                }
            }
            if let Some(user_id) = &attribution.cli.kimi_user_id {
                if let Some((id, _)) = attribution
                    .kimi_accounts
                    .iter()
                    .find(|(_, creds)| creds.user_id.as_deref() == Some(user_id))
                {
                    return id.clone();
                }
            }
            UNASSIGNED_BUCKET.to_string()
        }
        Route::DeepSeek => {
            if let Some(key) = &attribution.cli.deepseek_api_key {
                if let Some((id, _)) = attribution
                    .deepseek_accounts
                    .iter()
                    .find(|(_, creds)| account_has_key(creds, key))
                {
                    return id.clone();
                }
            }
            UNASSIGNED_BUCKET.to_string()
        }
        Route::Glm => {
            // GLM 账号与 Kimi 账号同列在 kimi_accounts；
            // 任一把 GLM key 命中其主/额外 key 即归该账号
            if let Some((id, _)) = attribution.cli.glm_api_keys.iter().find_map(|key| {
                attribution
                    .kimi_accounts
                    .iter()
                    .find(|(_, creds)| account_has_key(creds, key))
            }) {
                return id.clone();
            }
            UNASSIGNED_BUCKET.to_string()
        }
        Route::Unassigned => UNASSIGNED_BUCKET.to_string(),
    }
}

/// step.end 缺 model 时的 CLI 归属兜底：直接按 CLI 侧凭证通道判定——
/// 优先 Kimi 通道（api_key 比对 → OAuth user_id 比对；GLM key 也在
/// managed:kimi-code 槽位，同走此通道）；未命中再走 DeepSeek 通道兜底
/// （一个 home 双 provider 的场景）；两者都不中且快照含 GLM key 时走
/// GLM 兜底（用 "glm" 作模型名触发 Glm 路由）；全不中返回未归属桶键
fn attribute_cli(attribution: &Attribution) -> String {
    let kimi_bucket = attribute("managed:kimi-code", attribution);
    if kimi_bucket != UNASSIGNED_BUCKET {
        return kimi_bucket;
    }
    if attribution.cli.deepseek_api_key.is_some() {
        let deepseek_bucket = attribute("deepseek", attribution);
        if deepseek_bucket != UNASSIGNED_BUCKET {
            return deepseek_bucket;
        }
    }
    if !attribution.cli.glm_api_keys.is_empty() {
        let glm_bucket = attribute("glm", attribution);
        if glm_bucket != UNASSIGNED_BUCKET {
            return glm_bucket;
        }
    }
    UNASSIGNED_BUCKET.to_string()
}

/// 归属上下文快照：指定 CLI home 的凭证（该 home 的 config.toml 的 kimi/deepseek
/// api_key、[providers] 各段里命中 GLM 账号的 key 集合与 [models] 路由表、
/// credentials/kimi-code.json 的 OAuth user_id）+ 各账号凭证
/// （keyring 主 key + 额外 key / OAuth user_id，与 home 无关，逐 home 快照时每次重读）。
/// 所有读取失败（文件缺失/损坏、keyring 错误、凭证未配置）一律容忍为空——扫描永不失败；
/// 某 home 快照为空时该 home 的事件全部进未归属桶，机器级活跃判定不受影响。
fn snapshot_attribution(home: &Path) -> Attribution {
    let mut attribution = Attribution::default();
    // [providers] 全部段的 api_key（GLM 反向提取用；段名不限，见下）
    let mut provider_keys: Vec<String> = Vec::new();
    if let Ok(text) = std::fs::read_to_string(home.join("config.toml")) {
        if let Ok(doc) = text.parse::<toml::Table>() {
            let provider_key = |name: &str| {
                doc.get("providers")?
                    .get(name)?
                    .get("api_key")?
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            };
            attribution.cli.kimi_api_key = provider_key("managed:kimi-code");
            attribution.cli.deepseek_api_key = provider_key("deepseek");
            if let Some(providers) = doc.get("providers").and_then(|p| p.as_table()) {
                for def in providers.values() {
                    if let Some(key) = def
                        .get("api_key")
                        .and_then(|k| k.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        provider_keys.push(key.to_string());
                    }
                }
            }
            if let Some(models) = doc.get("models").and_then(|m| m.as_table()) {
                for (name, def) in models {
                    if let Some(provider) = def.get("provider").and_then(|p| p.as_str()) {
                        attribution
                            .model_providers
                            .insert(name.clone(), provider.to_string());
                    }
                }
            }
        }
    }
    if let Ok(text) = std::fs::read_to_string(home.join("credentials").join("kimi-code.json")) {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
            attribution.cli.kimi_user_id = json
                .get("access_token")
                .and_then(|t| t.as_str())
                .and_then(jwt_user_id);
        }
    }
    // GLM 账号的主/额外 key 集合：账号列表先加载（上一条循环），再反向匹配
    // [providers] 各段（段名不限，用户自定义）——命中即记入 glm_api_keys，
    // managed:kimi-code / deepseek 两段的 key 也在此集合，但只影响 Glm 路由
    let mut glm_account_keys: Vec<String> = Vec::new();
    for account in &crate::storage::load_settings().unwrap_or_default().accounts {
        let api_key = crate::creds::load_api_key(&account.id)
            .ok()
            .flatten()
            .map(|k| k.trim().to_string())
            .filter(|s| !s.is_empty());
        // 额外 key（trim + 滤空）：读取失败容忍为空数组，与主 key 同权参与归属
        let extra_api_keys: Vec<String> = crate::creds::load_api_key_extra(&account.id)
            .unwrap_or_default()
            .into_iter()
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
            .collect();
        if account.is_glm() {
            glm_account_keys.extend(api_key.iter().cloned());
            glm_account_keys.extend(extra_api_keys.iter().cloned());
        }
        if account.is_deepseek() {
            attribution.deepseek_accounts.push((
                account.id.clone(),
                AccountCreds {
                    api_key,
                    user_id: None,
                    extra_api_keys,
                },
            ));
        } else {
            let user_id = crate::kimi::oauth::load_credentials(&account.id)
                .ok()
                .flatten()
                .and_then(|creds| jwt_user_id(&creds.access_token));
            attribution.kimi_accounts.push((
                account.id.clone(),
                AccountCreds {
                    api_key,
                    user_id,
                    extra_api_keys,
                },
            ));
        }
    }
    // 账号列表已加载完毕：把 [providers] 各段里命中 GLM 账号任一登记的 key 记入快照
    // （去重保序；比对只认精确相等）
    for key in provider_keys {
        if glm_account_keys.contains(&key) && !attribution.cli.glm_api_keys.contains(&key) {
            attribution.cli.glm_api_keys.push(key);
        }
    }
    attribution
}

// ---------------------------------------------------------------------------
// home 发现、WSL、路径与导出
// ---------------------------------------------------------------------------

/// 解析 __secondary__ 对应的真实模型别名：环境变量 KIMI_SECONDARY_MODEL（非空）优先，
/// 其次**默认 home** `{home}/.kimi-code/config.toml` 的 `[secondary_model].model`
/// （优先级与 CLI 一致；拍板：多 home 各配不同副模型的场景不处理，只看默认 home）。
/// 两处都取不到（未开实验 / 配置缺失 / 文件损坏）为 None，哨兵桶原样展示。
/// home 规则与 cli_homes 一致（USERPROFILE → HOME）；配置里其余字段（api_key 等）
/// 只在内存中解析，不读用不落盘
fn resolve_secondary_model() -> Option<String> {
    if let Ok(value) = std::env::var("KIMI_SECONDARY_MODEL") {
        let value = value.trim();
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    let config_path = PathBuf::from(home).join(".kimi-code").join("config.toml");
    let text = std::fs::read_to_string(config_path).ok()?;
    let doc = text.parse::<toml::Table>().ok()?;
    doc.get("secondary_model")?
        .get("model")?
        .as_str()
        .map(str::to_string)
}

/// 枚举本机全部 CLI home（home 根入参化，可单测）：默认 `{root}/.kimi-code` 加
/// glob `{root}/.kimi-code-*`（KIMI_CODE_HOME 可把 CLI home 指到任意路径，托盘读不到
/// CLI 进程的环境变量，只能靠目录发现；拍板：glob 够用，不做设置页手动配目录）。
/// glob 只认横线后缀：`.kimi-code.bak` / `.kimi-code.old` 这类点号命名不匹配，
/// 防备份目录重复计数；默认 home 自身不带横线，不会被 glob 重复匹配。
/// 合法 home 判定：是目录、含 sessions/ 子目录、且含 config.toml 或 credentials/ 之一。
/// 返回顺序确定：默认 home（若合法）在前，其余按路径字典序。
fn cli_homes(home_root: &Path) -> Vec<PathBuf> {
    let mut homes = Vec::new();
    let default_home = home_root.join(".kimi-code");
    if is_valid_cli_home(&default_home) {
        homes.push(default_home);
    }
    if let Ok(entries) = std::fs::read_dir(home_root) {
        let mut extra: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(".kimi-code-"))
                    && is_valid_cli_home(path)
            })
            .collect();
        extra.sort();
        homes.extend(extra);
    }
    homes
}

/// 合法 CLI home 判定：是目录、含 sessions/ 子目录、且含 config.toml 或 credentials/ 之一
/// （缺一视为残骸/半成品目录，跳过防误扫）
fn is_valid_cli_home(dir: &Path) -> bool {
    dir.is_dir()
        && dir.join("sessions").is_dir()
        && (dir.join("config.toml").is_file() || dir.join("credentials").is_dir())
}

/// WSL 侧的扫描结论（健康页按状态区分「没装」「装了没运行」「在跑」）
enum WslScan {
    /// 没装 WSL 或没有任何已登记发行版
    NotFound,
    /// 有已登记发行版但都没在运行：本轮不扫（访问停止的发行版会拉起 VM）
    Idle,
    /// 本轮要扫的 home：路径 + 发行版名（脱敏标签）
    Homes(Vec<(PathBuf, Option<String>)>),
}

/// WSL 侧 CLI home 发现的纯函数（wsl_root 与发行版名单入参化，可单测）：
/// 对每个发行版，枚举 `<wsl_root>/<发行版>/home/` 下每个用户目录的 `.kimi-code`，
/// 外加探测 `<wsl_root>/<发行版>/root/.kimi-code`（root 用户不在 home/ 下）；
/// 合法判定与本地 home 同标准（is_valid_cli_home），结果按路径字典序排序去重。
/// 发行版目录不存在/不可读（WSL 关机、发行版已删）等一切 IO 错误容忍为空
fn wsl_homes_from(wsl_root: &Path, distros: &[String]) -> Vec<PathBuf> {
    let mut homes = Vec::new();
    for distro in distros {
        let distro_root = wsl_root.join(distro);
        if let Ok(entries) = std::fs::read_dir(distro_root.join("home")) {
            for entry in entries.flatten() {
                let candidate = entry.path().join(".kimi-code");
                if is_valid_cli_home(&candidate) {
                    homes.push(candidate);
                }
            }
        }
        let root_home = distro_root.join("root").join(".kimi-code");
        if is_valid_cli_home(&root_home) {
            homes.push(root_home);
        }
    }
    homes.sort();
    homes.dedup();
    homes
}

/// WSL 发行版名单：注册表 HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss 每个
/// 子键（一个已安装发行版一个 GUID 子键）的 DistributionName 值。
/// 背景：\\wsl.localhost 根目录无法枚举（报「UNC 路径格式应为 \\server\share」），
/// 名单只能从这里拿。任何失败（无 WSL、键缺失、读错）返回空 vec，绝不 panic
#[cfg(windows)]
fn wsl_distro_names() -> Vec<String> {
    let Ok(lxss) = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Lxss")
    else {
        return Vec::new();
    };
    lxss.enum_keys()
        .flatten()
        .filter_map(|guid| {
            lxss.open_subkey(guid)
                .and_then(|key| key.get_value::<String, _>("DistributionName"))
                .ok()
        })
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .collect()
}

/// 非 Windows 无 WSL：恒空（本工具仅发 Windows 版，桩为跨平台编译兜底）
#[cfg(not(windows))]
fn wsl_distro_names() -> Vec<String> {
    Vec::new()
}

/// 正在运行的 WSL 发行版名单：`wsl.exe -l --running -q`（只查询，不拉起任何停止的
/// 发行版——而访问停止发行版的 \\wsl.localhost\<distro> 路径会把 VM 拉起来，
/// 轮询每 5 分钟拉起一次 = 全屏游戏被踢/焦点丢失的疑似真凶）。任何失败（无 wsl.exe、
/// 非零退出）返回 None，调用方据此 fail-closed 本轮停扫（绝不冒拉起 VM 的风险）。
#[cfg(windows)]
fn wsl_running_distros() -> Option<Vec<String>> {
    use std::os::windows::process::CommandExt;
    // CREATE_NO_WINDOW：本进程是无控制台的 GUI 程序，防派生控制台窗口闪现
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("wsl.exe")
        .args(["-l", "--running", "-q"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(parse_wsl_distro_list(&out.stdout))
}

/// 非 Windows 无 WSL：恒 None（桩为跨平台编译兜底）
#[cfg(not(windows))]
fn wsl_running_distros() -> Option<Vec<String>> {
    None
}

/// 解析 `wsl -l -q` 输出（纯函数，可单测）：现代 WSL 输出 UTF-16LE（可带可不带
/// BOM，特征是近半字节为 NUL），旧版 UTF-8；按行拆分、去空白、丢空行。
fn parse_wsl_distro_list(raw: &[u8]) -> Vec<String> {
    let sample = &raw[..raw.len().min(64)];
    let nul_ratio = sample.iter().filter(|&&b| b == 0).count() as f64 / sample.len().max(1) as f64;
    let text = if raw.starts_with(&[0xFF, 0xFE]) || nul_ratio > 0.2 {
        let stripped = raw.strip_prefix(&[0xFF, 0xFE]).unwrap_or(raw);
        let units: Vec<u16> = stripped
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(raw).into_owned()
    };
    text.lines()
        .map(|l| l.trim_matches('\0').trim())
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// 已注册 ∩ 正在运行的发行版交集（纯函数，可单测）：大小写不敏感
/// （注册表名与 wsl -l 输出的大小写在不同版本间漂移过）
fn filter_running_distros(registered: Vec<String>, running: &[String]) -> Vec<String> {
    registered
        .into_iter()
        .filter(|d| running.iter().any(|r| r.eq_ignore_ascii_case(d)))
        .collect()
}

/// 路径第 2 个分量（`\\wsl.localhost\<发行版>\…` 的发行版名）；取不到为 None
fn wsl_distro_label(home: &Path) -> Option<String> {
    home.components().find_map(|component| match component {
        std::path::Component::Prefix(_) => None,
        other => Some(other.as_os_str().to_string_lossy().into_owned()),
    })
}

/// WSL 侧 CLI home 发现（薄壳）：注册表拿发行版名单 + 以 \\wsl.localhost 为根调纯函数。
/// **只扫正在运行的发行版**：访问停止发行版的 UNC 路径会把 WSL 虚拟机拉起来
/// （2026-09-08 实机确认本机 Ubuntu 常年 Stopped，每次轮询扫描 = 一次 VM 冷启动）。
/// wsl.exe 查询失败（None）时本轮停扫。环境变量 KIMICODEBAR_WSL_ROOT 可改写根
/// （测试把扫描指向伪造/不存在目录做环境隔离，生产不设），改写时跳过运行态过滤——
/// 测试根本来就不碰真实 UNC。
fn wsl_homes() -> WslScan {
    let registered = wsl_distro_names();
    if registered.is_empty() {
        return WslScan::NotFound;
    }
    let targets = match std::env::var_os("KIMICODEBAR_WSL_ROOT").map(PathBuf::from) {
        Some(root) => {
            let homes = wsl_homes_from(&root, &registered);
            return WslScan::Homes(label_wsl_homes(homes));
        }
        None => match wsl_running_distros() {
            Some(running) => filter_running_distros(registered, &running),
            // 查询失败：fail-closed，本轮不扫
            None => return WslScan::Idle,
        },
    };
    if targets.is_empty() {
        tracing::info!("WSL 发行版均未在运行，本轮跳过 WSL home 扫描（不拉起停止的 VM）");
        return WslScan::Idle;
    }
    WslScan::Homes(label_wsl_homes(wsl_homes_from(
        Path::new(r"\\wsl.localhost"),
        &targets,
    )))
}

/// 给每个 WSL home 标上发行版名（健康页的脱敏标签）
fn label_wsl_homes(homes: Vec<PathBuf>) -> Vec<(PathBuf, Option<String>)> {
    homes
        .into_iter()
        .map(|home| {
            let label = wsl_distro_label(&home);
            (home, label)
        })
        .collect()
}

/// 扫描状态路径：{config_dir}/scan-state.json（config_dir 规则与 storage.rs 一致）
fn state_file_path() -> PathBuf {
    crate::storage::config_dir().join("scan-state.json")
}

/// 导出实现（目录/时间入参化以便单测）：写 CSV + 复制历史原文，返回 exports 目录路径。
/// name_suffix 为账号名（多账号每账号一份文件，文件名带后缀区分；None = 无账号兜底）
fn export_report_to<Tz: TimeZone>(
    exports_dir: &Path,
    history_src: &Path,
    points: &[HistoryPoint],
    now: DateTime<Tz>,
    name_suffix: Option<&str>,
) -> Result<PathBuf, String>
where
    Tz::Offset: std::fmt::Display,
{
    let suffix = name_suffix
        .map(sanitize_filename)
        .filter(|s| !s.is_empty())
        .map(|s| format!("-{s}"))
        .unwrap_or_default();
    std::fs::create_dir_all(exports_dir).map_err(|e| format!("创建导出目录失败: {e}"))?;
    let csv_path = exports_dir.join(format!(
        "usage-{}{}.csv",
        now.format("%Y%m%d-%H%M%S"),
        suffix
    ));
    std::fs::write(&csv_path, build_history_csv(points, &now.timezone()))
        .map_err(|e| format!("写入 CSV 失败: {e}"))?;
    // 历史原文一并复制（排查对数用）；源不存在（从未刷新成功过）跳过
    if history_src.exists() {
        std::fs::copy(
            history_src,
            exports_dir.join(format!("history{suffix}.json")),
        )
        .map_err(|e| format!("复制历史原文失败: {e}"))?;
    }
    Ok(exports_dir.to_path_buf())
}

/// 文件名净化：去掉 Windows 文件名非法字符（/\:*?"<>|）与控制字符
fn sanitize_filename(name: &str) -> String {
    name.trim()
        .chars()
        .filter(|c| !r#"/\:*?"<>|"#.contains(*c) && !c.is_control())
        .collect()
}

/// 由采样点生成 CSV 文本（时区入参化，测试用固定偏移复现本地时间列）：
/// 表头 time,weekly,five_hour,monthly；时间为本地 ISO；None 字段为空单元格
fn build_history_csv<Tz: TimeZone>(points: &[HistoryPoint], tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let mut out = String::from(CSV_HEADER);
    for p in points {
        let time = tz
            .timestamp_opt(p.t, 0)
            .single()
            .map(|dt| dt.format("%Y-%m-%dT%H:%M:%S").to_string())
            .unwrap_or_default();
        out.push('\n');
        out.push_str(&format!(
            "{},{},{},{}",
            time,
            csv_num(p.weekly),
            csv_num(p.five_hour),
            csv_num(p.monthly)
        ));
    }
    out.push('\n');
    out
}

/// Option<f64> → CSV 单元格：None 为空串
fn csv_num(v: Option<f64>) -> String {
    v.map(|v| v.to_string()).unwrap_or_default()
}

#[cfg(test)]
mod coverage_tests;
#[cfg(test)]
mod engine_tests;
#[cfg(test)]
mod memory_tests;
#[cfg(test)]
mod regression_tests;
#[cfg(test)]
mod statistics_tests;
#[cfg(test)]
#[allow(clippy::disallowed_methods)]
mod tests;
