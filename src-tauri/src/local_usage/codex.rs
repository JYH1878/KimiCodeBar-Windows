//! Codex 本地日志（`~/.codex/sessions/**/*.jsonl` + `archived_sessions/*.jsonl`）解析与归属快照。
//! 由 local_usage.rs 的扫描编排调用；本文件只含纯函数与文件读取，状态归父模块。

use std::path::{Path, PathBuf};

use super::lines::UnrecognizedKind;
use super::state::CodexTotals;
use super::{HarnessCounts, UsageEvent};

/// 归属 key 采集：`auth.json` 的 OPENAI_API_KEY + `config.toml` 当前
/// `model_provider` 段的 `experimental_bearer_token`（去重，任一匹配即归）。
/// OAuth 形态的 Codex 登录两处皆无，自然落未归属（设计内）
pub(super) fn auth_keys(codex_dir: &Path) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    if let Ok(text) = std::fs::read_to_string(codex_dir.join("auth.json")) {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
            if let Some(key) = json.get("OPENAI_API_KEY").and_then(|v| v.as_str()) {
                push_key(&mut keys, key);
            }
        }
    }
    if let Ok(text) = std::fs::read_to_string(codex_dir.join("config.toml")) {
        if let Ok(doc) = text.parse::<toml::Table>() {
            let provider = doc.get("model_provider").and_then(|v| v.as_str());
            if let Some(provider) = provider {
                let section = doc
                    .get("model_providers")
                    .and_then(|v| v.get(provider))
                    .and_then(|v| v.as_table());
                if let Some(token) = section
                    .and_then(|s| s.get("experimental_bearer_token"))
                    .and_then(|v| v.as_str())
                {
                    push_key(&mut keys, token);
                }
            }
        }
    }
    keys
}

fn push_key(keys: &mut Vec<String>, key: &str) {
    let key = key.trim();
    if !key.is_empty() && !keys.iter().any(|k| k == key) {
        keys.push(key.to_string());
    }
}

/// `sessions/` 递归（日期分区 YYYY/MM/DD）+ `archived_sessions/` 递归，排序保证确定性
#[cfg(test)]
fn collect_files(root: &Path) -> Vec<PathBuf> {
    discover(root).0
}

pub(super) fn discover(root: &Path) -> (Vec<PathBuf>, bool) {
    super::engine::logs(
        &[root.join("sessions"), root.join("archived_sessions")],
        false,
    )
}

/// 解析本批新行出账（文件级状态由父模块持有、跨扫描持久；带行分类计数）：
/// - `turn_context` 行刷新该文件当前模型（model 字段按日志原样保留，无则 "unknown"）；
/// - `event_msg`/`token_count` 事件优先用 `info.last_token_usage`（单轮精确值，
///   input+output，缓存与推理为子集）；缺失时用
///   `info.total_token_usage`（累计快照）按该文件上次累计差分（负差/重复快照 = 0）。
///
/// 时间 = 顶层 timestamp（RFC3339）；零 token 事件不出（无计费意义）。行分类口径：
/// - 不含 `event_msg` / `turn_context` 标记的行不解析，按普通非用量事件计（性能：全量
///   首扫不为每行付 JSON 解析代价）；
/// - `token_count` 不带 `info`（回合起始占位）或零 token → 普通非用量事件；
/// - `token_count` 带用量但缺/坏 `timestamp` → 未识别日志（缺时间 / 字段损坏）。
#[cfg(test)]
pub(super) fn settle_new_lines_counted(
    lines: &[String],
    model: &mut Option<String>,
    totals: &mut CodexTotals,
) -> (Vec<UsageEvent>, HarnessCounts) {
    settle_session(lines, model, totals, &mut Default::default())
}

pub(super) fn settle_session(
    lines: impl IntoIterator<Item = impl AsRef<str>>,
    model: &mut Option<String>,
    totals: &mut CodexTotals,
    seen: &mut std::collections::HashMap<String, i64>,
) -> (Vec<UsageEvent>, HarnessCounts) {
    let mut events = Vec::new();
    let mut counts = HarnessCounts::default();
    for line in lines {
        let line = line.as_ref();
        // 快速预过滤：只关心 event_msg(token_count) 与 turn_context，其余行直接跳过
        if !line.contains("session_meta")
            && !line.contains("compacted")
            && !line.contains("\"event_msg\"")
            && !line.contains("\"turn_context\"")
        {
            counts.lines.non_usage += 1;
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            counts.unrecognized(UnrecognizedKind::InvalidJson);
            continue;
        };
        match value
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
        {
            "session_meta" => {
                let meta = &value["payload"];
                if let Some(id) = meta["id"].as_str().filter(|id| !id.is_empty()) {
                    *totals = CodexTotals {
                        session: Some(super::history::fingerprint(id)),
                        parent_session: meta["forked_from_id"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(super::history::fingerprint),
                        ..Default::default()
                    };
                    *model = None;
                }
                totals.project = meta["cwd"]
                    .as_str()
                    .and_then(super::dimensions::Project::directory);
                totals.agent = meta["agent_role"]
                    .as_str()
                    .or_else(|| meta["source"]["subagent"]["thread_spawn"]["agent_role"].as_str())
                    .and_then(|role| super::dimensions::role("codex", role))
                    .or_else(|| {
                        if !meta["source"]["subagent"].is_null() {
                            Some("subagent".into())
                        } else if matches!(meta["source"].as_str(), Some("cli" | "vscode" | "exec"))
                        {
                            Some("main".into())
                        } else {
                            None
                        }
                    });
                if meta["forked_from_id"].is_string() {
                    totals.fork_start = meta["timestamp"]
                        .as_str()
                        .or_else(|| value["timestamp"].as_str())
                        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                        .map(|t| t.timestamp_millis());
                }
                counts.lines.non_usage += 1;
            }
            "compacted" => {
                totals.compacted = true;
                counts.lines.non_usage += 1;
            }
            "turn_context" => {
                if let Some(cwd) = value["payload"]["cwd"].as_str() {
                    totals.project = super::dimensions::Project::directory(cwd);
                }
                if let Some(m) = value
                    .get("payload")
                    .and_then(|p| p.get("model"))
                    .and_then(|v| v.as_str())
                {
                    *model = Some(super::history::safe_model(m).to_owned());
                }
                counts.lines.non_usage += 1;
            }
            "event_msg" => {
                let Some(payload) = value.get("payload") else {
                    counts.lines.non_usage += 1;
                    continue;
                };
                if payload["type"] == "task_started"
                    && totals.fork_start.is_some_and(|start| {
                        payload["started_at"].as_i64().is_some_and(|ts| {
                            // started_at has second precision. For an overlapping second,
                            // require a child envelope or an already replayed baseline.
                            let second = ts.saturating_mul(1000);
                            second >= start
                                || (second.div_euclid(1000) == start.div_euclid(1000)
                                    && (totals.input > 0
                                        || totals.output > 0
                                        || value["timestamp"]
                                            .as_str()
                                            .and_then(|t| {
                                                chrono::DateTime::parse_from_rfc3339(t).ok()
                                            })
                                            .is_some_and(|t| t.timestamp_millis() >= start)))
                        })
                    })
                {
                    totals.fork_start = None;
                }
                if payload.get("type").and_then(|v| v.as_str()) != Some("token_count") {
                    counts.lines.non_usage += 1;
                    continue;
                }
                let Some(info) = payload.get("info").filter(|v| !v.is_null()) else {
                    counts.lines.non_usage += 1;
                    continue;
                };
                let timestamp = value.get("timestamp").and_then(|v| v.as_str());
                let Some(ts_ms) = timestamp
                    .and_then(|t| chrono::DateTime::parse_from_rfc3339(t.trim()).ok())
                    .map(|dt| dt.timestamp_millis())
                else {
                    counts.unrecognized(if timestamp.is_none() {
                        UnrecognizedKind::MissingTime
                    } else {
                        UnrecognizedKind::Malformed
                    });
                    continue;
                };
                let (tokens, input, output, cached) = read_token_parts(info, totals);
                if tokens > 0 && totals.fork_start.is_none() {
                    totals.ordinal += 1;
                    if let Some(session) = &totals.session {
                        let key = super::history::fingerprint(&(
                            "codex",
                            session,
                            totals.ordinal,
                            ts_ms,
                            tokens,
                        ));
                        if seen.insert(key, ts_ms).is_some() {
                            counts.lines.duplicates += 1;
                            continue;
                        }
                    }
                    let mut history = super::history::Identity::new(
                        "codex",
                        &super::history::fingerprint(&(totals.ordinal, ts_ms)),
                        None,
                    );
                    // v20 stores only the fingerprints that v19 computed
                    // when creating each ledger identity.
                    history.session = totals.session.clone();
                    if let Some(session) = &history.session {
                        history.key = super::history::fingerprint(&(session, &history.key));
                    }
                    history.parent = totals.parent_session.clone();
                    history.input = input;
                    history.output = output;
                    history.cache = cached;
                    let details = history.details_mut();
                    details.project = totals.project.clone();
                    details.agent = totals.agent.clone();
                    details.raw_input = input;
                    details.complete = input.is_some() && output.is_some();
                    counts.lines.usage += 1;
                    events.push(UsageEvent {
                        ts_ms,
                        model: model.clone().unwrap_or_else(|| "unknown".to_string()),
                        tokens,
                        // 缓存命中率只统计 Kimi wire 与 ZCode 通道；本通道（Codex）不参与：恒 0/0
                        cache_read: 0,
                        input_total: 0,
                        history,
                    });
                } else {
                    // 零 token 事件不出（无计费意义）
                    counts.lines.non_usage += 1;
                }
            }
            _ => counts.lines.non_usage += 1,
        }
    }
    (events, counts)
}

/// 本批新行出账（测试专用：既有入口，只要事件）
#[cfg(test)]
pub(super) fn settle_new_lines(
    lines: &[String],
    model: &mut Option<String>,
    totals: &mut CodexTotals,
) -> Vec<UsageEvent> {
    settle_new_lines_counted(lines, model, totals).0
}

/// 单个 token_count 事件的 tokens：优先 last_token_usage 输入与输出；
/// 否则 total_token_usage 两字段累计差分（差分基线按分量 max 推进，防快照回退重复计）
#[cfg(test)]
fn read_tokens(info: &serde_json::Value, last: &mut CodexTotals) -> u64 {
    read_token_parts(info, last).0
}

fn read_token_parts(
    info: &serde_json::Value,
    last: &mut CodexTotals,
) -> (u64, Option<u64>, Option<u64>, Option<u64>) {
    let field = |group: &str, key: &str| info.get(group)?.get(key)?.as_u64();
    let input = field("last_token_usage", "input_tokens");
    let output = field("last_token_usage", "output_tokens");
    let ti = field("total_token_usage", "input_tokens");
    let to = field("total_token_usage", "output_tokens");
    // A compaction marker can be followed by either a continuing or a reset counter.
    if let (Some(i), Some(o)) = (ti, to) {
        if (last.compacted && (i < last.input || o < last.output))
            || (i == 0 && o == 0 && input.is_none() && output.is_none())
        {
            last.input = 0;
            last.output = 0;
            last.cached_input = None;
        }
        last.compacted = false;
    }
    let current = CodexTotals {
        input: ti.unwrap_or_else(|| last.input.saturating_add(input.unwrap_or(0))),
        output: to.unwrap_or_else(|| last.output.saturating_add(output.unwrap_or(0))),
        ..Default::default()
    };
    let delta = current.diff(last);
    let di = current.input.saturating_sub(last.input);
    let dout = current.output.saturating_sub(last.output);
    // A missing cumulative cache baseline is not zero after the first
    // observation. Do not assign an earlier turn's cache to this one.
    let previous = last.cached_input.or((last.input == 0).then_some(0));
    let cache_total =
        field("total_token_usage", "cached_input_tokens").filter(|&n| ti.is_some_and(|i| n <= i));
    let reported = field("last_token_usage", "cached_input_tokens");
    let cached = reported.or_else(|| {
        if input.is_some_and(|input| input != di) {
            return None;
        }
        cache_total?.checked_sub(previous?)
    });
    let input_delta = ti.filter(|&i| i >= last.input).map(|_| di);
    let output_delta = to.filter(|&o| o >= last.output).map(|_| dout);
    if current.input > last.input {
        // An out-of-order cache snapshot is not a new lower baseline. If
        // input did advance, wait for a fresh pair of comparable snapshots.
        last.cached_input = match (cache_total, previous) {
            (Some(total), Some(base)) if total < base => None,
            (Some(total), _) => Some(total),
            (None, _) => previous
                .zip(reported)
                .filter(|(_, n)| *n <= di && input.map_or(true, |n| n == di))
                .and_then(|(base, n)| base.checked_add(n)),
        };
    } else if current.input == last.input && previous.is_none() {
        last.cached_input = cache_total;
    }
    last.merge_max(&current);
    if delta == 0 && ti.is_some() && to.is_some() {
        return (0, None, None, None);
    }
    let input = input.or(input_delta);
    let output = output.or(output_delta);
    let cached = cached.filter(|&n| input.is_some_and(|i| n <= i));
    (
        input.unwrap_or(0).saturating_add(output.unwrap_or(0)),
        input,
        output,
        cached,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真实格式 token_count 行（last_token_usage 单轮精确值形态）
    fn token_count_line(
        rfc3339: &str,
        last: Option<&[(&str, u64); 4]>,
        total: Option<&[(&str, u64); 3]>,
    ) -> String {
        let mut info = serde_json::Map::new();
        if let Some(fields) = last {
            info.insert("last_token_usage".into(), fields_json4(fields));
        }
        if let Some(fields) = total {
            info.insert("total_token_usage".into(), fields_json3(fields));
        }
        let payload = serde_json::json!({
            "type": "token_count",
            "info": serde_json::Value::Object(info),
        });
        serde_json::json!({
            "timestamp": rfc3339,
            "type": "event_msg",
            "payload": payload,
        })
        .to_string()
    }

    fn fields_json4(fields: &[(&str, u64); 4]) -> serde_json::Value {
        serde_json::json!({
            fields[0].0: fields[0].1,
            fields[1].0: fields[1].1,
            fields[2].0: fields[2].1,
            fields[3].0: fields[3].1,
        })
    }

    fn fields_json3(fields: &[(&str, u64); 3]) -> serde_json::Value {
        serde_json::json!({
            fields[0].0: fields[0].1,
            fields[1].0: fields[1].1,
            fields[2].0: fields[2].1,
        })
    }

    fn turn_context_line(model: &str) -> String {
        serde_json::json!({
            "timestamp": "2026-05-01T10:00:00.000Z",
            "type": "turn_context",
            "payload": {"model": model, "cwd": "/tmp"},
        })
        .to_string()
    }

    #[test]
    fn continuing_total_after_compaction_and_explicit_zero_reset() {
        let mut totals = CodexTotals::default();
        let snapshot =
            |i| serde_json::json!({"total_token_usage":{"input_tokens":i,"output_tokens":0}});
        assert_eq!(read_tokens(&snapshot(100), &mut totals), 100);
        totals.compacted = true;
        assert_eq!(read_tokens(&snapshot(120), &mut totals), 20);
        assert_eq!(read_tokens(&snapshot(0), &mut totals), 0);
        assert_eq!(read_tokens(&snapshot(5), &mut totals), 5);
    }

    #[test]
    fn partial_last_duplicate_and_compaction() {
        let mut totals = CodexTotals::default();
        let mut model = None;
        let line = |info: serde_json::Value| {
            serde_json::json!({"type":"event_msg","timestamp":"2026-07-27T02:00:00Z","payload":{"type":"token_count","info":info}}).to_string()
        };
        let first = line(
            serde_json::json!({"last_token_usage":{"input_tokens":100},"total_token_usage":{"input_tokens":100,"output_tokens":10}}),
        );
        let reset =
            line(serde_json::json!({"total_token_usage":{"input_tokens":5,"output_tokens":1}}));
        let events = settle_new_lines(
            &[
                first.clone(),
                first,
                r#"{"type":"compacted"}"#.into(),
                reset,
            ],
            &mut model,
            &mut totals,
        );
        assert_eq!(
            events.iter().map(|e| e.tokens).collect::<Vec<_>>(),
            [110, 6]
        );
    }
    #[test]
    fn settle_prefers_last_token_usage_exact_values() {
        let mut model = None;
        let mut totals = CodexTotals::default();
        let lines = vec![
            turn_context_line("gpt-5.4-codex"),
            // last_token_usage：3+150 = 153
            token_count_line(
                "2026-05-01T10:00:01.000Z",
                Some(&[
                    ("input_tokens", 3),
                    ("output_tokens", 150),
                    ("cached_input_tokens", 500),
                    ("reasoning_output_tokens", 40),
                ]),
                // total 快照在场也被忽略（last 优先）
                Some(&[
                    ("input_tokens", 999),
                    ("cached_input_tokens", 0),
                    ("output_tokens", 0),
                ]),
            ),
        ];
        let events = settle_new_lines(&lines, &mut model, &mut totals);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].tokens, 153);
        assert_eq!(events[0].model, "gpt-5.4-codex");
        assert_eq!(
            events[0].ts_ms,
            chrono::DateTime::parse_from_rfc3339("2026-05-01T10:00:01.000Z")
                .unwrap()
                .timestamp_millis()
        );
    }

    #[test]
    fn settle_diffs_total_snapshots_across_events() {
        let mut model = None;
        let mut totals = CodexTotals::default();
        // 只给累计快照：首轮 100+10+50 = 160 全计
        let lines = vec![token_count_line(
            "2026-05-01T10:00:01.000Z",
            None,
            Some(&[
                ("input_tokens", 100),
                ("cached_input_tokens", 10),
                ("output_tokens", 50),
            ]),
        )];
        let events = settle_new_lines(&lines, &mut model, &mut totals);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].tokens, 150);
        assert_eq!(events[0].model, "unknown");

        // 快照推进到 120/10/80：差分 = 20 + 0 + 30 = 50
        let lines2 = vec![token_count_line(
            "2026-05-01T10:00:02.000Z",
            None,
            Some(&[
                ("input_tokens", 120),
                ("cached_input_tokens", 10),
                ("output_tokens", 80),
            ]),
        )];
        let events2 = settle_new_lines(&lines2, &mut model, &mut totals);
        assert_eq!(events2.len(), 1);
        assert_eq!(events2[0].tokens, 50);

        // 重复快照（限流刷新重发）：差分 0，不出事件
        let lines3 = vec![token_count_line(
            "2026-05-01T10:00:03.000Z",
            None,
            Some(&[
                ("input_tokens", 120),
                ("cached_input_tokens", 10),
                ("output_tokens", 80),
            ]),
        )];
        assert!(settle_new_lines(&lines3, &mut model, &mut totals).is_empty());

        // 快照回退（分量变小）：负差丢弃，基线不回退
        let lines4 = vec![token_count_line(
            "2026-05-01T10:00:04.000Z",
            None,
            Some(&[
                ("input_tokens", 50),
                ("cached_input_tokens", 0),
                ("output_tokens", 20),
            ]),
        )];
        assert!(settle_new_lines(&lines4, &mut model, &mut totals).is_empty());
    }

    #[test]
    fn settle_tracks_model_from_turn_context_and_skips_noise() {
        let mut model = None;
        let mut totals = CodexTotals::default();
        let lines = vec![
            // 噪声行：非 event_msg/turn_context
            r#"{"timestamp":"2026-05-01T10:00:00.000Z","type":"session_meta","payload":{"id":"t1"}}"#.to_string(),
            // token_count 但非 event_msg 外壳（直接是别的类型）
            token_count_line("2026-05-01T10:00:01.000Z", Some(&[("input_tokens", 5), ("output_tokens", 5), ("cached_input_tokens", 0), ("reasoning_output_tokens", 0)]), None),
            // user 事件
            r#"{"timestamp":"2026-05-01T10:00:02.000Z","type":"event_msg","payload":{"type":"user_message"}}"#.to_string(),
        ];
        // 无 turn_context：模型 unknown
        let events = settle_new_lines(&lines, &mut model, &mut totals);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].model, "unknown");
        assert_eq!(events[0].tokens, 10);

        // 中途 turn_context 换模型：后续事件用新模型
        let lines2 = vec![
            turn_context_line("glm-4.6"),
            token_count_line(
                "2026-05-01T10:01:00.000Z",
                Some(&[
                    ("input_tokens", 7),
                    ("output_tokens", 1),
                    ("cached_input_tokens", 0),
                    ("reasoning_output_tokens", 0),
                ]),
                None,
            ),
        ];
        let events2 = settle_new_lines(&lines2, &mut model, &mut totals);
        assert_eq!(events2.len(), 1);
        assert_eq!(events2[0].model, "glm-4.6");
    }

    #[test]
    fn auth_keys_reads_json_and_bearer_token() {
        let dir = std::env::temp_dir().join(format!("kcb-codex-auth-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(auth_keys(&dir).is_empty()); // 两个文件都不存在

        std::fs::write(
            dir.join("auth.json"),
            r#"{"OPENAI_API_KEY":"sk-openai-key","tokens":{"id_token":"x"}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("config.toml"),
            r#"
model_provider = "kimi"
[model_providers.kimi]
name = "Kimi"
experimental_bearer_token = "sk-kimi-via-codex"
"#,
        )
        .unwrap();
        let keys = auth_keys(&dir);
        assert_eq!(
            keys,
            vec!["sk-openai-key".to_string(), "sk-kimi-via-codex".to_string()]
        );

        // 两个来源同 key：去重
        std::fs::write(
            dir.join("auth.json"),
            r#"{"OPENAI_API_KEY":"sk-kimi-via-codex"}"#,
        )
        .unwrap();
        assert_eq!(auth_keys(&dir), vec!["sk-kimi-via-codex".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn collect_files_walks_sessions_and_archived() {
        let dir = std::env::temp_dir().join(format!("kcb-codex-files-{}", uuid::Uuid::new_v4()));
        let day = dir.join("sessions").join("2026").join("05").join("01");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::create_dir_all(dir.join("archived_sessions")).unwrap();
        std::fs::write(day.join("rollout-abc.jsonl"), "{}").unwrap();
        std::fs::write(
            dir.join("archived_sessions").join("rollout-old.jsonl"),
            "{}",
        )
        .unwrap();
        // 非 jsonl 不收；config 等顶层文件不收
        std::fs::write(dir.join("config.toml"), "").unwrap();
        std::fs::write(day.join("rollout.xyz"), "").unwrap();

        let files = collect_files(&dir);
        // 排序按全路径字典序：archived_sessions 前于 sessions
        let names: Vec<&str> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(names, vec!["rollout-old.jsonl", "rollout-abc.jsonl"]);
        assert!(collect_files(&dir.join("nonexistent")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
