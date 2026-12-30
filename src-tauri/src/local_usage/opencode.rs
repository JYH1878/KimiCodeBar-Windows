//! OpenCode 本地日志（opencode.db，SQLite 只读）解析与归属快照。
//! 由 local_usage.rs 的扫描编排调用；本文件只含纯函数与数据库读取，状态归父模块。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::state::OpenCodeDbState;
use super::{HarnessCounts, UsageEvent};

/// providerID → key 快照：候选配置目录逐个读，同 id 先到的来源优先。
/// - `auth.json`：`{"<providerID>": {"type":"api","key":"..."}}`，仅认 type=="api"
///   且 key 非空（OAuth 形态自然没有 key，落未归属）；
/// - `opencode.json` 的 `provider.<id>.options.apiKey` 字面值补充，`${...}` 模板跳过
pub(super) fn provider_keys(config_dirs: &[PathBuf]) -> HashMap<String, String> {
    let mut map: HashMap<String, String> = HashMap::new();
    for dir in config_dirs {
        if let Ok(text) = std::fs::read_to_string(dir.join("auth.json")) {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(entries) = value.as_object() {
                    for (id, entry) in entries {
                        let is_api = entry.get("type").and_then(|v| v.as_str()) == Some("api");
                        let key = entry
                            .get("key")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        if is_api {
                            if let Some(key) = key {
                                map.entry(id.clone()).or_insert_with(|| key.to_string());
                            }
                        }
                    }
                }
            }
        }
        if let Ok(text) = std::fs::read_to_string(dir.join("opencode.json")) {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(providers) = value.get("provider").and_then(|v| v.as_object()) {
                    for (id, def) in providers {
                        let Some(api_key) = def
                            .get("options")
                            .and_then(|o| o.get("apiKey"))
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        else {
                            continue;
                        };
                        // 模板引用（${ENV_VAR}）解析不了环境变量，跳过
                        if api_key.starts_with("${") {
                            continue;
                        }
                        map.entry(id.clone()).or_insert_with(|| api_key.to_string());
                    }
                }
            }
        }
    }
    map
}

/// 单库扫描的行分类计数（按消息行计）
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct DbCounts {
    /// 回看的消息行数
    pub failed: bool,
    pub rows: u64,
    /// 非 assistant 消息
    pub non_assistant: u64,
    /// assistant 但尚未完成（写入中）
    pub in_progress: u64,
    /// 已计过的消息 id（跨库副本）
    pub duplicates: u64,
    /// data 不是合法 JSON（字段损坏）
    pub unrecognized: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Observation {
    pub time: i64,
    pub signature: String,
    #[serde(default)]
    enriched: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erased_time: Option<String>,
}

impl Observation {
    pub fn redact(&mut self) {
        self.erased_time = Some(super::history::fingerprint(&self.time));
        self.time = 0;
    }
}

pub(super) struct MessageChange {
    pub id: String,
    pub event: UsageEvent,
    pub provider: Option<String>,
    pub signature: String,
    pub previous: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct BookedMessage {
    pub provider: Option<String>,
    pub bucket: String,
}

/// Aggregate a distinct projection once even when several databases
/// carry it. Each database remains independently revisable.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Copies {
    pub event: UsageEvent,
    accounts: HashMap<String, usize>,
}

impl Copies {
    fn bucket(&self) -> &str {
        if self.accounts.len() == 1 {
            self.accounts.keys().next().unwrap()
        } else {
            super::UNASSIGNED_BUCKET
        }
    }
}

type Contribution = Option<(String, UsageEvent)>;

#[derive(Default)]
pub(super) struct Revisions {
    before: HashMap<String, Contribution>,
}

impl Revisions {
    fn snapshot(&mut self, groups: &HashMap<String, Copies>, key: &str) {
        if !self.before.contains_key(key) {
            self.before.insert(
                key.to_owned(),
                groups
                    .get(key)
                    .map(|g| (g.bucket().to_owned(), g.event.clone())),
            );
        }
    }

    pub fn add(
        &mut self,
        groups: &mut HashMap<String, Copies>,
        key: String,
        bucket: String,
        event: UsageEvent,
    ) {
        self.snapshot(groups, &key);
        let group = match groups.entry(key) {
            std::collections::hash_map::Entry::Vacant(slot) => slot.insert(Copies {
                event,
                accounts: HashMap::new(),
            }),
            std::collections::hash_map::Entry::Occupied(slot) => {
                let old = slot.into_mut();
                if old.event.history.details.is_none() {
                    old.event.history.details = event.history.details;
                } else if let Some(other) = event.history.details {
                    // Copies may have been opened from different paths. Do
                    // not guess the original owner of conflicting metadata.
                    let recorded = old.event.history.details_mut();
                    if recorded.project != other.project {
                        recorded.project = None;
                    }
                    if recorded.agent != other.agent {
                        recorded.agent = None;
                    }
                }
                old
            }
        };
        *group.accounts.entry(bucket).or_default() += 1;
    }

    pub fn remove(&mut self, groups: &mut HashMap<String, Copies>, key: &str, bucket: &str) {
        self.snapshot(groups, key);
        if let Some(group) = groups.get_mut(key) {
            if let Some(copies) = group.accounts.get_mut(bucket) {
                *copies -= 1;
                if *copies == 0 {
                    group.accounts.remove(bucket);
                }
            }
            if group.accounts.is_empty() {
                groups.remove(key);
            }
        }
    }

    pub fn changed_keys(&self) -> impl Iterator<Item = &String> {
        self.before.keys()
    }

    pub fn settle(
        self,
        groups: &HashMap<String, Copies>,
    ) -> impl Iterator<Item = (Contribution, Contribution)> + '_ {
        self.before.into_iter().filter_map(move |(key, before)| {
            let after = groups.get(&key);
            if before
                .as_ref()
                .map(|(bucket, event)| (bucket.as_str(), &event.history.details))
                == after.map(|group| (group.bucket(), &group.event.history.details))
            {
                return None;
            }
            Some((
                before,
                after.map(|g| (g.bucket().to_owned(), g.event.clone())),
            ))
        })
    }
}

impl DbCounts {
    /// 并入 harness 行分类计数
    pub(super) fn fold_into(self, counts: &mut HarnessCounts) {
        counts.lines.non_usage += self.non_assistant + self.in_progress;
        counts.lines.duplicates += self.duplicates;
        counts.lines.unrecognized += self.unrecognized;
    }
}

/// 扫描入口（测试专用：既有签名，只要事件）
#[cfg(test)]
pub(super) fn scan_db(
    db_path: &Path,
    state: &mut OpenCodeDbState,
) -> Vec<(UsageEvent, Option<String>)> {
    let bucket = super::UNASSIGNED_BUCKET;
    let mut revisions = Revisions::default();
    let mut events = Vec::new();
    for change in scan_db_counted(db_path, state).0 {
        if let Some(old) = change.previous {
            revisions.remove(&mut state.test_copies, &old, bucket);
        }
        events.push((change.event.clone(), change.provider));
        revisions.add(
            &mut state.test_copies,
            change.signature,
            bucket.into(),
            change.event,
        );
    }
    // Each database message has a distinct signature in this single-db test entry point.
    events
}

fn message_tokens(value: &serde_json::Value) -> Option<u64> {
    let t = value.as_object()?;
    if !t.contains_key("input") && !t.contains_key("output") {
        return None;
    }
    if t.get("cache").is_some_and(|v| !v.is_object()) {
        return None;
    }
    let mut sum = 0u64;
    for field in [
        t.get("input"),
        t.get("output"),
        t.get("reasoning"),
        value["cache"].get("read"),
        value["cache"].get("write"),
    ]
    .into_iter()
    .flatten()
    {
        sum = sum.checked_add(field.as_u64()?)?;
    }
    Some(sum)
}

#[cfg(test)]
pub(super) fn scan_db_counted(
    db_path: &Path,
    state: &mut OpenCodeDbState,
) -> (Vec<MessageChange>, DbCounts) {
    scan_db_with_evidence(db_path, state, |_| None)
}

/// 扫单个 opencode.db（只读打开 + PRAGMA query_only=ON 双保险），带行分类计数：
/// 查 `message` 表新增行和未完成行（升序），只计
/// `data.role=="assistant"` 且有 `time.completed` 的行；tokens =
/// `tokens.input+output+reasoning+cache.read+cache.write`；时间 = `time_created`
/// 列（epoch 毫秒）；模型 = `data.modelID`（缺省 unknown）。
/// 已计 id 进去重集（跨库副本不双计），水位推到本批最大 time_created。
/// 任何失败（表不存在/库损坏/占用）报告读取失败——下次扫描重试。
/// 行分类：非 assistant / 未完成 / 已计 → 普通非用量或重复；data 不是合法 JSON → 未识别
pub(super) fn scan_db_with_evidence(
    db_path: &Path,
    state: &mut OpenCodeDbState,
    restore: impl Fn(&str) -> Option<(Observation, BookedMessage)>,
) -> (Vec<MessageChange>, DbCounts) {
    let mut out = Vec::new();
    let mut counts = DbCounts {
        failed: true,
        ..Default::default()
    };
    let Ok(conn) =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return (out, counts);
    };
    // One read snapshot for the cursor check and both indexed lookups.
    if conn
        .execute_batch("PRAGMA query_only = ON; BEGIN;")
        .is_err()
    {
        return (out, counts);
    }
    let file = super::tail::open_ident(db_path).and_then(|(id, _)| id.strong());
    let mut high = if file == state.file { state.rowid } else { 0 };
    let mut anchor = (high > 0).then(|| state.anchor.clone()).flatten();
    if let Some(id) = &anchor {
        let valid = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM message WHERE rowid=?1 AND id=?2)",
            rusqlite::params![high, id],
            |r| r.get::<_, bool>(0),
        );
        match valid {
            Ok(true) => {}
            Ok(false) => {
                high = 0;
                anchor = None;
            }
            Err(_) => return (out, counts),
        }
    }
    let session = if conn
        .column_exists(None, "message", "session_id")
        .unwrap_or(false)
    {
        "session_id"
    } else {
        "NULL"
    };
    let parent = if session == "session_id"
        && conn
            .column_exists(None, "session", "parent_id")
            .unwrap_or(false)
    {
        "(SELECT s.parent_id FROM session s WHERE s.id=message.session_id)"
    } else {
        "NULL"
    };
    let directory = if session == "session_id"
        && conn
            .column_exists(None, "session", "directory")
            .unwrap_or(false)
    {
        "(SELECT s.directory FROM session s WHERE s.id=message.session_id AND typeof(s.directory)='text')"
    } else {
        "NULL"
    };
    let previous_high = high;
    let split = high.saturating_sub(128).max(0);
    let start = state.sweep.clamp(0, split);
    let end = start.saturating_add(512).min(split);
    let revisit = (start + 1..=end)
        .chain(split + 1..=high)
        .collect::<Vec<_>>();
    let Ok(mut stmt) = conn.prepare(&format!(
        "SELECT id, time_created, data, rowid,{session},{parent},{directory} FROM message
         WHERE rowid > ?1
         UNION ALL SELECT id, time_created, data, rowid,{session},{parent},{directory} FROM message
         WHERE rowid<=?1 AND rowid IN (
             SELECT rowid FROM message WHERE id IN (SELECT value FROM json_each(?2))
             UNION SELECT value FROM json_each(?3)
         )
         ORDER BY time_created ASC, id ASC"
    )) else {
        return (out, counts);
    };
    let Ok(rows) = stmt.query_map(
        rusqlite::params![
            high,
            serde_json::to_string(&state.pending.keys().collect::<Vec<_>>()).unwrap(),
            serde_json::to_string(&revisit).unwrap()
        ],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
            ))
        },
    ) else {
        return (out, counts);
    };

    let mut watermark = state.watermark_ms;
    let mut observations = std::collections::HashMap::new();

    for row in rows {
        let Ok((id, time_created, data, rowid, session, parent, directory)) = row else {
            return (out, counts);
        };
        if rowid > high {
            high = rowid;
            anchor = Some(id.clone());
        }
        let pending = state.pending.remove(&id).is_some();
        let observed_id = super::history::fingerprint(&id);
        let mut restored = false;
        if !state.observations.contains_key(&observed_id) {
            if let Some((observed, booked)) = restore(&observed_id) {
                state.observations.insert(observed_id.clone(), observed);
                state.booked.insert(observed_id.clone(), booked);
                restored = true;
            }
        }
        if state
            .observations
            .get(&observed_id)
            .and_then(|old| old.erased_time.as_ref())
            .is_some_and(|proof| proof == &super::history::fingerprint(&time_created))
        {
            counts.duplicates += 1;
            continue;
        }
        let previous = (previous_high > 0 || restored)
            .then(|| state.observations.get(&observed_id))
            .flatten()
            .filter(|old| old.time == time_created);
        if rowid <= previous_high && previous.is_none() && !pending {
            continue;
        }
        counts.rows += 1;
        if time_created > watermark {
            watermark = time_created;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&data) else {
            state.pending.insert(id, time_created);
            counts.unrecognized += 1;
            continue;
        };
        match value.get("role").and_then(|v| v.as_str()) {
            Some("assistant") => {}
            Some("user" | "system" | "tool") => {
                counts.non_assistant += 1;
                continue;
            }
            _ => {
                state.pending.insert(id, time_created);
                counts.unrecognized += 1;
                continue;
            }
        }
        // 只有完成的消息才计（time.completed 存在且 > 0）；未完成 = 写入中
        if value["time"]
            .get("completed")
            .is_some_and(|v| !v.is_null() && !v.is_number())
        {
            state.pending.insert(id, time_created);
            counts.unrecognized += 1;
            continue;
        }
        let completed = value
            .get("time")
            .and_then(|t| t.get("completed"))
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        if completed <= 0.0 {
            state.pending.insert(id, time_created);
            counts.in_progress += 1;
            continue;
        }
        let Some(tokens) = message_tokens(&value["tokens"]) else {
            state.pending.insert(id, time_created);
            counts.unrecognized += 1;
            continue;
        };
        let provider = value
            .get("providerID")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        // A copied message preserves its session, creation time and counters.
        // An ID collision alone is insufficient evidence of a copy.
        let session = session.filter(|s| !s.is_empty());
        let identity = super::history::fingerprint(&(
            &id,
            session
                .clone()
                .unwrap_or_else(|| super::tail::path_key(db_path)),
            time_created,
            &provider,
            &value["modelID"],
            &value["tokens"],
        ));
        if let Some(old) = state
            .observations
            .get(&observed_id)
            .filter(|old| old.enriched && old.signature == identity)
        {
            if previous_high == 0 {
                observations.insert(observed_id, old.clone());
            }
            counts.duplicates += 1;
            continue;
        }
        // Keep every valid observation, including copies of an already
        // booked row. The engine settles cross-database changes together.
        let previous = previous.map(|old| old.signature.clone());
        observations.insert(
            observed_id.clone(),
            Observation {
                time: time_created,
                signature: identity.clone(),
                enriched: true,
                erased_time: None,
            },
        );
        let mut history = super::history::Identity::new(
            "opencode",
            &super::history::fingerprint(&identity),
            session.as_deref(),
        );
        history.set_parent(parent.as_deref());
        history.input = value["tokens"]["input"].as_u64();
        history.output = value["tokens"]["output"].as_u64();
        history.cache = value["tokens"]["cache"]["read"].as_u64();
        let input = history.input;
        let io_known = input.is_some() && history.output.is_some() && history.cache.is_some();
        let details = history.details_mut();
        details.raw_input = input;
        details.cache_write = value["tokens"]["cache"]["write"].as_u64();
        details.reasoning = value["tokens"]["reasoning"].as_u64();
        details.complete = io_known && details.cache_write.is_some() && details.reasoning.is_some();
        details.project = value["path"]["cwd"]
            .as_str()
            .or(directory.as_deref())
            .and_then(super::dimensions::Project::directory);
        details.agent = value["agent"]
            .as_str()
            .and_then(|name| super::dimensions::role("opencode", name))
            .or_else(|| {
                parent
                    .as_deref()
                    .filter(|p| !p.is_empty())
                    .map(|_| "subagent".into())
            });
        out.push(MessageChange {
            id: observed_id,
            signature: identity,
            previous,
            event: UsageEvent {
                ts_ms: time_created,
                model: super::history::safe_model(value["modelID"].as_str().unwrap_or("unknown"))
                    .to_owned(),
                tokens,
                // 缓存命中率只统计 Kimi wire 与 ZCode 通道；本通道（OpenCode）不参与：恒 0/0
                cache_read: 0,
                input_total: 0,
                history,
            },
            provider,
        });
    }
    counts.failed = counts.unrecognized > 0;
    state.file = file;
    state.anchor = anchor;
    state.rowid = high;
    state.sweep = if end == split { 0 } else { end };
    if previous_high == 0 {
        state.observations.clear();
    }
    state.observations.extend(observations);
    state.watermark_ms = watermark;
    (out, counts)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 建一个真实 schema 的 opencode.db 并插行（data 为 message 表 JSON 原文）
    fn build_db(dir: &Path, rows: &[(i64, &str)]) -> PathBuf {
        let db = dir.join("opencode.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "CREATE TABLE message (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                time_created INTEGER NOT NULL,
                time_updated INTEGER,
                data TEXT NOT NULL
            )",
            [],
        )
        .unwrap();
        for (idx, (ts, data)) in rows.iter().enumerate() {
            conn.execute(
                "INSERT INTO message (id, session_id, time_created, time_updated, data)
                 VALUES (?1, ?2, ?3, ?3, ?4)",
                rusqlite::params![format!("msg_{idx}"), "ses_1", ts, data],
            )
            .unwrap();
        }
        db
    }

    fn assistant_data(model: &str, provider: &str, tokens: u64) -> String {
        serde_json::json!({
            "role": "assistant",
            "providerID": provider,
            "modelID": model,
            "tokens": {"input": tokens - 10, "output": 5, "reasoning": 3, "cache": {"read": 1, "write": 1}},
            "time": {"created": 1, "completed": 2},
        })
        .to_string()
    }

    #[test]
    fn scan_db_counts_completed_assistant_rows() {
        let dir = std::env::temp_dir().join(format!("kcb-oc-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ts = 1_800_000_000_000i64;
        let db = build_db(
            &dir,
            &[
                (ts, &assistant_data("kimi-k3", "kimi", 100)), // tokens = 90+5+3+1+1 = 100
                (ts + 1, r#"{"role":"user","tokens":{"input":1}}"#), // 非助理：跳过
                (ts + 2, r#"{"role":"assistant","time":{"created":1}}"#), // 未完成：跳过
            ],
        );
        let mut state = OpenCodeDbState::default();
        let events = scan_db(&db, &mut state);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0.tokens, 100);
        assert_eq!(events[0].0.model, "kimi-k3");
        assert_eq!(events[0].0.ts_ms, ts);
        assert_eq!(events[0].1.as_deref(), Some("kimi"));
        assert_eq!(state.watermark_ms, ts + 2);
        assert_eq!(state.test_copies.len(), 1); // 只有计入的进去重集

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_db_watermark_and_dedup_across_scans() {
        let dir = std::env::temp_dir().join(format!("kcb-oc2-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let base = 1_800_000_000_000i64;
        let db = build_db(&dir, &[(base, &assistant_data("kimi-k3", "kimi", 50))]);
        let mut state = OpenCodeDbState::default();
        let first = scan_db(&db, &mut state);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].0.tokens, 50);

        // 无新行：二次扫描为空（水位之后无行）
        assert!(scan_db(&db, &mut state).is_empty());

        // 追加一条更新的消息（同库）：只增量这一条
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute(
                "INSERT INTO message (id, session_id, time_created, time_updated, data)
                 VALUES ('msg_new', 'ses_1', ?1, ?1, ?2)",
                rusqlite::params![base + 60_000, assistant_data("glm-4.6", "glm", 30)],
            )
            .unwrap();
        }
        let second = scan_db(&db, &mut state);
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].0.model, "glm-4.6");
        assert_eq!(second[0].1.as_deref(), Some("glm"));

        // 在重叠窗内（水位 - 5min）补一条更早时间戳的新消息：水位回看能捡到，id 去重不影响新 id
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute(
                "INSERT INTO message (id, session_id, time_created, time_updated, data)
                 VALUES ('msg_late', 'ses_1', ?1, ?1, ?2)",
                rusqlite::params![base + 10_000, assistant_data("kimi-k3", "kimi", 20)],
            )
            .unwrap();
        }
        let third = scan_db(&db, &mut state);
        assert_eq!(third.len(), 1);
        assert_eq!(third[0].0.tokens, 20);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_db_tolerates_missing_table_and_garbage() {
        let dir = std::env::temp_dir().join(format!("kcb-oc3-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // 无 message 表的空库：空结果
        let db = dir.join("opencode.db");
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute("CREATE TABLE other (x)", []).unwrap();
        }
        let mut state = OpenCodeDbState::default();
        assert!(scan_db(&db, &mut state).is_empty());
        // 坏 JSON 的 data 行容忍跳过
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute(
                "CREATE TABLE message (
                    id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
                    time_created INTEGER NOT NULL, time_updated INTEGER, data TEXT NOT NULL
                )",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO message (id, session_id, time_created, time_updated, data)
                 VALUES ('m1', 's', 100, 100, 'not json')",
                [],
            )
            .unwrap();
        }
        assert!(scan_db(&db, &mut state).is_empty());
        // 文件不存在：空结果
        let mut state2 = OpenCodeDbState::default();
        assert!(scan_db(&dir.join("nope.db"), &mut state2).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn provider_keys_reads_auth_json_then_opencode_json() {
        let dir = std::env::temp_dir().join(format!("kcb-oc4-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("auth.json"),
            r#"{
                "kimi": {"type": "api", "key": "sk-kimi-oc"},
                "oauth-provider": {"type": "oauth", "key": "should-not-count"},
                "empty": {"type": "api", "key": "  "}
            }"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("opencode.json"),
            r#"{
                "provider": {
                    "kimi": {"options": {"apiKey": "sk-ignored-auth-wins"}},
                    "glm": {"options": {"apiKey": "sk-glm-literal"}},
                    "tmpl": {"options": {"apiKey": "${SOME_ENV}"}}
                }
            }"#,
        )
        .unwrap();

        let map = provider_keys(std::slice::from_ref(&dir));
        assert_eq!(map.get("kimi").map(String::as_str), Some("sk-kimi-oc"));
        assert_eq!(map.get("glm").map(String::as_str), Some("sk-glm-literal"));
        assert!(!map.contains_key("oauth-provider"));
        assert!(!map.contains_key("empty"));
        assert!(!map.contains_key("tmpl"));

        // 目录为空 / 文件缺失：空 map
        let empty_dir = std::env::temp_dir().join(format!("kcb-oc5-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&empty_dir).unwrap();
        assert!(provider_keys(std::slice::from_ref(&empty_dir)).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&empty_dir);
    }
}
