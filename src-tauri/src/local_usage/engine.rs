//! 扫描编排（从 local_usage.rs 抽出）：发现 → 认领 → 续读解析 → 清理落盘。
//!
//! 一轮扫描的步骤：
//! 1. **发现**：枚举各来源的日志文件，逐个打开取文件身份与长度；
//! 2. **同一文件只进一次账**：同键重复、强身份（文件索引 + 卷）相同的路径只留第一个；
//! 3. **认领**：本轮在某路径上没有游标、但身份或已计入内容能对上某个旧游标的，
//!    把旧游标搬过来（改名 / 搬家 / 复制都不重复计）；
//! 4. **续读解析**：按身份 + 锚点 + 前缀判定起点，只读新增完整行，逐行归类入账；
//! 5. **合并额外目录**：隔离线程预算内交回的结果按同一规则去重后入账；
//! 6. **清理落盘**：只清「本轮已扫 root 前缀」内确实消失的条目，整份状态原子写。
//!
//! 额外目录的隔离线程只拿到自己 root 前缀下的状态切片，产出交回主扫描合并——
//! 线程迟到（超出预算）时结果连同切片一起丢弃，不会写进任何一轮的状态。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[cfg(test)]
mod wire_tests;

use chrono::{NaiveDate, TimeZone};

use super::claude;
use super::codex;
use super::health::{
    kinds, scan_state_of, LocalSourceHealth, ScanHealth, ScanStatus, SourceState, UnassignedSummary,
};
use super::history::{self, Change};
use super::lines::{kind_counts, KindCounts, LineCounts, Parsed};
use super::opencode;
use super::state::{load_state, save_state, FileCursor, FileIdent, LogKind, ScanState};
use super::tail;
use super::zcode;
use super::{
    attribute, attribute_cli, classify_kimi_line, Attribution, HarnessCounts, HarnessInput,
    KimiUsage, ScanView, StepSample, UsageAggregator, UsageEvent, DAILY_DAYS, HARNESS_DEDUP_MS,
    UNASSIGNED_BUCKET,
};

/// 内容认领时最多比对几个同文件头指纹的旧游标（每个要读一次前缀，设上限防 IO 失控）
const MAX_CONTENT_CANDIDATES: usize = 4;

/// 本轮发现的一个日志文件
struct Discovered {
    /// 状态键（tail::path_key）
    key: String,
    /// 磁盘路径（读取用）
    path: PathBuf,
    kind: LogKind,
    /// 文件身份（打不开时为空）
    ident: FileIdent,
    /// 文件长度（打不开时为 0）
    len: u64,
    /// 所属来源在 sources 里的下标
    source: usize,
    /// Kimi 文件对应的扫描目标下标（取归属快照用）
    attribution: Option<usize>,
    /// 跨重启稳定的来源根（tail::path_key 归一化扫描根；内容认领只在同一来源根内进行）
    source_root: String,
}

/// 枚举结果 → 发现清单：逐个打开取文件身份与长度
fn discover(
    paths: Vec<PathBuf>,
    kind: LogKind,
    source: usize,
    attribution: Option<usize>,
    source_root: String,
) -> Vec<Discovered> {
    paths
        .into_iter()
        .map(|path| {
            let (ident, len) = tail::open_ident(&path).unwrap_or_default();
            Discovered {
                key: tail::path_key(&path),
                path,
                kind,
                ident,
                len,
                source,
                attribution,
                source_root: source_root.clone(),
            }
        })
        .collect()
}

/// 同一文件只进一次账：同键重复、或强身份（文件索引 + 卷）与先前文件相同（硬链接 /
/// 大小写变体）的丢弃，只留排序后的第一个
fn dedup_same_file(discovered: &mut Vec<Discovered>) {
    let mut seen_keys: HashSet<String> = HashSet::new();
    let mut seen_strong: HashSet<(u64, u32)> = HashSet::new();
    discovered.retain(|file| {
        let strong = file.ident.strong();
        let first_by_key = seen_keys.insert(file.key.clone());
        let first_by_identity = strong.map_or(true, |identity| seen_strong.insert(identity));
        first_by_key && first_by_identity
    });
}

/// 一次游标认领：旧键 → 新键。`copy` = 原路径仍在用（复制出来的副本），旧游标保留、
/// 新路径拿一份同内容的拷贝，之后两边各自续读；否则（搬家 / 改名）整体搬走
struct CursorAdoption {
    old: String,
    new: String,
    copy: bool,
}

/// Kimi wire 路径中稳定可验证的会话身份：`<sessions>/<工作目录>/<会话>`。
/// 只接受 CLI 已知的 `<工作目录>/<会话>/agents/<agent>/wire.jsonl` 形状；其他形状没有
/// 足够依据共用内容游标。强身份认领不经过此限制，同一文件改名后仍可续读。
fn kimi_session_key(key: &str, source_root: &str) -> Option<String> {
    let relative = Path::new(key).strip_prefix(source_root).ok()?;
    let parts: Vec<_> = relative.components().collect();
    if parts.len() != 5 || parts[2].as_os_str() != "agents" || parts[4].as_os_str() != "wire.jsonl"
    {
        return None;
    }
    Some(tail::path_key(
        &Path::new(source_root)
            .join(parts[0].as_os_str())
            .join(parts[1].as_os_str()),
    ))
}

/// 改名 / 搬家 / 复制的游标认领（只读盘上文件的前缀，不改状态）。
/// 只对「本轮在该路径上没有游标」的文件做，依次试两条规则：
/// - 强身份命中：同一文件换了路径（移动 / 改名，旧路径已不在盘上）→ 旧游标连同
///   模型记忆整体搬过来；
/// - 内容命中：新文件开头与同格式旧游标的「已计入前缀」逐字节相同，且有同一来源依据；
///   Kimi 还必须有同一会话依据（同会话另一 agent 的真实副本）→ 新路径拿一份旧游标的拷贝，
///   已计过的那段不再记一遍；原路径若仍在，照常用自己的游标。
///   不同来源根或同 home 的不同会话即使内容逐字节相同也绝不认领：来源根持久化在
///   `ScanState.origins`，会话依据来自双方已归一化的日志路径，跨重启稳定。
///
/// 两条都不中 = 真是新文件，从头读。
/// 索引只取扫描前已有的游标：同一轮首扫即同时存在的两个内容相同的文件互不相认，
/// 各算一次（两条内容相同但确实各自发生的记录）
fn adopt_cursors(discovered: &[Discovered], state: &ScanState) -> Vec<CursorAdoption> {
    let present: HashSet<&str> = discovered.iter().map(|d| d.key.as_str()).collect();
    let mut by_ident: HashMap<(u64, u32), Vec<&String>> = HashMap::new();
    // 文件头指纹索引：键 = (前 head_len 字节的哈希, head_len, 格式)
    let mut by_head: HashMap<(u64, u32, LogKind), Vec<&String>> = HashMap::new();
    // 索引里出现过的指纹长度（小文件建游标时不足 HEAD_BYTES，长度各不相同）
    let mut head_lens: Vec<u32> = Vec::new();
    let mut old_keys: Vec<&String> = state
        .files
        .iter()
        .filter(|(_, cursor)| cursor.offset > 0 && cursor.prefix_hash != 0)
        .map(|(key, _)| key)
        .collect();
    // 按路径排序，保证同身份 / 同指纹多候选时认领结果确定
    old_keys.sort();
    for key in old_keys {
        let cursor = &state.files[key];
        if let Some(strong) = cursor.ident.strong() {
            by_ident.entry(strong).or_default().push(key);
        }
        if let (Some(head), Some(head_len)) = (cursor.ident.head, cursor.ident.head_len) {
            by_head
                .entry((head, head_len, cursor.kind))
                .or_default()
                .push(key);
            if !head_lens.contains(&head_len) {
                head_lens.push(head_len);
            }
        }
    }
    head_lens.sort_unstable();
    let mut taken: HashSet<String> = HashSet::new();
    let mut adoptions = Vec::new();
    for file in discovered {
        if state.files.contains_key(&file.key) {
            continue;
        }
        let mut chosen: Option<CursorAdoption> = None;
        // 1) 强身份：旧路径已不在盘上（被丢弃的重复路径同样算不在），且格式相同
        if let Some(strong) = file.ident.strong() {
            chosen = by_ident
                .get(&strong)
                .into_iter()
                .flatten()
                .find(|key| {
                    !present.contains(key.as_str())
                        && !taken.contains(key.as_str())
                        && state.files[key.as_str()].kind == file.kind
                })
                .map(|key| CursorAdoption {
                    old: (*key).clone(),
                    new: file.key.clone(),
                    copy: false,
                });
        }
        // 2) 内容：文件头指纹（按索引里出现过的各个长度算，追加过的副本也能对上）
        //    相同的同格式旧游标，逐个比对已计入前缀。拷贝不消耗原件：同一原件分叉出的
        //    多个副本可以各自认领
        if chosen.is_none() && !by_head.is_empty() {
            let session = (file.kind == LogKind::Kimi)
                .then(|| kimi_session_key(&file.key, &file.source_root))
                .flatten();
            // 长度互不相同，无需缓存
            let max_len = tail::HEAD_BYTES.min(file.len) as u32;
            let mut lens: Vec<u32> = vec![max_len];
            lens.extend(head_lens.iter().copied().filter(|len| *len < max_len));
            for len in lens {
                let Some((hash, _)) = tail::head_of(&file.path, len) else {
                    continue;
                };
                let empty: Vec<&String> = Vec::new();
                let candidates = by_head.get(&(hash, len, file.kind)).unwrap_or(&empty);
                let eligible = candidates.iter().filter(|key| {
                    let Some(origin) = state.origins.get(key.as_str()) else {
                        return false;
                    };
                    if file.source_root.is_empty() || origin != &file.source_root {
                        return false;
                    }
                    if file.kind == LogKind::Kimi
                        && (session.is_none()
                            || kimi_session_key(key, origin).as_ref() != session.as_ref())
                    {
                        return false;
                    }
                    let cursor = &state.files[key.as_str()];
                    key.as_str() != file.key && cursor.offset <= file.len
                });
                // 先去掉来源/会话不符的候选，再把有限的前缀读取名额用于真正有资格者。
                for key in eligible.take(MAX_CONTENT_CANDIDATES) {
                    let cursor = &state.files[key.as_str()];
                    if tail::prefix_hash_of(&file.path, cursor.offset) == Some(cursor.prefix_hash) {
                        chosen = Some(CursorAdoption {
                            old: key.to_string(),
                            new: file.key.clone(),
                            copy: true,
                        });
                        break;
                    }
                }
                if chosen.is_some() {
                    break;
                }
            }
        }
        if let Some(adoption) = chosen {
            if !adoption.copy {
                taken.insert(adoption.old.clone());
            }
            adoptions.push(adoption);
        }
    }
    adoptions
}

/// 把一个文件的状态条目（游标 + 各类记忆）从旧键搬到新键
fn move_cursor(state: &mut ScanState, old: &str, new: &str) {
    if let Some(cursor) = state.files.remove(old) {
        state.files.insert(new.to_string(), cursor);
    }
    if let Some(origin) = state.origins.remove(old) {
        state.origins.insert(new.to_string(), origin);
    }
    if let Some(model) = state.kimi_models.remove(old) {
        state.kimi_models.insert(new.to_string(), model);
    }
    if let Some(model) = state.codex_models.remove(old) {
        state.codex_models.insert(new.to_string(), model);
    }
    if let Some(totals) = state.codex_totals.remove(old) {
        state.codex_totals.insert(new.to_string(), totals);
    }
}

/// 落实一次认领。拷贝时把游标身份换成新文件自己的——已计入前缀刚比对过，
/// 续读不必再读一遍前缀，只需照常核对锚点
fn adopt_cursor(state: &mut ScanState, adoption: &CursorAdoption, new_ident: FileIdent) {
    if !adoption.copy {
        move_cursor(state, &adoption.old, &adoption.new);
        return;
    }
    if let Some(mut cursor) = state.files.get(&adoption.old).copied() {
        cursor.ident = new_ident;
        state.files.insert(adoption.new.clone(), cursor);
    }
    if let Some(model) = state.kimi_models.get(&adoption.old).cloned() {
        state.kimi_models.insert(adoption.new.clone(), model);
    }
    if let Some(model) = state.codex_models.get(&adoption.old).cloned() {
        state.codex_models.insert(adoption.new.clone(), model);
    }
    if let Some(totals) = state.codex_totals.get(&adoption.old).cloned() {
        state.codex_totals.insert(adoption.new.clone(), totals);
    }
}

/// 计算本轮全部认领并落实到状态
fn apply_adoptions(discovered: &[Discovered], state: &mut ScanState) {
    // Existing paths still undergo normal identity, anchor and prefix
    // checks in tail_file. Only a new path can adopt another cursor.
    if state.files.is_empty() || discovered.iter().all(|f| state.files.contains_key(&f.key)) {
        return;
    }
    let adoptions = adopt_cursors(discovered, state);
    if adoptions.is_empty() {
        return;
    }
    let by_key: HashMap<&str, &Discovered> = discovered
        .iter()
        .map(|file| (file.key.as_str(), file))
        .collect();
    for adoption in adoptions {
        let file = by_key[adoption.new.as_str()];
        adopt_cursor(state, &adoption, file.ident);
        if !file.source_root.is_empty() {
            state.origins.insert(adoption.new, file.source_root.clone());
        }
    }
}

/// 一个 Kimi wire 文件的续读 + 解析产物（事件已按快照归桶）
pub(super) struct WireFileScan {
    // A wire record already has both a stable ID and an owner. Stage
    // ledger entries directly so the first batch can move into the scan.
    usage: Vec<Change>,
    pub steps: Vec<(String, StepSample)>,
    pub cursor: FileCursor,
    /// 会话最近所见模型（本文件没有可记忆的模型时沿用入参）
    pub session_model: Option<String>,
    /// 文件尾部残行字节数（> 0 = 有写入中的残行）
    pub partial_tail: u64,
    pub counts: HarnessCounts,
}

/// 续读并解析一个 Kimi wire.jsonl：打开失败返回 None（调用方保留旧游标，下轮重试）
fn scan_wire_file(
    file: &Discovered,
    attribution: &Attribution,
    prior: Option<&FileCursor>,
    session_model_before: Option<String>,
) -> Option<WireFileScan> {
    let mut scan = WireFileScan {
        usage: Vec::new(),
        steps: Vec::new(),
        cursor: FileCursor::default(),
        session_model: session_model_before,
        partial_tail: 0,
        counts: HarnessCounts::default(),
    };
    (scan.cursor, scan.partial_tail) = tail::wire_windows(&file.path, prior, |batch| {
        collect_wire(file, attribution, batch, &mut scan);
    })?;
    Some(scan)
}

fn collect_wire(
    file: &Discovered,
    attribution: &Attribution,
    tail_read: &tail::TailRead,
    scan: &mut WireFileScan,
) {
    // An unchanged tail still went through the complete identity and
    // anchor checks. It needs neither a session key nor a project key.
    let mut lines = tail_read.lines().peekable();
    if lines.peek().is_none() {
        return;
    }
    // 会话级模型记忆（随 scan-state 落盘，增量续扫跨批次保留）：usage.record / 带 model
    // 的 step.end 推进它，供缺 model 的 step.end 跟随会话实际模型归属
    // （修 v1.10.0 直接退 CLI 兜底把 DeepSeek 会话的速率采样张冠李戴到 Kimi 桶）
    let relative = Path::new(&file.key).strip_prefix(&file.source_root).ok();
    let parts: Vec<_> = relative.into_iter().flat_map(Path::components).collect();
    let session_parts = parts
        .strip_suffix(&[std::path::Component::Normal("wire.jsonl".as_ref())])
        .filter(|parts| {
            parts.len() >= 2
                && parts[2..].chunks_exact(2).remainder().is_empty()
                && parts[2..]
                    .chunks_exact(2)
                    .all(|pair| pair[0].as_os_str() == "agents")
        });
    let session_id = |parts: &[std::path::Component<'_>]| {
        let segments: Vec<_> = parts
            .iter()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect();
        history::fingerprint(&(&file.source_root, segments))
    };
    let parent = session_parts
        .filter(|parts| parts.len() > 2)
        .map(|parts| session_id(&parts[..parts.len() - 2]));
    let mut shared = None;
    for (line, prefix) in lines {
        match classify_kimi_line(&line) {
            Parsed::Usage(KimiUsage::Record(mut event)) => {
                event.history.source = "kimi".to_owned();
                event.history.key = history::fingerprint(&(&file.key, prefix));
                event.history.copy_proof = parent
                    .as_ref()
                    .map(|id| history::fingerprint(&(id, prefix)));
                event.history.file_alias = file
                    .ident
                    .strong()
                    .map(|id| history::fingerprint(&(id, prefix)));
                scan.counts.lines.usage += 1;
                // "unknown" 是缺 model 的占位桶，不是真实模型，不做记忆
                if event.model != "unknown"
                    && scan.session_model.as_deref() != Some(event.model.as_str())
                {
                    scan.session_model = Some(event.model.clone());
                }
                let bucket = attribute(&event.model, attribution);
                // These defaults are identical for every record in this
                // file window. Never serialize the defaults to a cursor.
                let change = if let Some(parts) = session_parts {
                    let labels = shared.get_or_insert_with(|| {
                        std::sync::Arc::new(history::WireLabels {
                            session: history::fingerprint(&session_id(parts)),
                            parent: parent.as_ref().map(history::fingerprint),
                            project: super::dimensions::Project::opaque(
                                "kimi-workspace",
                                &history::fingerprint(&(
                                    &file.source_root,
                                    parts[0].as_os_str().to_string_lossy(),
                                )),
                            ),
                            agent: if parts.len() > 2 { "subagent" } else { "main" },
                        })
                    });
                    Change::Wire(bucket, *event, labels.clone())
                } else {
                    Change::Put(bucket, *event)
                };
                scan.usage.push(change);
            }
            Parsed::Usage(KimiUsage::Step(step)) => {
                if let Some(model) = &step.model {
                    scan.session_model = Some(model.clone());
                }
                // 归属链：step 自带 model → 会话最近所见模型 → CLI 级兜底
                let bucket = match step.model.as_deref().or(scan.session_model.as_deref()) {
                    Some(model) => attribute(model, attribution),
                    None => attribute_cli(attribution),
                };
                scan.steps.push((
                    bucket,
                    StepSample {
                        ts_ms: step.ts_ms,
                        output: step.output_tokens,
                        duration_ms: step.duration_ms,
                    },
                ));
                // step.end 只进速率采样，不算用量事件；按普通事件计数
                scan.counts.lines.non_usage += 1;
            }
            Parsed::NonUsage => scan.counts.lines.non_usage += 1,
            Parsed::Unrecognized(kind) => scan.counts.unrecognized(kind),
        }
    }
}

/// harness 事件的归属桶：key 与账号登记的任一 key 精确相等 → 该账号；否则未归属
fn harness_bucket(key: Option<&str>, key_accounts: &[(String, String)]) -> String {
    key.and_then(|key| {
        let mut ids = key_accounts
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, id)| id);
        ids.next()
            .filter(|first| ids.all(|other| other == *first))
            .cloned()
    })
    .unwrap_or_else(|| UNASSIGNED_BUCKET.to_string())
}

/// Traverse only known roots. Keep partial results and report failed subtrees
/// so the cleanup pass never discards a cursor hidden by an I/O error.
pub(super) fn logs(roots: &[PathBuf], wire: bool) -> (Vec<PathBuf>, bool) {
    let mut files = Vec::new();
    let mut failed = false;
    let mut stack: Vec<_> = roots.iter().map(|p| (p.clone(), 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        let entries = match std::fs::read_dir(dir) {
            Ok(v) => v,
            Err(e) if depth == 0 && e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                failed = true;
                continue;
            }
        };
        for entry in entries {
            let Ok(entry) = entry else {
                failed = true;
                continue;
            };
            let Ok(kind) = entry.file_type() else {
                failed = true;
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                if depth < 64 {
                    stack.push((path, depth + 1));
                } else {
                    failed = true;
                }
            } else if kind.is_file()
                && (if wire {
                    entry.file_name() == "wire.jsonl"
                } else {
                    path.extension().is_some_and(|s| s == "jsonl")
                })
            {
                files.push(path);
            }
        }
    }
    files.sort();
    (files, failed)
}

/// 已消失文件的条目清理：仅限「本轮已扫 root 前缀」内、本轮没出现在盘上的路径
/// （游标 + 各类记忆一起清）。root 整轮没进目标 ≠ 文件删除——停止的 WSL 发行版、
/// 探活失败/超时的额外目录，其前缀下既有条目原样保留，恢复可见后从旧游标续扫、
/// 不会全量重读重复计账（实锤过：WSL 抖动使 30 天窗口历史被整轮重计）。
/// 前缀匹配按路径分量（Path::starts_with 语义），禁止裸字符串前缀
/// （防 /tmp/x 误清 /tmp/x2）；root 与状态键同源归一（tail::path_key）。
/// 已知取舍（拍板接受）：root 长期不可达时其下真被删的文件条目休眠不清理
/// （不占 CPU 不读盘，体积可忽略）；WSL 发行版整体卸载会留死条目，同样无害。
fn cleanup_missing(
    state: &mut ScanState,
    scanned_roots: &[String],
    present: impl Fn(&str) -> bool,
) {
    let under_scanned_root = |path: &String| {
        let path = Path::new(path.as_str());
        scanned_roots
            .iter()
            .any(|root| path.starts_with(root.as_str()))
    };
    let keep = |path: &String| present(path) || !under_scanned_root(path);
    state.files.retain(|path, _| keep(path));
    state.origins.retain(|path, _| keep(path));
    state.codex_models.retain(|path, _| keep(path));
    state.codex_totals.retain(|path, _| keep(path));
    state.kimi_models.retain(|path, _| keep(path));
}

/// 未归属汇总（纯函数）：today / 近 7 天 / 保留窗口合计 + 事件累计数 + 统计时段。
/// `measured` = 本轮扫描覆盖完整，0 才是实测零；否则数字可能偏小、不可信
fn unassigned_summary(state: &ScanState, today: NaiveDate, measured: bool) -> UnassignedSummary {
    let period_end_date = today.format("%Y-%m-%d").to_string();
    let Some(agg) = state.buckets.get(UNASSIGNED_BUCKET) else {
        return UnassignedSummary {
            period_end_date,
            measured,
            ambiguous_pairing: state.zdb.ambiguous()
                || state
                    .claude_ids
                    .values()
                    .any(claude::ClaudeIdEntry::ambiguous),
            ..Default::default()
        };
    };
    let day_tokens = |days_ago: i64| {
        agg.by_date
            .get(
                &(today - chrono::Duration::days(days_ago))
                    .format("%Y-%m-%d")
                    .to_string(),
            )
            .copied()
            .unwrap_or(0)
    };
    UnassignedSummary {
        today_tokens: day_tokens(0),
        week_tokens: (0..DAILY_DAYS).map(day_tokens).sum(),
        retained_tokens: agg.by_date.values().sum(),
        events: agg.events,
        period_start_date: (agg.events > 0)
            .then(|| agg.by_date.keys().min().cloned())
            .flatten(),
        period_end_date,
        measured,
        ambiguous_pairing: state.zdb.ambiguous()
            || state
                .claude_ids
                .values()
                .any(claude::ClaudeIdEntry::ambiguous),
    }
}

/// 由落盘状态拼健康快照（进程启动后尚未扫过时用）：状态恒为 never，数字来自账本
pub(super) fn persisted_health(state_path: &Path, today: NaiveDate) -> ScanHealth {
    let state = history::verified_cache(state_path, today);
    ScanHealth {
        state: ScanStatus::Never,
        last_scan_at: state.last_scan_at,
        first_scan_at: state.first_scan_at,
        unassigned: unassigned_summary(&state, today, false),
        lines_total: state.line_counts,
        unrecognized_total: kind_counts(&state.unrecognized),
        files_total: state.files.len() as u32,
        ..Default::default()
    }
}

/// 既有测试兼容入口（测试专用）：harness 输入 + 扫描目标 → 视图（额外目录结果为空、来源未标号）
#[cfg(test)]
pub(super) fn scan_full<Tz: TimeZone>(
    scan_targets: &[(PathBuf, Attribution)],
    harness: &HarnessInput,
    state_path: &Path,
    now_ms: i64,
    tz: &Tz,
) -> ScanView
where
    Tz::Offset: std::fmt::Display,
{
    let sources = scan_targets
        .iter()
        .enumerate()
        .map(|(idx, _)| LocalSourceHealth::new(kinds::KIMI_CLI, idx as u32 + 1, SourceState::Ok))
        .collect();
    scan_full_with(
        scan_targets,
        harness,
        Vec::new(),
        sources,
        (state_path, None),
        now_ms,
        tz,
    )
}

/// harness 目录来源的初态：目录在 = 待扫（随后按文件数落 Ok / Empty），不在 = 未安装
fn harness_source(kind: &str, dir: Option<&Path>) -> LocalSourceHealth {
    let state = if dir.is_some_and(Path::is_dir) {
        SourceState::Ok
    } else {
        SourceState::NotFound
    };
    LocalSourceHealth::new(kind, 1, state)
}

/// 一轮扫描里每个来源的累计器（收尾时并入来源健康项）
#[derive(Default, Clone)]
struct SourceTally {
    counts: HarnessCounts,
    unassigned_events: u64,
    last_event_at: Option<i64>,
}

impl SourceTally {
    fn account<Tz: TimeZone>(
        &mut self,
        event: &UsageEvent,
        bucket: &str,
        state: &mut ScanState,
        tz: &Tz,
    ) where
        Tz::Offset: std::fmt::Display,
    {
        #[cfg(test)]
        super::coverage_tests::record(bucket, event);
        self.unassigned_events += u64::from(bucket == UNASSIGNED_BUCKET);
        self.last_event_at = Some(
            self.last_event_at
                .map_or(event.ts_ms, |old| old.max(event.ts_ms)),
        );
        let totals = match state.buckets.get_mut(bucket) {
            Some(totals) => totals,
            None => state.buckets.entry(bucket.to_owned()).or_default(),
        };
        totals.add(event, tz);
    }

    fn add_wire<Tz: TimeZone>(&mut self, batch: Vec<Change>, state: &mut ScanState, tz: &Tz)
    where
        Tz::Offset: std::fmt::Display,
    {
        for change in &batch {
            let (Change::Put(bucket, event) | Change::Wire(bucket, event, _)) = change else {
                unreachable!("wire files only append usage");
            };
            self.account(event, bucket, state, tz);
        }
        if state.history_changes.is_empty() {
            state.history_changes = batch;
        } else {
            state.history_changes.extend(batch);
        }
    }

    /// 记一批已归桶的事件：入账 + 未归属计数 + 最近事件时间
    fn add_events<Tz: TimeZone>(
        &mut self,
        events: impl IntoIterator<Item = UsageEvent>,
        bucket: &str,
        state: &mut ScanState,
        tz: &Tz,
    ) where
        Tz::Offset: std::fmt::Display,
    {
        for event in events {
            self.account(&event, bucket, state, tz);
            if !event.history.key.is_empty() {
                state
                    .history_changes
                    .push(Change::Put(bucket.to_owned(), event));
            }
        }
    }
}

/// 完整扫描：本机 / WSL 的 Kimi home + 四家 harness 内联扫描，额外目录取隔离结果合并。
/// 归属规则：Kimi 事件按所属 home 的凭证快照；harness 事件按扫描开头的账号 key 快照
/// （事件携带的 key 与全部账号（不分 provider）的 api_key 精确相等 → 归该账号，
/// 取不到/全不中 → 未归属桶）。
pub(super) fn scan_full_with<Tz: TimeZone>(
    scan_targets: &[(PathBuf, Attribution)],
    harness: &HarnessInput,
    extra_results: Vec<ExtraRootScan>,
    mut sources: Vec<LocalSourceHealth>,
    (state_path, saved): (&Path, Option<ScanState>),
    now_ms: i64,
    tz: &Tz,
) -> ScanView
where
    Tz::Offset: std::fmt::Display,
{
    // 时间戳溢出（实际不可能）按空结果容忍，与全模块的派生数据哲学一致
    let Some(now_dt) = tz.timestamp_millis_opt(now_ms).single() else {
        return ScanView::default();
    };
    let today = now_dt.date_naive();

    let mut state = saved.unwrap_or_else(|| load_state(state_path));
    let durable = history::Evidence::open(state_path, &mut state);
    for aggregator in state.buckets.values_mut() {
        aggregator.prune(today);
        aggregator.prune_steps(now_ms);
    }

    // ---- 发现：逐 home 收集 wire 文件，文件带着所属 home 的归属快照走 ----
    let mut discovered: Vec<Discovered> = Vec::new();
    for (target_idx, (sessions_dir, _)) in scan_targets.iter().enumerate() {
        let (wire_files, failed) = logs(std::slice::from_ref(sessions_dir), true);
        if failed {
            sources[target_idx].state = SourceState::ReadError;
        }
        discovered.extend(discover(
            wire_files,
            LogKind::Kimi,
            target_idx,
            Some(target_idx),
            tail::path_key(sessions_dir),
        ));
    }

    // ---- 四家 harness：文件发现与归属 key 快照（扫描开头一次）----
    // (事件, 归属 key)；Claude/Codex 全库一把 key，OpenCode 按消息 providerID 查
    let claude_key = harness.claude_dir.as_deref().and_then(claude::auth_token);
    let (claude_files, claude_failed) = harness
        .claude_dir
        .as_deref()
        .map(claude::discover)
        .unwrap_or_default();
    let codex_keys = harness
        .codex_dir
        .as_deref()
        .map(codex::auth_keys)
        .unwrap_or_default();
    let zcode_keys = harness
        .zcode_dir
        .as_deref()
        .map(zcode::provider_keys)
        .unwrap_or_default();
    let (codex_files, codex_failed) = harness
        .codex_dir
        .as_deref()
        .map(codex::discover)
        .unwrap_or_default();
    let (zcode_files, z_failed) = harness
        .zcode_dir
        .as_deref()
        .map(zcode::discover)
        .unwrap_or_default();

    let claude_index = sources.len();
    sources.push(harness_source(
        kinds::CLAUDE_CODE,
        harness.claude_dir.as_deref(),
    ));
    discovered.extend(discover(
        claude_files,
        LogKind::Claude,
        claude_index,
        None,
        harness
            .claude_dir
            .as_deref()
            .map(tail::path_key)
            .unwrap_or_default(),
    ));
    let codex_index = sources.len();
    sources.push(harness_source(kinds::CODEX, harness.codex_dir.as_deref()));
    discovered.extend(discover(
        codex_files,
        LogKind::Codex,
        codex_index,
        None,
        harness
            .codex_dir
            .as_deref()
            .map(tail::path_key)
            .unwrap_or_default(),
    ));
    let zcode_index = sources.len();
    sources.push(harness_source(kinds::ZCODE, harness.zcode_dir.as_deref()));
    discovered.extend(discover(
        zcode_files,
        LogKind::ZCode,
        zcode_index,
        None,
        harness
            .zcode_dir
            .as_deref()
            .map(tail::path_key)
            .unwrap_or_default(),
    ));
    // OpenCode 的来源项先占位，扫完各库后按有没有库落状态
    let opencode_index = sources.len();
    sources.push(LocalSourceHealth::new(
        kinds::OPENCODE,
        1,
        SourceState::NotFound,
    ));

    let mut tallies: Vec<SourceTally> = vec![SourceTally::default(); sources.len()];
    // 每个来源发现的文件数（判「目录在但没有日志」用）
    let mut files_seen = vec![0u32; sources.len()];
    for file in &discovered {
        files_seen[file.source] += 1;
    }
    // harness 目录来源：目录在但一个日志都没有 → Empty
    for index in [claude_index, codex_index, zcode_index] {
        if sources[index].state == SourceState::Ok && files_seen[index] == 0 {
            sources[index].state = SourceState::Empty;
        }
    }
    // 本机 / WSL 的 Kimi home 同理：前 scan_targets.len() 个来源与目标一一对应
    for index in 0..scan_targets.len() {
        if sources[index].state == SourceState::Ok && files_seen[index] == 0 {
            sources[index].state = SourceState::Empty;
        }
    }

    // ---- 同一文件只进一次账 ----
    dedup_same_file(&mut discovered);

    // ---- 改名 / 搬家 / 复制：把旧游标认领到新路径 ----
    apply_adoptions(&discovered, &mut state);

    // Codex：多把候选 key（OPENAI_API_KEY / bearer_token）任一命中账号即归：
    // 命中 key 扫描开头判一次，整批共用
    let matched_key = |keys: &[String]| -> Option<String> {
        keys.iter()
            .find(|key| {
                harness
                    .key_accounts
                    .iter()
                    .any(|(account_key, _)| account_key == *key)
            })
            .cloned()
    };
    let codex_key = matched_key(&codex_keys);
    if claude_failed {
        sources[claude_index].state = SourceState::ReadError;
    }
    if codex_failed {
        sources[codex_index].state = SourceState::ReadError;
    }
    if z_failed {
        sources[zcode_index].state = SourceState::ReadError;
    }
    let zledger = ZLedger {
        durable: &durable,
        keys: &zcode_keys,
        accounts: &harness.key_accounts,
        bindings: &harness.zcode_bindings,
        dedup_cutoff: now_ms.saturating_sub(HARNESS_DEDUP_MS),
        tz,
    };
    if let Some(root) = &harness.zcode_dir {
        let path = root.join("cli/db/db.sqlite");
        if !matches!(path.try_exists(), Ok(false)) {
            let source = &mut sources[zcode_index];
            match super::zcode_db::read(&path, &mut state.zdb) {
                Ok(batch) => {
                    source.files += 1;
                    if source.state == SourceState::Empty {
                        source.state = SourceState::Ok;
                    }
                    if batch.failed {
                        source.state = SourceState::ReadError;
                    }
                    let invalid = batch.scanned - batch.records.len();
                    tallies[zcode_index].counts.lines.unrecognized += invalid as u64;
                    for record in batch.records {
                        zledger.add(record, true, &mut state, &mut tallies[zcode_index]);
                    }
                }
                Err(_) => {
                    source.state = SourceState::ReadError;
                    source.files_failed += 1;
                }
            }
        } else if state.zdb.was_present() {
            sources[zcode_index].state = SourceState::ReadError;
        }
    }
    let mut present = HashSet::with_capacity(discovered.len());
    for file in &discovered {
        present.insert(file.key.as_str());
        let source = file.source;
        let prior = state.files.get(&file.key).copied();

        if file.kind == LogKind::Kimi {
            let Some(target_idx) = file.attribution else {
                continue;
            };
            let session_model = state.kimi_models.get(&file.key).cloned();
            match scan_wire_file(
                file,
                &scan_targets[target_idx].1,
                prior.as_ref(),
                session_model,
            ) {
                Some(scan) => {
                    sources[source].files += 1;
                    sources[source].partial_tails += u32::from(scan.partial_tail > 0);
                    state.files.insert(file.key.clone(), scan.cursor);
                    if !file.source_root.is_empty() {
                        state
                            .origins
                            .insert(file.key.clone(), file.source_root.clone());
                    }
                    if let Some(model) = scan.session_model {
                        state
                            .kimi_models
                            .insert(file.key.clone(), history::safe_model(&model).to_owned());
                    }
                    tallies[source].add_wire(scan.usage, &mut state, tz);
                    for (bucket, sample) in scan.steps {
                        state.buckets.entry(bucket).or_default().add_step(sample);
                    }
                    merge_counts(&mut tallies[source], &scan.counts);
                }
                // 单文件读失败（占用/权限）：保留旧游标，下次重试
                None => sources[source].files_failed += 1,
            }
            continue;
        }

        let Some(tail_read) = tail::tail_file(&file.path, file.kind, prior.as_ref()) else {
            sources[source].files_failed += 1;
            continue;
        };
        sources[source].files += 1;
        sources[source].partial_tails += u32::from(tail_read.partial_tail > 0);
        state.files.insert(file.key.clone(), tail_read.cursor);
        if !file.source_root.is_empty() {
            state
                .origins
                .insert(file.key.clone(), file.source_root.clone());
        }

        match file.kind {
            LogKind::Claude => {
                let bucket = harness_bucket(claude_key.as_deref(), &harness.key_accounts);
                let (revisions, counts, evidence) = claude::settle_new_lines_counted(
                    tail_read.lines().map(|(line, _)| line),
                    &mut state.claude_ids,
                    &bucket,
                    |id| durable.get("claude", id),
                );
                merge_counts(&mut tallies[source], &counts);
                for id in evidence {
                    let value = state.claude_ids[&id].evidence();
                    state
                        .history_changes
                        .push(Change::Evidence("claude", id, value));
                }
                for revision in revisions {
                    if let Some((bucket, event)) = revision.before {
                        remove_accounted_usage(&mut state, tz, &bucket, &event);
                    }
                    if let Some((bucket, event)) = revision.after {
                        tallies[source].add_events([event], &bucket, &mut state, tz);
                    }
                }
            }
            LogKind::Codex => {
                // 续读 → 文件级模型/累计差分出账
                if tail_read.from_start {
                    state.codex_models.remove(&file.key);
                    state.codex_totals.remove(&file.key);
                }
                let mut model = state.codex_models.get(&file.key).cloned();
                let (mut events, counts) = {
                    let totals = state.codex_totals.entry(file.key.clone()).or_default();
                    codex::settle_session(
                        tail_read.lines().map(|(line, _)| line),
                        &mut model,
                        totals,
                        &mut state.requests,
                    )
                };
                if let Some(model) = model {
                    state.codex_models.insert(file.key.clone(), model);
                }
                merge_counts(&mut tallies[source], &counts);
                let bucket = harness_bucket(codex_key.as_deref(), &harness.key_accounts);
                for event in &mut events {
                    if event.history.session.is_none() {
                        event.history.file_alias = file
                            .ident
                            .strong()
                            .map(|id| history::fingerprint(&(id, &event.history.key)));
                        event.history.key = history::fingerprint(&(&file.key, &event.history.key));
                    }
                }
                tallies[source].add_events(events, &bucket, &mut state, tz);
            }
            LogKind::ZCode => {
                for (line, prefix) in tail_read.lines() {
                    match zcode::parse_line_classified(&line) {
                        Parsed::Usage(mut record) => {
                            record.event.history.key = history::fingerprint(&(&file.key, prefix));
                            record.event.history.file_alias = file
                                .ident
                                .strong()
                                .map(|id| history::fingerprint(&(id, prefix)));
                            zledger.add(record, false, &mut state, &mut tallies[source])
                        }
                        Parsed::NonUsage => tallies[source].counts.lines.non_usage += 1,
                        Parsed::Unrecognized(kind) => tallies[source].counts.unrecognized(kind),
                    }
                }
            }
            LogKind::Kimi => unreachable!("Kimi 文件在上方单独处理"),
        }
    }

    // A provider name only has meaning within its own data root. Global
    // config is a fallback only when every definition agrees.
    let configs: Vec<_> = harness
        .opencode_config_dirs
        .iter()
        .map(|d| opencode::provider_keys(std::slice::from_ref(d)))
        .collect();
    let mut opencode_dbs = 0u32;
    let mut opencode_revisions = opencode::Revisions::default();
    let mut loaded_open_groups = HashSet::new();
    let mut failures = 0;
    for dir in &harness.opencode_data_dirs {
        let db_path = dir.join("opencode.db");
        let dir_key = history::fingerprint(&tail::path_key(dir));
        if matches!(db_path.try_exists(), Ok(false)) {
            continue;
        }
        let keys = opencode::provider_keys(std::slice::from_ref(dir));
        opencode_dbs += 1;
        let (events, db_counts) = {
            let db_state = state.opencode.entry(dir_key.clone()).or_default();
            opencode::scan_db_with_evidence(&db_path, db_state, |id| {
                durable.get("open-row", &format!("{dir_key}/{id}"))
            })
        };
        failures += u32::from(db_counts.failed);
        db_counts.fold_into(&mut tallies[opencode_index].counts);
        for change in events {
            let key = change.provider.as_ref().and_then(|p| {
                keys.get(p).or_else(|| {
                    let mut all = configs.iter().filter_map(|c| c.get(p));
                    all.next().filter(|first| all.all(|k| k == *first))
                })
            });
            let provider = change.provider.as_deref().map(history::fingerprint);
            let db_state = state.opencode.get_mut(&dir_key).unwrap();
            if durable.erased("opencode", &change.event.history.key) {
                let observed = db_state
                    .observations
                    .get_mut(&change.id)
                    .expect("scanned row");
                observed.redact();
                let empty = opencode::BookedMessage {
                    provider: None,
                    bucket: String::new(),
                };
                state.history_changes.push(Change::Evidence(
                    "open-row",
                    format!("{dir_key}/{}", change.id),
                    serde_json::to_string(&(observed, &empty))
                        .expect("redacted row is serializable"),
                ));
                db_state.booked.insert(change.id, empty);
                tallies[opencode_index].counts.lines.duplicates += 1;
                continue;
            }
            let previous = db_state.booked.remove(&change.id);
            let bucket = previous
                .as_ref()
                .filter(|old| change.previous.is_some() && old.provider == provider)
                .map_or_else(
                    || harness_bucket(key.map(String::as_str), &harness.key_accounts),
                    |old| old.bucket.clone(),
                );
            for signature in change
                .previous
                .iter()
                .chain(std::iter::once(&change.signature))
            {
                if loaded_open_groups.insert(signature.clone())
                    && !state.oc_copies.contains_key(signature)
                {
                    if let Some(Some(group)) = durable.get("open-group", signature) {
                        state.oc_copies.insert(signature.clone(), group);
                    }
                }
            }
            if let (Some(signature), Some(previous)) = (change.previous, previous) {
                opencode_revisions.remove(&mut state.oc_copies, &signature, &previous.bucket);
            }
            let booked = opencode::BookedMessage {
                provider,
                bucket: bucket.clone(),
            };
            let observed = &db_state.observations[&change.id];
            state.history_changes.push(Change::Evidence(
                "open-row",
                format!("{dir_key}/{}", change.id),
                serde_json::to_string(&(observed, &booked)).expect("OpenCode row is serializable"),
            ));
            db_state.booked.insert(change.id, booked);
            opencode_revisions.add(&mut state.oc_copies, change.signature, bucket, change.event);
        }
    }
    for key in opencode_revisions.changed_keys() {
        let group = state.oc_copies.get(key).cloned().map(|mut group| {
            group.event.model = history::safe_model(&group.event.model).to_owned();
            group
        });
        state.history_changes.push(Change::Evidence(
            "open-group",
            key.clone(),
            serde_json::to_string(&group).expect("OpenCode copies are serializable"),
        ));
    }
    let settled = opencode_revisions
        .settle(&state.oc_copies)
        .collect::<Vec<_>>();
    for (before, after) in settled {
        if let Some((bucket, event)) = before {
            remove_accounted_usage(&mut state, tz, &bucket, &event);
        }
        if let Some((bucket, event)) = after {
            tallies[opencode_index].counts.lines.usage += 1;
            tallies[opencode_index].add_events([event], &bucket, &mut state, tz);
        }
    }
    if opencode_dbs > 0 {
        sources[opencode_index] = LocalSourceHealth {
            files: opencode_dbs - failures,
            files_failed: failures,
            ..LocalSourceHealth::new(
                kinds::OPENCODE,
                1,
                if failures > 0 {
                    SourceState::ReadError
                } else {
                    SourceState::Ok
                },
            )
        };
    } else if !harness.opencode_data_dirs.is_empty() {
        sources[opencode_index].state = SourceState::Empty;
    }

    // ---- 合并额外目录的隔离结果 ----
    // 本机来源已处理的文件身份：额外目录里再遇到同一文件（把本机 home 又填成了
    // 额外目录等）不重复入账
    let mut claimed = HashSet::new();
    if !extra_results.is_empty() {
        claimed.extend(discovered.iter().filter_map(|file| file.ident.strong()));
    }
    for mut result in extra_results {
        let index = result.source_index;
        let Some(tally) = tallies.get_mut(index) else {
            continue;
        };
        let mut present_here = HashSet::new();
        let mut failed = 0;
        let mut partial = 0;
        for file in &mut result.files {
            failed += u32::from(file.scan.is_none());
            partial += u32::from(file.scan.as_ref().is_some_and(|s| s.partial_tail > 0));
            // 同一文件已由本机来源扫过：不重复入账，其旧条目随清理一并去掉
            if let Some(strong) = file.ident.strong() {
                if !claimed.insert(strong) {
                    continue;
                }
            }
            present_here.insert(file.key.as_str());
            let Some(scan) = file.scan.take() else {
                continue;
            };
            state.files.insert(file.key.clone(), scan.cursor);
            if !result.source_root.is_empty() {
                state
                    .origins
                    .insert(file.key.clone(), result.source_root.clone());
            }
            if let Some(model) = &scan.session_model {
                state
                    .kimi_models
                    .insert(file.key.clone(), history::safe_model(model).to_owned());
            }
            tally.add_wire(scan.usage, &mut state, tz);
            for (bucket, sample) in scan.steps {
                state.buckets.entry(bucket).or_default().add_step(sample);
            }
            merge_counts(tally, &scan.counts);
        }
        if let Some(source) = sources.get_mut(index) {
            source.files = present_here.len() as u32;
            source.files_failed = failed;
            source.partial_tails = partial;
        }
        // 目录可达（扫到了 / 没有文件）才清理其前缀下消失的条目；不可达时原样保留。
        // 「本轮出现」取本机与额外两条通道的并集：额外目录可能与本机 home 重叠
        // （用户把本机 home 又填成了额外目录），同一个文件的本机游标不能被这条清理误删
        if !result.state.is_degraded() {
            cleanup_missing(&mut state, std::slice::from_ref(&result.root), |key| {
                present.contains(key) || present_here.contains(key)
            });
        }
    }

    // ---- 已消失文件清掉游标：同名新文件会从头读，不会按旧游标跳过开头 ----
    // 清理范围限定「本轮已扫 root 前缀」（各 sessions 目录 + harness 目录，无论是否扫到文件）
    let mut scanned_roots: Vec<String> = scan_targets
        .iter()
        .map(|(dir, _)| tail::path_key(dir))
        .collect();
    scanned_roots.extend(
        [
            harness.claude_dir.as_deref(),
            harness.codex_dir.as_deref(),
            harness.zcode_dir.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(tail::path_key),
    );
    if !sources.iter().any(|s| s.state == SourceState::ReadError) {
        cleanup_missing(&mut state, &scanned_roots, |key| present.contains(key));
    }
    drop((present, claimed));
    drop(discovered);

    // 跨 harness 去重集按 保留窗口加时区余量裁剪（防状态膨胀；会话生命周期内足够兜住重复写）
    let dedup_cutoff = now_ms.saturating_sub(HARNESS_DEDUP_MS);
    state
        .claude_ids
        .retain(|_, entry| entry.seen_ms >= dedup_cutoff);
    if sources[claude_index].state == SourceState::Ok
        && state
            .claude_ids
            .values()
            .any(claude::ClaudeIdEntry::ambiguous)
    {
        sources[claude_index].state = SourceState::AmbiguousPairing;
    }
    state
        .oc_copies
        .retain(|_, group| group.event.ts_ms >= dedup_cutoff);
    // A timestamp after fork is not proof: inherited events can be re-enveloped.
    if state
        .codex_totals
        .values()
        .any(|t| t.fork_start.is_some() && (t.input > 0 || t.output > 0))
    {
        sources[codex_index].state = SourceState::ReadError;
    }
    zledger.reconcile(&mut state, &mut tallies[zcode_index]);
    let pinned = state.zdb.prune(dedup_cutoff);
    if state.zdb.ambiguous() && sources[zcode_index].state == SourceState::Ok {
        sources[zcode_index].state = SourceState::AmbiguousPairing;
    }
    state
        .requests
        .retain(|id, ts| *ts >= dedup_cutoff || pinned.contains(id));
    for agg in state.buckets.values_mut() {
        agg.prune(today);
    }
    for db_state in state.opencode.values_mut() {
        db_state.pending.retain(|_, ts| *ts >= dedup_cutoff);
        db_state
            .observations
            .retain(|_, row| row.time >= dedup_cutoff);
        db_state
            .booked
            .retain(|id, _| db_state.observations.contains_key(id));
    }

    // ---- 收尾：行分类并入来源健康项，累计进账本 ----
    let mut round_unrecognized: KindCounts = KindCounts::default();
    for (index, source) in sources.iter_mut().enumerate() {
        let Some(tally) = tallies.get(index) else {
            continue;
        };
        source.lines = tally.counts.lines;
        source.unrecognized = kind_counts(&tally.counts.unrecognized);
        source.unassigned_events += tally.unassigned_events;
        if let Some(ts) = tally.last_event_at {
            source.last_event_at = Some(source.last_event_at.map_or(ts, |old| old.max(ts)));
        }
        for (kind, count) in &tally.counts.unrecognized {
            *round_unrecognized.entry(kind.clone()).or_insert(0) += count;
        }
    }
    let round_lines: LineCounts = tallies
        .iter()
        .fold(LineCounts::default(), |mut sum, tally| {
            sum.add(&tally.counts.lines);
            sum
        });
    state.line_counts.add(&round_lines);
    for (kind, count) in &round_unrecognized {
        *state.unrecognized.entry(kind.clone()).or_insert(0) += count;
    }

    let mut status = scan_state_of(&sources);
    state.last_scan_at = Some(now_dt.timestamp());
    let first_scan_at = state.first_scan_at.or(state.last_scan_at);
    state.first_scan_at = first_scan_at;
    // Persist history first. A failed transaction leaves every input cursor
    // at its previous position. A failed cache save can replay committed IDs.
    let login_unchanged = harness.zcode_guard.as_ref().map_or(true, |guard| {
        harness
            .zcode_dir
            .as_deref()
            .and_then(super::zcode_attribution::binding_guard)
            .as_ref()
            == Some(guard)
    });
    let result = if login_unchanged {
        durable
            .writer(state_path)
            .and_then(|db| history::commit(db, &mut state, &now_dt, &sources, tz))
    } else {
        drop(durable);
        Err(rusqlite::Error::InvalidQuery)
    };
    match result {
        Ok(()) => {
            if save_state(state_path, &state).is_err() {
                tracing::warn!("Local usage cursors could not be saved");
                status = ScanStatus::Partial;
            }
        }
        Err(_) => {
            tracing::warn!("Local usage history could not be saved");
            state = history::verified_cache(state_path, today);
            for bucket in state.buckets.values_mut() {
                bucket.prune(today);
                bucket.prune_steps(now_ms);
            }
            status = ScanStatus::Partial;
        }
    }
    let first_scan_at = state.first_scan_at;

    // 机器级最近事件时间 = 全部桶（含未归属）的 max（polling 活跃判定语义不变）
    let machine_last_event_at = state
        .buckets
        .values()
        .filter_map(|agg| agg.last_event_at)
        .max();
    let by_account = state
        .buckets
        .iter()
        .map(|(key, agg)| (key.clone(), agg.finish(today, state.last_scan_at, now_ms)))
        .collect();
    // The cache takes ownership of these allocations until the next scan.
    sources.shrink_to_fit();
    let mut view = ScanView {
        machine_last_event_at,
        by_account,
        last_scan_at: state.last_scan_at,
        // 空聚合器出 7 天零值模板：无桶账号页显示诚实零（daily 逐日连续契约不破）
        empty: UsageAggregator::default().finish(today, state.last_scan_at, now_ms),
        health: ScanHealth {
            state: status,
            last_scan_at: state.last_scan_at,
            first_scan_at,
            sources,
            lines: round_lines,
            lines_total: state.line_counts,
            unrecognized: kind_counts(&round_unrecognized),
            unrecognized_total: kind_counts(&state.unrecognized),
            // 只有本轮覆盖完整（ok / empty）时未归属的 0 才是实测零
            unassigned: unassigned_summary(
                &state,
                today,
                super::coverage_of(status).unwrap_or(false),
            ),
            files_total: state.files.len() as u32,
        },
    };
    view.mark_coverage();
    view
}

/// 把一批新行的分类计数并入来源累计器
fn merge_counts(tally: &mut SourceTally, counts: &HarnessCounts) {
    tally.counts.lines.add(&counts.lines);
    for (kind, count) in &counts.unrecognized {
        *tally.counts.unrecognized.entry(kind.clone()).or_insert(0) += count;
    }
}

/// 额外目录隔离扫描的产物（独立线程产出；超时则没有）。只含该 root 前缀下的结论：
/// 各文件的新游标 / 事件 / 计数
pub(super) struct ExtraRootScan {
    /// 该目录的状态键（root 前缀，清理用）
    pub root: String,
    /// 该目录 sessions 的归一化路径（游标来源根，与主扫描 Kimi 目标同口径）
    pub source_root: String,
    pub state: SourceState,
    /// 对应来源在 sources 里的下标
    pub source_index: usize,
    pub files: Vec<ExtraFileScan>,
}

/// 额外目录里单个文件的结论
pub(super) struct ExtraFileScan {
    pub key: String,
    pub ident: FileIdent,
    /// 打开失败的文件为 None
    pub scan: Option<WireFileScan>,
}

/// 只取某 root 前缀下的状态切片（给隔离线程做续读依据）
pub(super) fn state_slice_under(state: &ScanState, root: &str) -> ScanState {
    let under = |key: &String| Path::new(key.as_str()).starts_with(root);
    ScanState {
        version: state.version,
        first_scan_at: state.first_scan_at,
        files: state
            .files
            .iter()
            .filter(|(key, _)| under(key))
            .map(|(key, cursor)| (key.clone(), *cursor))
            .collect(),
        origins: state
            .origins
            .iter()
            .filter(|(key, _)| under(key))
            .map(|(key, origin)| (key.clone(), origin.clone()))
            .collect(),
        kimi_models: state
            .kimi_models
            .iter()
            .filter(|(key, _)| under(key))
            .map(|(key, model)| (key.clone(), model.clone()))
            .collect(),
        ..Default::default()
    }
}

/// 额外目录扫描（在隔离线程里跑；测试可内联直接驱动）：探活 → 发现 → 认领 →
/// 续读解析。只读该 root 前缀下的游标切片，产出交给主扫描合并——线程迟到（超出
/// 预算）时结果连同切片一起丢弃，不会写进任何一轮的状态。
/// 绝不往目录里写任何东西（只读通道）
pub(super) fn scan_extra_root(home: &Path, slice: ScanState, source_index: usize) -> ExtraRootScan {
    let root = tail::path_key(home);
    let source_root = tail::path_key(&home.join("sessions"));
    let mut result = ExtraRootScan {
        root,
        source_root,
        state: SourceState::Ok,
        source_index,
        files: Vec::new(),
    };
    // 先探活：不可达（服务器关机/路径拼错）本轮跳过，warn 不报错（扫描永不失败哲学）；
    // 既有游标原样保留，恢复可达后从旧游标续扫。
    // 用 Path::exists（std::fs::exists 要 1.81，本 crate MSRV 1.77），失败同样按不可达
    if !home.exists() {
        tracing::warn!("额外扫描目录 #{} 不可达，本轮跳过", source_index + 1);
        result.state = SourceState::Unreachable;
        return result;
    }
    let attribution = super::snapshot_attribution(home);
    let (wire_files, failed) = logs(&[home.join("sessions")], true);
    if failed {
        result.state = SourceState::ReadError;
    }
    if !failed && wire_files.is_empty() {
        // 目录可达但没有文件：该 root 下的旧条目确属已消失，由主扫描照常清理
        result.state = SourceState::Empty;
        return result;
    }
    let mut slice = slice;
    let mut discovered = discover(
        wire_files,
        LogKind::Kimi,
        source_index,
        None,
        result.source_root.clone(),
    );
    dedup_same_file(&mut discovered);
    apply_adoptions(&discovered, &mut slice);
    for file in &discovered {
        let prior = slice.files.get(&file.key).copied();
        let session_model = slice.kimi_models.get(&file.key).cloned();
        let scan = scan_wire_file(file, &attribution, prior.as_ref(), session_model);
        result.files.push(ExtraFileScan {
            key: file.key.clone(),
            ident: file.ident,
            scan,
        });
    }
    result
}

#[cfg(test)]
thread_local! {static TRACE:std::cell::RefCell<Vec<serde_json::Value>>=const{std::cell::RefCell::new(Vec::new())};}
#[cfg(test)]
pub(super) fn take_trace() -> Vec<serde_json::Value> {
    TRACE.with(|t| t.take())
}

struct ZLedger<'a, Tz> {
    durable: &'a history::Evidence,
    keys: &'a std::collections::BTreeMap<String, String>,
    accounts: &'a [(String, String)],
    bindings: &'a [(String, String, i64)],
    dedup_cutoff: i64,
    tz: &'a Tz,
}

fn remove_accounted_usage<Tz: TimeZone>(
    state: &mut ScanState,
    tz: &Tz,
    bucket: &str,
    event: &UsageEvent,
) where
    Tz::Offset: std::fmt::Display,
{
    if !event.history.key.is_empty() {
        state.history_changes.push(Change::Remove(event.clone()));
    }
    let (Some(agg), Some(day)) = (
        state.buckets.get_mut(bucket),
        super::date_key(event.ts_ms, tz),
    ) else {
        return;
    };
    agg.events = agg.events.saturating_sub(1);
    let deduct = |map: &mut std::collections::HashMap<String, u64>, key: &str, amount| {
        if let Some(tokens) = map.get_mut(key) {
            *tokens = tokens.saturating_sub(amount);
            if *tokens == 0 {
                map.remove(key);
            }
        }
    };
    deduct(&mut agg.by_date, &day, event.tokens);
    deduct(&mut agg.by_date_input, &day, event.input_total);
    deduct(&mut agg.by_date_cache_read, &day, event.cache_read);
    if let Some(models) = agg.by_date_model.get_mut(&day) {
        deduct(models, &event.model, event.tokens);
    }
}

impl<Tz: TimeZone> ZLedger<'_, Tz>
where
    Tz::Offset: std::fmt::Display,
{
    fn add(
        &self,
        record: zcode::Record,
        database: bool,
        state: &mut ScanState,
        tally: &mut SourceTally,
    ) {
        let mut event = record.event;
        event.model = history::safe_model(&event.model).to_owned();
        let attempt = if database {
            record.attempt
        } else {
            record.attempt.and_then(|n| n.checked_sub(1))
        };
        // Cross-source span identity is provider-scoped. The SDK transport
        // retry ordinal can differ from the DB's logical attempt index.
        let span = record
            .span
            .as_ref()
            .map(|span| history::fingerprint(&(&record.provider, span)));
        let identity = if let Some(id) = &record.database_id {
            // SQLite's primary key stays stable when logical metadata arrives.
            Some(super::zcode_db::call_id(id))
        } else {
            record
                .request
                .as_ref()
                .map(|id| history::fingerprint(&("json", &record.provider, id, record.attempt)))
        };
        if let Some(id) = &identity {
            event.history.key = history::fingerprint(id);
            event.history.file_alias = None;
        }
        if let Some(span) = span.as_ref().filter(|_| !database) {
            // Preserve the source's own attempt and keep its replay marker
            // even after a counterpart has been reconciled.
            let replay_key = format!("sdk-span/{span}/{attempt:?}");
            event.history.key = history::fingerprint(&replay_key);
            event.history.file_alias = None;
            if !state.requests.contains_key(&replay_key) {
                if let Some(time) = self.durable.get("seen", &replay_key) {
                    state.requests.insert(replay_key.clone(), time);
                }
            }
            let replay = state.requests.entry(replay_key.clone());
            if let std::collections::hash_map::Entry::Occupied(mut seen) = replay {
                *seen.get_mut() = (*seen.get()).max(event.ts_ms);
                if let Some(id) = &identity {
                    state.requests.entry(id.clone()).or_insert(event.ts_ms);
                }
                tally.counts.lines.duplicates += 1;
                return;
            }
            replay.or_insert(event.ts_ms);
            state.history_changes.push(Change::Evidence(
                "seen",
                replay_key,
                event.ts_ms.to_string(),
            ));
        }
        let mut revision = None;
        let membership = super::zcode_attribution::membership(record.provider.as_deref());
        if let Some(id) = &identity {
            if !state.requests.contains_key(id) {
                if database {
                    if let Some(booked) = self.durable.get::<super::zcode_db::Booked>("call", id) {
                        state.requests.insert(id.clone(), booked.entry.time);
                        state.zdb.booked.insert(id.clone(), booked);
                    }
                } else if let Some(time) = self.durable.get("seen", id) {
                    state.requests.insert(id.clone(), time);
                }
            }
            if let Some(seen) = state.requests.get_mut(id) {
                let old = state.zdb.booked.get(id);
                if old.is_some_and(|b| b.entry.retired.is_some()) {
                    tally.counts.lines.duplicates += 1;
                    return;
                }
                let revised = database
                    && old.is_some_and(|o| {
                        o.entry.time != event.ts_ms
                            || o.entry.model != event.model
                            || o.entry.tokens != event.tokens
                            || o.entry.input != event.input_total
                            || o.entry.cache != event.cache_read
                            || o.entry.span != span
                            || o.entry.attempt != attempt
                            || o.link != record.link
                            || o.channel.as_deref() != membership
                            || o.entry.history != event.history
                    });
                if !revised {
                    *seen = (*seen).max(event.ts_ms);
                    tally.counts.lines.duplicates += 1;
                    return;
                }
                revision = old.cloned();
            } else if record.revisit && event.ts_ms < self.dedup_cutoff {
                // Ignore old rechecks outside the ledger. A corrected timestamp
                // that enters the retention window is eligible to be booked.
                tally.counts.lines.duplicates += 1;
                return;
            }
            state.requests.insert(id.clone(), event.ts_ms);
            if !database {
                state.history_changes.push(Change::Evidence(
                    "seen",
                    id.clone(),
                    event.ts_ms.to_string(),
                ));
            }
        }
        if let Some(old) = &revision {
            state.zdb.restore_component(
                self.durable,
                old.link.as_deref(),
                old.entry.span.as_deref(),
            );
        }
        state
            .zdb
            .restore_component(self.durable, record.link.as_deref(), span.as_deref());
        if !database
            && record
                .link
                .as_ref()
                .is_some_and(|link| state.zdb.has_mirror(link, &event.history))
        {
            tally.counts.lines.duplicates += 1;
            return;
        }
        let key = record
            .provider
            .as_ref()
            .filter(|provider| !provider.starts_with("account:"))
            .and_then(|p| self.keys.get(p));
        let mut matches = self
            .accounts
            .iter()
            .filter(|(k, _)| Some(k) == key)
            .map(|(_, id)| id.as_str());
        let bucket = revision.as_ref().map_or_else(
            || {
                membership
                    .and_then(|channel| {
                        self.bindings
                            .iter()
                            .find(|(bound, _, since)| {
                                bound == channel
                                    && record.started_at.is_some_and(|start| start > *since)
                            })
                            .map(|(_, account, _)| account.as_str())
                    })
                    .or_else(|| {
                        matches
                            .next()
                            .filter(|id| matches.all(|other| other == *id))
                    })
                    .unwrap_or(UNASSIGNED_BUCKET)
                    .to_owned()
            },
            // The current provider key describes new calls, not this row's history.
            |old| old.entry.bucket.clone(),
        );
        let entry = super::zcode_db::Entry {
            retired: None,
            id: if database {
                identity
            } else {
                record.request.clone()
            },
            model: event.model.clone(),
            time: event.ts_ms,
            bucket: bucket.clone(),
            cache: event.cache_read,
            input: event.input_total,
            tokens: event.tokens,
            span,
            attempt,
            history: event.history.clone(),
        };
        if database {
            let booked = super::zcode_db::Booked {
                link: record.link,
                channel: membership.map(str::to_owned),
                entry,
            };
            if let Some(id) = &booked.entry.id {
                let mut evidence = booked.clone();
                evidence.entry.model = history::safe_model(&evidence.entry.model).to_owned();
                state.history_changes.push(Change::Evidence(
                    "call",
                    id.clone(),
                    serde_json::to_string(&evidence).expect("booked call is serializable"),
                ));
            }
            state.zdb.add_database(booked, revision.as_ref());
        } else if let Some(link) = record.link {
            let source = if record.sdk {
                super::zcode_db::Mirror::Sdk
            } else {
                super::zcode_db::Mirror::Rollout
            };
            state.zdb.add_mirror(link, source, entry);
            return;
        }
        if let Some(old) = revision {
            remove_accounted_usage(state, self.tz, &old.entry.bucket, &old.entry.usage());
        }
        self.book(event, &bucket, record.request.as_deref(), state, tally);
    }

    fn reconcile(&self, state: &mut ScanState, tally: &mut SourceTally) {
        let changes = state.zdb.reconcile();
        tally.counts.lines.duplicates += changes.duplicates;
        state.history_changes.extend(changes.evidence);
        for entry in changes.remove {
            remove_accounted_usage(state, self.tz, &entry.bucket, &entry.usage());
        }
        for entry in changes.add {
            self.book(
                entry.usage(),
                &entry.bucket,
                entry.id.as_deref(),
                state,
                tally,
            );
        }
    }

    fn book(
        &self,
        event: UsageEvent,
        bucket: &str,
        _request: Option<&str>,
        state: &mut ScanState,
        tally: &mut SourceTally,
    ) {
        #[cfg(test)]
        TRACE.with(|trace| {
            trace.borrow_mut().push(serde_json::json!({
                "id": _request, "tokens": event.tokens, "account": bucket,
                "date": super::date_key(event.ts_ms, self.tz)
            }));
        });
        tally.counts.lines.usage += 1;
        tally.add_events([event], bucket, state, self.tz);
    }
}
