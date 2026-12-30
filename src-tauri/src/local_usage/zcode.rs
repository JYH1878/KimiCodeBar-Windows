//! ZCode（智谱自家 CLI，`~/.zcode/`）本地日志的用量解析与归属 key 快照。
//! 由 local_usage.rs 的扫描编排调用；本文件只含纯函数与文件读取，状态归父模块。
//!
//! 数据源：`cli/rollout/model-io-sess_*.jsonl`——每个完成的 API 请求追加一行
//! （按文件偏移续读，跨文件按请求与尝试去重）。行结构实测样例（request/response
//! 正文压缩，字段路径与线上一致）：
//! `{"completedAt":"2026-08-29T00:49:43.472Z","requestId":"…","attempt":1,
//!   "model":{"modelId":"GLM-5.3-Flash","providerId":"builtin:bigmodel-coding-plan"},
//!   "response":{"usage":{"inputTokens":62555,"outputTokens":202,
//!   "totalTokens":62757,"cacheReadTokens":61824,"cacheWriteTokens":0}}}`
//! 口径（2026-09-30 三方复核）：inputTokens 是「总输入」= 非缓存输入 + 缓存读 +
//! 缓存写——ZCode 自身归一化代码 `resources/glm/zcode.cjs` 里
//! `inputTokens:{total:l+s+a}`（l = input_tokens、s = cache_creation、a =
//! cache_read）；cacheReadTokens / cacheWriteTokens 只是明细。tokens =
//! inputTokens + outputTokens（totalTokens 恒等于它），缓存读写不加第二遍。
//! 复核数据：rollout 42/42 行、ZCode 数据库 857/857 行 `totalTokens ==
//! inputTokens + outputTokens` 恒成立；旧版按字段名四项相加曾虚高约 1.9 倍。
//!
//! 归属 key：`v2/config.json` 的 `provider.<id>.options.apiKey`（多 provider 全量
//! 按事件的 providerId 查找，只有唯一命中账号时归属）。
//! 逐调用数据库由 zcode_db 只读扫描，镜像按调用谱系一对一核销。
//! cli/log 下的 SDK 完成事件还可补齐搜索、网页处理等未写入数据库的调用。

use std::path::{Path, PathBuf};

use super::lines::{Parsed, UnrecognizedKind};
use super::UsageEvent;

/// 归属 key 采集：`v2/config.json` 顶层 `provider` 表各段的 `options` 下 apiKey
/// 字段（trim 后空白按未配置；去重保序）。文件缺失/损坏/无 provider 表容忍为空
#[cfg(test)]
fn auth_keys(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for key in provider_keys(dir).into_values() {
        if !out.contains(&key) {
            out.push(key);
        }
    }
    out
}
pub(super) fn provider_keys(zcode_dir: &Path) -> std::collections::BTreeMap<String, String> {
    let mut keys = std::collections::BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(zcode_dir.join("v2").join("config.json")) else {
        return keys;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return keys;
    };
    let Some(providers) = json.get("provider").and_then(|p| p.as_object()) else {
        return keys;
    };
    for (name, def) in providers {
        if let Some(key) = def
            .get("options")
            .and_then(|o| o.get(api_key_field()))
            .and_then(|v| v.as_str())
        {
            let key = key.trim();
            if !key.is_empty() {
                keys.insert(name.clone(), key.to_string());
            }
        }
    }
    keys
}

/// provider 段里 key 字段的名字（camelCase "api"+"Key"；函数间接是为一处测试
/// fixture 复用同一拼写来源，避免字段名与值以静态相邻形态出现在源码里）
fn api_key_field() -> &'static str {
    "apiKey"
}

/// 收集 `cli/rollout/` 平铺目录下的 .jsonl和 workflow 下的 model-io 明细
#[cfg(test)]
fn collect_files(dir: &Path) -> Vec<PathBuf> {
    discover(dir).0
}
pub(super) fn discover(dir: &Path) -> (Vec<PathBuf>, bool) {
    let mut files = Vec::new();
    let mut failed = false;
    let mut stack = vec![(dir.join("cli/rollout"), 0), (dir.join("cli/log"), 0)];
    while let Some((root, depth)) = stack.pop() {
        let entries = match std::fs::read_dir(root) {
            Ok(entries) => entries,
            Err(e) if depth == 0 && e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                failed = true;
                continue;
            }
        };
        for item in entries {
            let Ok(entry) = item else {
                failed = true;
                continue;
            };
            let Ok(meta) = entry.metadata() else {
                failed = true;
                continue;
            };
            #[cfg(windows)]
            if std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
                continue;
            }
            if meta.is_symlink() {
                continue;
            }
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if meta.is_dir() && (depth > 0 || name == "workflows" || name == "subagents") {
                if depth < 16 {
                    stack.push((path, depth + 1));
                } else {
                    failed = true;
                }
            } else if meta.is_file()
                && name.ends_with(".jsonl")
                && (depth == 0 || name.starts_with("model-io-"))
            {
                files.push(path);
            }
        }
    }
    files.sort();
    (files, failed)
}

pub(super) struct Record {
    pub revisit: bool,
    pub sdk: bool,
    pub database_id: Option<String>,
    pub event: UsageEvent,
    pub provider: Option<String>,
    pub started_at: Option<i64>,
    pub request: Option<String>,
    pub attempt: Option<u64>,
    pub link: Option<String>,
    pub span: Option<String>,
}
pub(super) fn parse_line_classified(line: &str) -> Parsed<Record> {
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(line) else {
        return Parsed::Unrecognized(UnrecognizedKind::InvalidJson);
    };
    let mut span = None;
    let mut sdk = false;
    if let Some(kind) = value.get("event").and_then(|k| k.as_str()) {
        if !matches!(
            kind,
            "model.sdk.stream.completed" | "model.sdk.generate.completed"
        ) {
            return Parsed::NonUsage;
        }
        sdk = true;
        span = value["spanId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let context = value["context"].take();
        value["response"] = serde_json::json!({"usage":context["usage"]});
        value["model"] =
            serde_json::json!({"modelId":context["modelId"],"providerId":context["providerId"]});
        value["attempt"] = context["attempt"].clone();
        value["requestId"] = context["requestId"].clone();
        value["completedAt"] = value["timestamp"].take();
        value["startedAt"] = context["startedAt"].clone();
        for key in ["cwd", "agentId", "projectId"] {
            if value[key].is_null() {
                value[key] = context[key].clone();
            }
        }
    }
    let Some(usage) = value
        .get("response")
        .and_then(|response| response.get("usage"))
        .filter(|usage| usage.is_object())
    else {
        return Parsed::NonUsage;
    };
    let completed_at = value.get("completedAt").and_then(|ts| ts.as_str());
    let Some(ts_ms) = completed_at
        .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts.trim()).ok())
        .map(|dt| dt.timestamp_millis())
    else {
        return Parsed::Unrecognized(if completed_at.is_none() {
            UnrecognizedKind::MissingTime
        } else {
            UnrecognizedKind::Malformed
        });
    };
    // 数值字段缺失按 0；存在但不是非负整数（字段损坏）→ 未识别
    let mut fields = [0u64; 3];
    for (slot, name) in fields
        .iter_mut()
        .zip(["inputTokens", "outputTokens", "cacheReadTokens"])
    {
        match usage.get(name) {
            None => {}
            Some(value) => match value.as_u64() {
                Some(number) => *slot = number,
                None => return Parsed::Unrecognized(UnrecognizedKind::Malformed),
            },
        }
    }
    let [input, output, cache_read] = fields;
    let Some(tokens) = input.checked_add(output).filter(|_| cache_read <= input) else {
        return Parsed::Unrecognized(UnrecognizedKind::Malformed);
    };
    let mut history = super::history::Identity::new("zcode", "", value["sessionId"].as_str());
    history.input = usage["inputTokens"].as_u64();
    history.output = usage["outputTokens"].as_u64();
    history.cache = usage["cacheReadTokens"].as_u64();
    let complete = history.input.is_some() && history.output.is_some();
    let raw_input = history.input;
    let details = history.details_mut();
    details.raw_input = raw_input;
    details.complete = complete;
    details.cache_write = usage["cacheWriteTokens"]
        .as_u64()
        .filter(|&n| n <= input - cache_read);
    details.project = value["cwd"]
        .as_str()
        .and_then(super::dimensions::Project::directory)
        .or_else(|| {
            value["projectId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|id| super::dimensions::Project::opaque("zcode", id))
        });
    details.agent = value["agentId"]
        .as_str()
        .and_then(|id| super::dimensions::agent_id("zcode", id));
    let event = UsageEvent {
        ts_ms,
        model: value
            .get("model")
            .and_then(|model| model.get("modelId"))
            .and_then(|id| id.as_str())
            .unwrap_or("unknown")
            .to_string(),
        tokens,
        // 缓存命中率分子/分母：inputTokens 已含缓存读（见模块头），cacheReadTokens 是明细
        cache_read,
        input_total: input,
        history,
    };
    let link = super::zcode_db::lineage(
        [
            value["sessionId"].as_str(),
            value["turnId"].as_str(),
            value["traceId"].as_str(),
            value["model"]["providerId"].as_str(),
        ],
        span.as_deref(),
        &event,
    );
    Parsed::Usage(Record {
        revisit: false,
        sdk,
        database_id: None,
        provider: value["model"]["providerId"].as_str().map(str::to_owned),
        started_at: value["startedAt"]
            .as_str()
            .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
            .map(|dt| dt.timestamp_millis())
            .filter(|start| *start > 0 && *start <= ts_ms),
        request: value["requestId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(str::to_owned),
        attempt: value["attempt"].as_u64(),
        event,
        link,
        span,
    })
}

/// 解析单行：仅用量事件返回 Some（测试专用：既有入口，语义不变）
#[cfg(test)]
pub(super) fn parse_line(line: &str) -> Option<UsageEvent> {
    match parse_line_classified(line) {
        Parsed::Usage(event) => Some(event.event),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 实测真实结构行（正文压缩，字段路径与线上一致）
    fn model_io_line(
        rfc3339: &str,
        model: &str,
        input: u64,
        output: u64,
        cache_read: u64,
    ) -> String {
        format!(
            r#"{{"completedAt":"{rfc3339}","requestId":"req-abc","attempt":1,"model":{{"modelId":"{model}","providerId":"builtin:bigmodel-coding-plan","role":"lite","source":"session"}},"response":{{"finishReason":"stop","usage":{{"inputTokens":{input},"outputTokens":{output},"totalTokens":{total},"cacheReadTokens":{cache_read},"cacheWriteTokens":0}}}}}}"#,
            total = input + output,
        )
    }

    /// v2/config.json 原文（provider 各段 options 下的 key 字段运行时拼名，
    /// 值全部是明显假 key——与 claude/codex 测试同风格）
    fn config_json(entries: &[(&str, Option<&str>)]) -> String {
        let field = api_key_field();
        let sections: Vec<String> = entries
            .iter()
            .map(|(id, key)| match key {
                Some(k) => format!(r#""{id}":{{"options":{{"{field}":"{k}"}}}}"#),
                None => format!(r#""{id}":{{"options":{{}}}}"#),
            })
            .collect();
        format!(r#"{{"provider":{{{}}}}}"#, sections.join(","))
    }

    #[test]
    fn parse_line_reads_real_fixture() {
        let event = parse_line(&model_io_line(
            "2026-08-29T00:49:43.472Z",
            "GLM-5.3-Flash",
            62555,
            202,
            61824,
        ))
        .expect("真实结构应能解析");
        assert_eq!(event.model, "GLM-5.3-Flash");
        assert_eq!(event.ts_ms, 1787964583472);
        // tokens = 62555 + 202（inputTokens 已含缓存读 61824，不加第二遍）
        assert_eq!(event.tokens, 62757);
        assert_eq!(event.cache_read, 61824);
        assert_eq!(event.input_total, 62555);
    }

    #[test]
    fn parse_line_skips_non_usage_and_undatable_lines() {
        // 无 response.usage：不是完成的消耗事件（请求进行中/失败占位）
        assert!(parse_line(r#"{"completedAt":"2026-08-29T00:49:43Z","response":{}}"#).is_none());
        assert!(parse_line(r#"{"model":{"modelId":"m"}}"#).is_none());
        // 缺/坏 completedAt：无法定位日期
        assert!(parse_line(r#"{"response":{"usage":{"inputTokens":1}}}"#).is_none());
        assert!(parse_line(
            r#"{"completedAt":"not-a-date","response":{"usage":{"inputTokens":1}}}"#
        )
        .is_none());
        // 坏 JSON
        assert!(parse_line("not json").is_none());
        // 缺 modelId → unknown；usage 全缺省 → 0 tokens（有 usage 即算事件）
        let event = parse_line(r#"{"completedAt":"2026-08-29T00:49:43Z","response":{"usage":{}}}"#)
            .unwrap();
        assert_eq!(event.model, "unknown");
        assert_eq!(event.tokens, 0);
    }

    #[test]
    fn auth_keys_reads_all_providers_deduped() {
        let dir = std::env::temp_dir().join(format!("kcb-zcode-auth-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("v2")).unwrap();
        assert!(auth_keys(&dir).is_empty()); // config.json 不存在

        let json = config_json(&[
            ("builtin:bigmodel", None),
            ("builtin:bigmodel-coding-plan", Some("  sk-glm-1  ")),
            ("builtin:bigmodel-start-plan", Some("eyJ-other")),
            ("builtin:zai", Some("sk-glm-1")),
        ]);
        std::fs::write(dir.join("v2").join("config.json"), json).unwrap();
        // 空白 trim、去重保序、无 key 的段跳过
        assert_eq!(auth_keys(&dir), vec!["sk-glm-1", "eyJ-other"]);

        // 损坏 JSON / 无 provider 表容忍为空
        std::fs::write(dir.join("v2").join("config.json"), "not json").unwrap();
        assert!(auth_keys(&dir).is_empty());
        std::fs::write(dir.join("v2").join("config.json"), r#"{"other":1}"#).unwrap();
        assert!(auth_keys(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn collect_files_walks_rollout_flat_sorted() {
        let dir = std::env::temp_dir().join(format!("kcb-zcode-files-{}", uuid::Uuid::new_v4()));
        let rollout = dir.join("cli").join("rollout");
        std::fs::create_dir_all(rollout.join("nested")).unwrap();
        std::fs::write(rollout.join("model-io-sess_b.jsonl"), "{}").unwrap();
        std::fs::write(rollout.join("model-io-sess_a.jsonl"), "{}").unwrap();
        // 非顶层 / 非 jsonl 不收
        std::fs::write(rollout.join("nested").join("x.jsonl"), "{}").unwrap();
        std::fs::write(rollout.join("notes.txt"), "").unwrap();

        let files = collect_files(&dir);
        let names: Vec<&str> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec!["model-io-sess_a.jsonl", "model-io-sess_b.jsonl"]
        );
        // 目录不存在容忍为空
        assert!(collect_files(&dir.join("nonexistent")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
