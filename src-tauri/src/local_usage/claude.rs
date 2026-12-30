//! Claude Code 本地日志（`~/.claude/projects/**/*.jsonl`）解析与归属快照。
//! 由 local_usage.rs 的扫描编排调用；本文件只含纯函数与文件读取，状态归父模块。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::lines::{Parsed, UnrecognizedKind};
use super::{HarnessCounts, UsageEvent};

/// 归属 key：`~/.claude/settings.json` 的 `env.ANTHROPIC_AUTH_TOKEN`（空白按未配置）。
/// OAuth 形态的 Claude 登录没有该字段，自然落未归属（设计内）
pub(super) fn auth_token(claude_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(claude_dir.join("settings.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value
        .get("env")?
        .get("ANTHROPIC_AUTH_TOKEN")?
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 递归收集 `projects/` 下全部 .jsonl（含 session 目录里的 subagents/ 与
/// workflows/ 嵌套层级，journal.jsonl 等无 assistant 行的文件解析时天然跳过），
/// 排序保证处理顺序确定（状态落盘内容可复现）
#[cfg(test)]
fn collect_files(root: &Path) -> Vec<PathBuf> {
    discover(root).0
}

pub(super) fn discover(root: &Path) -> (Vec<PathBuf>, bool) {
    super::engine::logs(&[root.join("projects")], false)
}

/// 一条 assistant 消息的解析结果（去重键 = message.id）
#[derive(Debug, PartialEq)]
struct ClaudeMsg {
    id: String,
    request: Option<String>,
    session: Option<String>,
    agent: Option<String>,
    role: Option<String>,
    project: Option<super::dimensions::Project>,
    known: [bool; 4],
    ts_ms: i64,
    model: String,
    parts: [u64; 4],
    #[cfg(test)]
    tokens: u64,
}

#[derive(Default, serde::Deserialize)]
struct Usage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: u64,
    #[serde(default)]
    cache_creation_input_tokens: u64,
}

/// 解析单行并归类：只认 `"type":"assistant"` 行，tokens = usage 四字段之和
/// （input_tokens + output_tokens + cache_read_input_tokens +
/// cache_creation_input_tokens），时间 = 顶层 timestamp（RFC3339）。
/// 缺 message.id → 未识别（缺身份键：无法安全去重）；缺 timestamp → 未识别（无法定位日期）；
/// 坏 JSON → 未识别；缺 model 计 "unknown" 桶、缺 usage 按 0（与 Kimi 解析同策略）
fn parse_line_classified(line: &str) -> Parsed<ClaudeMsg> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
        return Parsed::Unrecognized(UnrecognizedKind::InvalidJson);
    };
    if value.get("type").and_then(|kind| kind.as_str()) != Some("assistant") {
        return Parsed::NonUsage;
    }
    let Some(message) = value.get("message").filter(|message| message.is_object()) else {
        return Parsed::Unrecognized(UnrecognizedKind::Malformed);
    };
    let Some(id) = message
        .get("id")
        .and_then(|id| id.as_str())
        .map(str::trim)
        .filter(|id| !id.is_empty())
    else {
        return Parsed::Unrecognized(UnrecognizedKind::MissingIdentity);
    };
    let timestamp = value.get("timestamp").and_then(|ts| ts.as_str());
    let Some(ts_ms) = timestamp
        .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts.trim()).ok())
        .map(|dt| dt.timestamp_millis())
    else {
        return Parsed::Unrecognized(if timestamp.is_none() {
            UnrecognizedKind::MissingTime
        } else {
            UnrecognizedKind::Malformed
        });
    };
    // usage 缺失按 0 计；存在但形状不对（字段类型损坏）按未识别
    let usage = match message.get("usage") {
        None => Usage::default(),
        Some(usage) => match serde_json::from_value::<Usage>(usage.clone()) {
            Ok(usage) => usage,
            Err(_) => return Parsed::Unrecognized(UnrecognizedKind::Malformed),
        },
    };
    Parsed::Usage(ClaudeMsg {
        id: id.to_owned(),
        session: value["sessionId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        request: value["requestId"]
            .as_str()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(str::to_owned),
        agent: value["agentId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(str::to_owned),
        project: value["cwd"]
            .as_str()
            .and_then(super::dimensions::Project::directory),
        role: value["isSidechain"]
            .as_bool()
            .map(|child| if child { "subagent" } else { "main" }.to_owned()),
        known: [
            "input_tokens",
            "output_tokens",
            "cache_read_input_tokens",
            "cache_creation_input_tokens",
        ]
        .map(|field| message["usage"][field].is_u64()),
        parts: [
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_input_tokens,
            usage.cache_creation_input_tokens,
        ],
        ts_ms,
        model: message
            .get("model")
            .and_then(|model| model.as_str())
            .unwrap_or("unknown")
            .to_string(),
        #[cfg(test)]
        tokens: usage.input_tokens
            + usage.output_tokens
            + usage.cache_read_input_tokens
            + usage.cache_creation_input_tokens,
    })
}

/// 解析单行：仅用量事件返回 Some（测试专用：既有入口，语义不变）
#[cfg(test)]
fn parse_line(line: &str) -> Option<ClaudeMsg> {
    match parse_line_classified(line) {
        Parsed::Usage(msg) => Some(msg),
        _ => None,
    }
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct ClaudeIdEntry {
    anonymous: Option<Snapshot>,
    named: HashMap<String, Snapshot>,
    pub seen_ms: i64,
}

impl ClaudeIdEntry {
    /// The effective key may stand for both the anonymous fragment and
    /// a unique request. Keep only their membership after erasure so later
    /// fragments cannot unmerge a removed call into a new named row.
    pub fn redact(&mut self, message: &str, removed: &std::collections::HashSet<String>) -> bool {
        let anonymous = removed.contains(&super::history::fingerprint(&(message, None::<&str>)));
        let single = self.named.len() == 1;
        let mut changed = false;
        let mut covered_fragment = false;
        for (key, snapshot) in &mut self.named {
            if (single && anonymous)
                || removed.contains(&super::history::fingerprint(&(message, Some(key))))
            {
                if let Some(fragment) = &self.anonymous {
                    covered_fragment |= snapshot
                        .parts
                        .iter()
                        .zip(fragment.parts)
                        .all(|(known, part)| *known >= part);
                }
                snapshot.redact();
                changed = true;
            }
        }
        if anonymous || covered_fragment {
            if let Some(snapshot) = &mut self.anonymous {
                snapshot.redact();
                changed = true;
            }
        }
        if changed {
            self.seen_ms = self
                .anonymous
                .iter()
                .chain(self.named.values())
                .map(|s| s.representative.ts_ms)
                .max()
                .unwrap_or_default();
        }
        changed
    }

    pub fn evidence(&self) -> String {
        let mut safe = self.clone();
        for snapshot in safe.anonymous.iter_mut().chain(safe.named.values_mut()) {
            snapshot.representative.model =
                super::history::safe_model(&snapshot.representative.model).to_owned();
        }
        serde_json::to_string(&safe).expect("Claude evidence is serializable")
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Snapshot {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    erased: bool,
    parts: [u64; 4],
    #[serde(default)]
    known: [bool; 4],
    representative: UsageEvent,
    bucket: String,
}

impl Snapshot {
    fn redact(&mut self) {
        self.erased = true;
        self.parts = [0; 4];
        self.known = [false; 4];
        self.bucket.clear();
        self.representative = UsageEvent {
            ts_ms: 0,
            model: String::new(),
            tokens: 0,
            input_total: 0,
            cache_read: 0,
            history: Default::default(),
        };
    }

    fn merge(&mut self, incoming: Self) {
        if self.erased || incoming.erased {
            self.redact();
            return;
        }
        for (known, observed) in self.known.iter_mut().zip(incoming.known) {
            *known |= observed;
        }
        for (part, incoming) in self.parts.iter_mut().zip(incoming.parts) {
            *part = (*part).max(incoming);
        }
        let rank = |event: &UsageEvent| (event.tokens, std::cmp::Reverse(event.ts_ms));
        let mut incoming = incoming;
        if rank(&incoming.representative) > rank(&self.representative)
            || (rank(&incoming.representative) == rank(&self.representative)
                && incoming.representative.model < self.representative.model)
        {
            std::mem::swap(&mut self.representative, &mut incoming.representative);
        }
        if let Some(other) = incoming.representative.history.details {
            let details = self.representative.history.details_mut();
            if details.project.is_none() {
                details.project = other.project;
            }
            if details.agent.is_none() {
                details.agent = other.agent;
            }
        }
    }

    fn contribution(&self) -> Option<(String, UsageEvent)> {
        let tokens = self.parts.into_iter().fold(0u64, u64::saturating_add);
        (tokens > 0).then(|| {
            let mut event = self.representative.clone();
            event.tokens = tokens;
            // The old evidence stored zeros for absent fragments. Only a
            // positive component or a presence bit proves a measurement.
            let part = |i: usize| (self.known[i] || self.parts[i] > 0).then_some(self.parts[i]);
            event.history.input = part(0)
                .zip(part(2))
                .zip(part(3))
                .map(|((input, read), write)| input.saturating_add(read).saturating_add(write));
            event.history.output = part(1);
            event.history.cache = part(2);
            let details = event.history.details_mut();
            details.raw_input = part(0);
            details.cache_write = part(3);
            details.complete = (0..4).all(|i| part(i).is_some());
            (self.bucket.clone(), event)
        })
    }
}

type Contributions = HashMap<Option<String>, (String, UsageEvent)>;

impl ClaudeIdEntry {
    fn absorb(&mut self, msg: ClaudeMsg, bucket: &str) {
        self.seen_ms = self.seen_ms.max(msg.ts_ms);
        let mut history = super::history::Identity::new("claude", "", msg.session.as_deref());
        if let Some((session, agent)) = msg.session.as_deref().zip(msg.agent.as_deref()) {
            history.set_parent(Some(session));
            history.session = Some(super::history::fingerprint(&(session, agent)));
        }
        let details = history.details_mut();
        details.project = msg.project;
        details.agent = msg
            .agent
            .as_deref()
            .and_then(|id| super::dimensions::agent_id("claude", id))
            .or(msg.role);
        let snapshot = Snapshot {
            erased: false,
            known: msg.known,
            parts: msg.parts,
            representative: UsageEvent {
                ts_ms: msg.ts_ms,
                model: super::history::safe_model(&msg.model).to_owned(),
                tokens: msg.parts.into_iter().fold(0u64, u64::saturating_add),
                cache_read: 0,
                input_total: 0,
                history,
            },
            bucket: bucket.to_owned(),
        };
        if let Some(request) = msg.request.as_deref().map(super::history::fingerprint) {
            self.named
                .entry(request)
                .and_modify(|old| old.merge(snapshot.clone()))
                .or_insert(snapshot);
        } else if let Some(old) = &mut self.anonymous {
            old.merge(snapshot);
        } else {
            self.anonymous = Some(snapshot);
        }
    }

    fn contributions(&self) -> Contributions {
        if let Some(anonymous) = &self.anonymous {
            if self.named.len() == 1 {
                let mut merged = anonymous.clone();
                merged.merge(self.named.values().next().unwrap().clone());
                return merged
                    .contribution()
                    .map(|value| (None, value))
                    .into_iter()
                    .collect();
            }
        }
        let mut contributions: Contributions = self
            .named
            .iter()
            .filter_map(|(id, snapshot)| {
                snapshot
                    .contribution()
                    .map(|value| (Some(id.clone()), value))
            })
            .collect();
        if let Some(value) = self
            .anonymous
            .as_ref()
            .filter(|_| self.named.is_empty() || self.ambiguous())
            .and_then(Snapshot::contribution)
        {
            contributions.insert(None, value);
        }
        contributions
    }

    pub fn ambiguous(&self) -> bool {
        self.named.len() > 1
            && self.anonymous.as_ref().is_some_and(|anonymous| {
                !self.named.values().any(|snapshot| {
                    snapshot
                        .parts
                        .iter()
                        .zip(anonymous.parts)
                        .all(|(known, missing)| *known >= missing)
                })
            })
    }
}

pub(super) struct Revision {
    pub before: Option<(String, UsageEvent)>,
    pub after: Option<(String, UsageEvent)>,
}

/// Keep anonymous observations and explicit requests separately. A later
/// request can undo the provisional merge without losing either observation.
pub(super) fn settle_new_lines_counted(
    lines: impl IntoIterator<Item = impl AsRef<str>>,
    ids: &mut HashMap<String, ClaudeIdEntry>,
    bucket: &str,
    restore: impl Fn(&str) -> Option<ClaudeIdEntry>,
) -> (Vec<Revision>, HarnessCounts, Vec<String>) {
    let mut counts = HarnessCounts::default();
    let mut previous = HashMap::new();
    for line in lines {
        match parse_line_classified(line.as_ref()) {
            Parsed::Usage(msg) => {
                counts.lines.usage += 1;
                let id = super::history::fingerprint(&msg.id);
                let entry = ids
                    .entry(id.clone())
                    .or_insert_with(|| restore(&id).unwrap_or_default());
                previous.entry(id).or_insert_with(|| entry.contributions());
                entry.absorb(msg, bucket);
            }
            Parsed::NonUsage => counts.lines.non_usage += 1,
            Parsed::Unrecognized(kind) => counts.unrecognized(kind),
        }
    }
    let mut revisions = Vec::new();
    let mut evidence = Vec::new();
    for (message, mut before) in previous {
        let mut changed = false;
        let identify = |key: &Option<String>, (bucket, mut event): (String, UsageEvent)| {
            event.history.key = super::history::fingerprint(&(&message, key));
            (bucket, event)
        };
        for (key, after) in ids[&message].contributions() {
            let before = before.remove(&key).map(|value| identify(&key, value));
            let after = identify(&key, after);
            if before.as_ref() != Some(&after) {
                revisions.push(Revision {
                    before,
                    after: Some(after),
                });
                changed = true;
            }
        }
        changed |= !before.is_empty();
        revisions.extend(before.into_iter().map(|(key, value)| Revision {
            before: Some(identify(&key, value)),
            after: None,
        }));
        if changed {
            evidence.push(message);
        } else {
            counts.lines.duplicates += 1;
        }
    }
    (revisions, counts, evidence)
}

/// Assert the established cumulative-token differences independently of how
/// the engine moves a contribution between buckets.
#[cfg(test)]
fn settle_new_lines(lines: &[String], ids: &mut HashMap<String, ClaudeIdEntry>) -> Vec<UsageEvent> {
    let mut events = settle_new_lines_counted(lines, ids, super::UNASSIGNED_BUCKET, |_| None)
        .0
        .into_iter()
        .filter_map(|change| {
            let (_, mut event) = change.after?;
            let before = change.before.map_or(0, |(_, event)| event.tokens);
            event.tokens = event.tokens.saturating_sub(before);
            (event.tokens > 0).then_some(event)
        })
        .collect::<Vec<_>>();
    events.sort_by_key(|event| event.ts_ms);
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真实格式 assistant 行（字段组合与 cc-switch fixture 同构）
    fn assistant_line(id: &str, model: &str, tokens: u64, rfc3339: &str) -> String {
        format!(
            r#"{{"type":"assistant","message":{{"id":"{id}","model":"{model}","usage":{{"input_tokens":3,"output_tokens":{tokens},"cache_read_input_tokens":5000,"cache_creation_input_tokens":10000}},"stop_reason":"end_turn"}},"timestamp":"{rfc3339}","sessionId":"session-abc"}}"#
        )
    }

    #[test]
    fn parse_line_reads_real_assistant_fixture() {
        let line = r#"{"type":"assistant","message":{"id":"msg_test123","model":"claude-opus-4-6","usage":{"input_tokens":3,"output_tokens":150,"cache_read_input_tokens":5000,"cache_creation_input_tokens":10000},"stop_reason":"end_turn"},"timestamp":"2026-04-05T12:00:00Z","sessionId":"session-abc"}"#;
        let msg = parse_line(line).expect("真实格式应能解析");
        assert_eq!(msg.id, "msg_test123");
        assert_eq!(msg.model, "claude-opus-4-6");
        // tokens = 3 + 150 + 5000 + 10000
        assert_eq!(msg.tokens, 15153);
        assert_eq!(
            msg.ts_ms,
            chrono::DateTime::parse_from_rfc3339("2026-04-05T12:00:00Z")
                .unwrap()
                .timestamp_millis()
        );
    }

    #[test]
    fn parse_line_skips_non_assistant_and_degenerate_lines() {
        // user / 汇总行不是消耗
        assert!(parse_line(
            r#"{"type":"user","message":{"role":"user","content":"hi"},"timestamp":"2026-04-05T12:00:00Z"}"#
        )
        .is_none());
        assert!(parse_line(r#"{"type":"summary","summary":"s"}"#).is_none());
        // 缺 message.id：无去重键
        assert!(parse_line(
            r#"{"type":"assistant","message":{"model":"m","usage":{"input_tokens":1}},"timestamp":"2026-04-05T12:00:00Z"}"#
        )
        .is_none());
        // 缺 timestamp：无法定位日期
        assert!(parse_line(
            r#"{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":1}}}"#
        )
        .is_none());
        // 坏 JSON
        assert!(parse_line("not json").is_none());
        // 缺 model → unknown；缺 usage → 0 tokens（占位事件仍有活跃意义）
        let msg = parse_line(
            r#"{"type":"assistant","message":{"id":"m2"},"timestamp":"2026-04-05T12:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(msg.model, "unknown");
        assert_eq!(msg.tokens, 0);
    }

    #[test]
    fn settle_dedups_by_id_takes_max_and_diffs_across_batches() {
        let mut ids = HashMap::new();
        // 同一 id 流式重复写三次（100 → 50 → 150）：取最大 150，只出一条
        let batch = [
            assistant_line("msg_1", "claude-opus-4-6", 100, "2026-04-05T12:00:00Z"),
            assistant_line("msg_1", "claude-opus-4-6", 50, "2026-04-05T12:00:01Z"),
            assistant_line("msg_1", "claude-opus-4-6", 150, "2026-04-05T12:00:02Z"),
        ]
        .map(String::from);
        let events = settle_new_lines(&batch, &mut ids);
        assert_eq!(events.len(), 1);
        // tokens = 3 + 150 + 5000 + 10000
        assert_eq!(events[0].tokens, 15153);
        assert_eq!(events[0].model, "claude-opus-4-6");

        // 补写同 id 更大值（200）：只出差额（200-150=50，加上不变的四字段？不——
        // tokens 是四字段之和，input 3 / cache 5000 / cache_creation 10000 恒定，
        // 差额 = (3+200+5000+10000) - (3+150+5000+10000) = 50）
        let batch2 = [assistant_line(
            "msg_1",
            "claude-opus-4-6",
            200,
            "2026-04-05T12:03:00Z",
        )]
        .map(String::from);
        let events2 = settle_new_lines(&batch2, &mut ids);
        assert_eq!(events2.len(), 1);
        assert_eq!(events2[0].tokens, 50);
        assert_eq!(
            events2[0].ts_ms,
            chrono::DateTime::parse_from_rfc3339("2026-04-05T12:03:00Z")
                .unwrap()
                .timestamp_millis()
        );

        // 变小（120）：忽略，不出事件
        let batch3 = [assistant_line(
            "msg_1",
            "claude-opus-4-6",
            120,
            "2026-04-05T12:04:00Z",
        )]
        .map(String::from);
        assert!(settle_new_lines(&batch3, &mut ids).is_empty());

        // 新 id 全额入账；多事件按时间升序
        let batch4 = [
            assistant_line("msg_b", "claude-opus-4-6", 10, "2026-04-05T13:00:00Z"),
            assistant_line("msg_a", "claude-opus-4-6", 20, "2026-04-05T12:00:00Z"),
        ]
        .map(String::from);
        let events4 = settle_new_lines(&batch4, &mut ids);
        assert_eq!(events4.len(), 2);
        assert!(events4[0].ts_ms < events4[1].ts_ms);
    }

    #[test]
    fn auth_token_reads_settings_env() {
        let dir = std::env::temp_dir().join(format!("kcb-claude-auth-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(auth_token(&dir), None); // settings.json 不存在

        std::fs::write(
            dir.join("settings.json"),
            r#"{"env":{"ANTHROPIC_AUTH_TOKEN":"sk-ant-token"},"model":"opus"}"#,
        )
        .unwrap();
        assert_eq!(auth_token(&dir).as_deref(), Some("sk-ant-token"));

        // 空白按未配置
        std::fs::write(
            dir.join("settings.json"),
            r#"{"env":{"ANTHROPIC_AUTH_TOKEN":"  "}}"#,
        )
        .unwrap();
        assert_eq!(auth_token(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn collect_files_walks_projects_recursively() {
        let dir = std::env::temp_dir().join(format!("kcb-claude-files-{}", uuid::Uuid::new_v4()));
        let projects = dir.join("projects");
        let subagents = projects.join("proj-a").join("ses-1").join("subagents");
        let workflows = subagents.join("workflows").join("wf_x");
        std::fs::create_dir_all(&workflows).unwrap();
        std::fs::create_dir_all(projects.join("proj-b")).unwrap();
        std::fs::write(projects.join("proj-b").join("main.jsonl"), "{}").unwrap();
        std::fs::write(subagents.join("agent-1.jsonl"), "{}").unwrap();
        std::fs::write(workflows.join("agent-wf.jsonl"), "{}").unwrap();
        // 非 jsonl 与 projects 外的文件不收
        std::fs::write(projects.join("proj-b").join("notes.txt"), "").unwrap();
        std::fs::write(dir.join("settings.json"), "{}").unwrap();

        let files = collect_files(&dir);
        let names: Vec<&str> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(names, vec!["agent-1.jsonl", "agent-wf.jsonl", "main.jsonl"]);
        // 目录不存在容忍为空
        assert!(collect_files(&dir.join("nonexistent")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
