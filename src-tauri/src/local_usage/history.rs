//! Durable history of the effective usage emitted by the local scanner.

use std::{
    cell::Cell,
    path::{Path, PathBuf},
};

use chrono::{NaiveDate, TimeZone};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{state::ScanState, UsageEvent};

pub(super) fn fingerprint(value: &(impl Serialize + ?Sized)) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(serde_json::to_vec(value).expect("usage identity is serializable"));
    let mut encoded = String::with_capacity(64);
    for byte in digest {
        encoded.push(char::from(HEX[(byte >> 4) as usize]));
        encoded.push(char::from(HEX[(byte & 15) as usize]));
    }
    encoded
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Identity {
    pub source: String,
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_alias: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_proof: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache: Option<u64>,
}

impl Identity {
    pub fn new(source: &str, key: &str, session: Option<&str>) -> Self {
        Self {
            source: source.to_owned(),
            key: key.to_owned(),
            session: session.filter(|s| !s.is_empty()).map(fingerprint),
            ..Self::default()
        }
    }

    pub fn set_parent(&mut self, parent: Option<&str>) {
        self.parent = parent.filter(|s| !s.is_empty()).map(fingerprint);
    }

    pub fn is_empty(&self) -> bool {
        self.source.is_empty()
    }
}

#[derive(Debug)]
pub(super) enum Change {
    Put(String, UsageEvent),
    Remove(UsageEvent),
    Evidence(&'static str, String, String),
    PairSpans(String, Vec<String>),
}

pub(super) fn path_for(state_path: &Path) -> PathBuf {
    state_path.with_extension("history.sqlite")
}

fn open(state_path: &Path) -> rusqlite::Result<Connection> {
    if let Some(parent) = state_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|_| rusqlite::Error::InvalidPath(parent.to_owned()))?;
    }
    let db = Connection::open(path_for(state_path))?;
    db.pragma_update(None, "secure_delete", true)?;
    let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version == 0 {
        db.execute_batch(
            "BEGIN IMMEDIATE;
             CREATE TABLE IF NOT EXISTS usage (
                source TEXT NOT NULL, id TEXT NOT NULL, account TEXT NOT NULL,
                session TEXT, parent TEXT, time INTEGER NOT NULL, day TEXT NOT NULL,
                model TEXT NOT NULL, tokens INTEGER NOT NULL,
                input INTEGER, output INTEGER, cache INTEGER,
                rate_input INTEGER NOT NULL, rate_cache INTEGER NOT NULL,
                PRIMARY KEY (source, id)
             ) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS usage_day ON usage(day);
             CREATE INDEX IF NOT EXISTS usage_session ON usage(account, source, session, time);
             CREATE TABLE IF NOT EXISTS generation (id INTEGER PRIMARY KEY CHECK (id=1), value INTEGER NOT NULL);
             INSERT OR IGNORE INTO generation VALUES (1, 0);
             PRAGMA user_version=1;
             COMMIT;",
        )?;
    }
    if version <= 1 {
        db.execute_batch(
            "BEGIN IMMEDIATE;
             ALTER TABLE usage ADD COLUMN file_alias TEXT;
             CREATE UNIQUE INDEX usage_file_alias ON usage(source,file_alias) WHERE file_alias IS NOT NULL;
             CREATE INDEX usage_account_time ON usage(account,time);
             PRAGMA user_version=2;
             COMMIT;",
        )?;
    }
    if version <= 2 {
        db.execute_batch(
            "BEGIN IMMEDIATE;
             CREATE TABLE identity_evidence (
                kind TEXT NOT NULL,id TEXT NOT NULL,data TEXT NOT NULL,PRIMARY KEY(kind,id)
             ) WITHOUT ROWID;
             PRAGMA user_version=3;
             COMMIT;",
        )?;
    }
    if version <= 3 {
        db.execute_batch(
            "BEGIN IMMEDIATE;
             ALTER TABLE usage ADD COLUMN workflow TEXT;
             PRAGMA user_version=4;
             COMMIT;",
        )?;
    }
    if version <= 4 {
        db.execute_batch(
            "BEGIN IMMEDIATE;
             CREATE TABLE account_count (account TEXT PRIMARY KEY,n INTEGER NOT NULL) WITHOUT ROWID;
             INSERT INTO account_count SELECT account,count(*) FROM usage WHERE account<>'' GROUP BY account;
             CREATE TRIGGER usage_insert_count AFTER INSERT ON usage WHEN NEW.account<>''
             BEGIN
                INSERT INTO account_count VALUES (NEW.account,1)
                ON CONFLICT(account) DO UPDATE SET n=n+1;
             END;
             CREATE TRIGGER usage_delete_count AFTER DELETE ON usage WHEN OLD.account<>''
             BEGIN
                UPDATE account_count SET n=n-1 WHERE account=OLD.account;
             END;
             CREATE TRIGGER usage_forget_count AFTER UPDATE OF account ON usage WHEN OLD.account<>'' AND NEW.account=''
             BEGIN
                UPDATE account_count SET n=n-1 WHERE account=OLD.account;
             END;
             PRAGMA user_version=5;
             COMMIT;",
        )?;
    }
    if version <= 5 {
        db.execute_batch(
            "BEGIN IMMEDIATE;
             ALTER TABLE usage ADD COLUMN copy_proof TEXT;
             CREATE INDEX usage_copy_proof ON usage(source,copy_proof) WHERE copy_proof IS NOT NULL;
             PRAGMA user_version=6;
             COMMIT;",
        )?;
    }
    if version <= 6 {
        db.execute_batch(
            "BEGIN IMMEDIATE;
             CREATE TABLE pair_span (
                 span TEXT NOT NULL, link TEXT NOT NULL, PRIMARY KEY(span,link)
             ) WITHOUT ROWID;
             CREATE INDEX pair_span_link ON pair_span(link);
             INSERT OR IGNORE INTO pair_span
             SELECT json_extract(e.data,'$.span'), json_extract(e.data,'$.link')
             FROM identity_evidence e
             WHERE kind='call' AND json_extract(e.data,'$.span') IS NOT NULL
                               AND json_extract(e.data,'$.link') IS NOT NULL;
             INSERT OR IGNORE INTO pair_span
             SELECT json_extract(m.value,'$.entry.span'), e.id
             FROM identity_evidence e, json_each(e.data,'$.mirrors') m
             WHERE kind='pair' AND json_extract(m.value,'$.entry.span') IS NOT NULL;
             PRAGMA user_version=7;
             COMMIT;",
        )?;
    } else if version != 7 {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(db)
}

pub(super) fn reader(state_path: &Path) -> rusqlite::Result<Option<Connection>> {
    let path = path_for(state_path);
    if matches!(path.try_exists(), Ok(false)) {
        return Ok(None);
    }
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map(Some)
}

pub(super) fn safe_model(model: &str) -> &str {
    let valid_name = |name: &str| {
        name.as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.:".contains(&c))
    };
    if model == super::SECONDARY_SENTINEL {
        return model;
    }
    if model.len() <= 100
        && model.split_once('/').map_or_else(
            || valid_name(model),
            |(namespace, name)| {
                valid_name(namespace) && !namespace.contains(':') && valid_name(name)
            },
        )
    {
        model
    } else {
        "unknown"
    }
}
fn integer(value: u64) -> rusqlite::Result<i64> {
    i64::try_from(value).map_err(|_| rusqlite::Error::InvalidQuery)
}

// With LIMIT 2 SQLite can prefer the (source,id) primary key, scanning all
// Kimi rows for each replayed event. The partial index exists since schema 6.
const COPY_CANDIDATES: &str = "SELECT id,file_alias FROM usage INDEXED BY usage_copy_proof
    WHERE source=?1 AND copy_proof=?2 LIMIT 2";

fn write<Tz: TimeZone>(tx: &Transaction<'_>, changes: &[Change], tz: &Tz) -> rusqlite::Result<()>
where
    Tz::Offset: std::fmt::Display,
{
    // A revision may remove and reinsert the same ID. Its original account
    // still describes the call, including when the current credentials changed.
    let mut previous_accounts = std::collections::HashMap::new();
    let mut remove = tx.prepare_cached(
        "DELETE FROM usage WHERE source=?1 AND id=?2 AND account<>'' RETURNING account",
    )?;
    let mut put = tx.prepare_cached(
        "INSERT INTO usage(source,id,account,session,parent,time,day,model,tokens,input,output,cache,rate_input,rate_cache,file_alias,workflow,copy_proof)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)
         ON CONFLICT DO UPDATE SET
           session=COALESCE(excluded.session,usage.session), parent=COALESCE(excluded.parent,usage.parent),
           workflow=COALESCE(excluded.workflow,usage.workflow),
           time=excluded.time, day=excluded.day, model=excluded.model, tokens=excluded.tokens,
           input=excluded.input, output=excluded.output, cache=excluded.cache,
           rate_input=excluded.rate_input,rate_cache=excluded.rate_cache
         WHERE usage.account<>''",
    )?;
    let mut evidence = tx.prepare_cached(
        "INSERT INTO identity_evidence VALUES (?1,?2,?3) ON CONFLICT(kind,id)
         DO UPDATE SET data=excluded.data",
    )?;
    let mut proof_candidates = tx.prepare_cached(COPY_CANDIDATES)?;
    let mut new_proofs = std::collections::HashSet::new();
    for change in changes {
        match change {
            Change::Evidence(kind, id, value) => {
                evidence.execute(params![kind, id, value])?;
            }
            Change::PairSpans(link, spans) => {
                tx.prepare_cached("DELETE FROM pair_span WHERE link=?1")?
                    .execute([link])?;
                let mut insert = tx.prepare_cached("INSERT INTO pair_span VALUES (?1,?2)")?;
                for span in spans {
                    insert.execute(params![span, link])?;
                }
            }
            Change::Remove(event) => {
                let key = (&event.history.source, &event.history.key);
                if let Some(account) = remove
                    .query_row(params![key.0, key.1], |r| r.get::<_, String>(0))
                    .optional()?
                {
                    previous_accounts.insert(key, account);
                }
            }
            Change::Put(account, event) => {
                let ids = &event.history;
                if let Some(proof) = &ids.copy_proof {
                    if !new_proofs.contains(proof) {
                        let matches = proof_candidates
                            .query_map(params![ids.source, proof], |r| {
                                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
                            })?
                            .collect::<rusqlite::Result<Vec<_>>>()?;
                        match matches.as_slice() {
                            [] => {
                                new_proofs.insert(proof.clone());
                            }
                            [(id, alias)]
                                if id != &ids.key
                                    && !alias.as_ref().is_some_and(|alias| {
                                        Some(alias) == ids.file_alias.as_ref()
                                    }) =>
                            {
                                continue
                            }
                            _ => {}
                        }
                    }
                }
                let Some(day) = super::date_key(event.ts_ms, tz) else {
                    continue;
                };
                let account = previous_accounts
                    .get(&(&ids.source, &ids.key))
                    .filter(|_| ids.source != "opencode")
                    .unwrap_or(account);
                put.execute(params![
                    ids.source,
                    ids.key,
                    account,
                    ids.session,
                    ids.parent,
                    event.ts_ms,
                    day,
                    safe_model(&event.model),
                    integer(event.tokens)?,
                    ids.input.map(integer).transpose()?,
                    ids.output.map(integer).transpose()?,
                    ids.cache.map(integer).transpose()?,
                    integer(event.input_total)?,
                    integer(event.cache_read)?,
                    ids.file_alias,
                    ids.workflow,
                    ids.copy_proof
                ])?;
            }
        }
    }
    Ok(())
}

pub(super) fn commit<Tz: TimeZone>(
    state_path: &Path,
    state: &mut ScanState,
    today: NaiveDate,
    tz: &Tz,
) -> rusqlite::Result<()>
where
    Tz::Offset: std::fmt::Display,
{
    let mut db = open(state_path)?;
    // A large import touches several indexes. Use a connection-local
    // page cache sized for the import instead of repeatedly spilling pages.
    if state.history_changes.len() >= 4_096 {
        db.pragma_update(None, "cache_size", -32_768)?;
    }
    let tx = db.transaction()?;
    let mut generation: i64 = tx.query_row("SELECT value FROM generation", [], |r| r.get(0))?;
    if !state.history_changes.is_empty() {
        write(&tx, &state.history_changes, tz)?;
        generation += 1;
        tx.execute("UPDATE generation SET value=?1", [generation])?;
    }
    if generation != state.history_generation {
        load_buckets(&tx, state, today)?;
    }
    tx.commit()?;
    state.history_generation = generation;
    state.history_changes.clear();
    Ok(())
}

/// Durable identities are loaded only for observations encountered by this scan.
pub(super) struct Evidence {
    db: Option<Connection>,
    failed: Cell<bool>,
}

impl Evidence {
    pub fn open(state_path: &Path, state: &mut ScanState) -> Self {
        let result = (|| {
            let Some(mut db) = reader(state_path)? else {
                return Ok(None);
            };
            let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
            if version < 7 {
                db = open(state_path)?;
            }
            // Reuse one SQLite read snapshot for the indexed lookups in this scan.
            // Drop it before committing so it cannot block the writer.
            db.execute_batch("BEGIN")?;
            let generation: i64 = db.query_row("SELECT value FROM generation", [], |r| r.get(0))?;
            if generation != state.history_generation {
                // The ledger commit precedes the cursor save. Replay the sources
                // against the committed identities if those generations diverge.
                *state = super::state::fresh_state();
            }
            Ok::<_, rusqlite::Error>(Some(db))
        })();
        let failed = result.is_err();
        Self {
            db: result.ok().flatten(),
            failed: Cell::new(failed),
        }
    }

    pub fn ready(self) -> bool {
        !self.failed.get()
    }

    fn read<T>(&self, query: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Option<T> {
        match query(self.db.as_ref()?) {
            Ok(value) => Some(value),
            Err(_) => {
                self.failed.set(true);
                None
            }
        }
    }

    pub fn get<T: serde::de::DeserializeOwned>(&self, kind: &str, id: &str) -> Option<T> {
        self.read(|db| {
            db.prepare_cached("SELECT data FROM identity_evidence WHERE kind=?1 AND id=?2")?
                .query_row(params![kind, id], |row| row.get::<_, String>(0))
                .optional()?
                .map(|value| {
                    serde_json::from_str(&value).map_err(|_| rusqlite::Error::InvalidQuery)
                })
                .transpose()
        })
        .flatten()
    }

    pub fn links(&self, span: &str) -> Vec<String> {
        self.read(|db| {
            let mut stmt = db.prepare_cached("SELECT link FROM pair_span WHERE span=?1")?;
            let rows = stmt.query_map([span], |row| row.get(0))?;
            rows.collect()
        })
        .unwrap_or_default()
    }
}

fn load_buckets(db: &Connection, state: &mut ScanState, today: NaiveDate) -> rusqlite::Result<()> {
    for bucket in state.buckets.values_mut() {
        *bucket = super::UsageAggregator {
            step_samples: std::mem::take(&mut bucket.step_samples),
            ..Default::default()
        };
    }
    let cutoff = today - chrono::Duration::days(super::BY_DATE_RETENTION_DAYS);
    load_daily(db, state, cutoff)?;
    let mut totals = db.prepare(
        "SELECT account,n,(SELECT max(time) FROM usage WHERE account=account_count.account)
         FROM account_count WHERE n>0",
    )?;
    let mut rows = totals.query([])?;
    while let Some(row) = rows.next()? {
        let account: String = row.get(0)?;
        let bucket = state.buckets.entry(account).or_default();
        bucket.events = row.get::<_, i64>(1)? as u64;
        bucket.last_event_at = row.get(2)?;
    }
    Ok(())
}

fn load_daily(db: &Connection, state: &mut ScanState, cutoff: NaiveDate) -> rusqlite::Result<()> {
    let mut grouped = db.prepare(
        "SELECT account,day,model,sum(tokens),sum(rate_input),sum(rate_cache)
         FROM usage WHERE day >= ?1 AND account<>'' GROUP BY account,day,model",
    )?;
    let mut rows = grouped.query([cutoff.to_string()])?;
    while let Some(row) = rows.next()? {
        let account: String = row.get(0)?;
        let day: String = row.get(1)?;
        let model: String = row.get(2)?;
        let tokens = row.get::<_, i64>(3)? as u64;
        let input = row.get::<_, i64>(4)? as u64;
        let cache = row.get::<_, i64>(5)? as u64;
        let bucket = state.buckets.entry(account).or_default();
        *bucket.by_date.entry(day.clone()).or_default() += tokens;
        *bucket.by_date_input.entry(day.clone()).or_default() += input;
        *bucket.by_date_cache_read.entry(day.clone()).or_default() += cache;
        bucket
            .by_date_model
            .entry(day)
            .or_default()
            .insert(model, tokens);
    }
    Ok(())
}

/// Startup only. Do not use the versioned cursor file, advance cursors, or
/// populate SCAN_CACHE: the scanner still needs to validate the sources.
pub fn preview(accounts: Vec<String>) -> std::collections::HashMap<String, super::LocalUsageStats> {
    if accounts.is_empty() || super::latest_view().is_some() {
        return Default::default();
    }
    let now = chrono::Local::now();
    let mut stats = preview_at(
        &super::state_file_path(),
        accounts,
        now.date_naive(),
        now.timestamp_millis(),
    )
    .unwrap_or_default();
    if let Some(target) = super::resolve_secondary_model() {
        for row in stats.values_mut() {
            super::fold_secondary_model(&mut row.by_model, &target);
        }
    }
    stats
}

fn preview_at(
    path: &Path,
    accounts: Vec<String>,
    today: NaiveDate,
    now_ms: i64,
) -> rusqlite::Result<std::collections::HashMap<String, super::LocalUsageStats>> {
    let Some(db) = reader(path)? else {
        return Ok(Default::default());
    };
    db.busy_timeout(std::time::Duration::ZERO)?;
    let mut state = ScanState::default();
    load_daily(
        &db,
        &mut state,
        today - chrono::Duration::days(super::DAILY_DAYS - 1),
    )?;
    drop(db);
    Ok(accounts
        .into_iter()
        .filter_map(|account| {
            let mut stats = state.buckets.get(&account)?.finish(today, None, now_ms);
            stats.measured = Some(false);
            Some((account, stats))
        })
        .collect())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct HistoryFilter {
    account: Option<String>,
    source: Option<String>,
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    session: Option<String>,
    related_session: Option<String>,
    workflow: Option<String>,
    offset: u32,
}

#[derive(Debug, Serialize)]
struct Session {
    session: Option<String>,
    source: String,
    account: String,
    parent: Option<String>,
    workflow: Option<String>,
    latest: i64,
    tokens: i64,
    calls: i64,
}

#[derive(Debug, Serialize)]
struct Call {
    time: i64,
    model: String,
    input: Option<i64>,
    output: Option<i64>,
    cache: Option<i64>,
    tokens: i64,
}

#[derive(Debug, Default, Serialize)]
pub struct HistoryPage {
    sessions: Vec<Session>,
    calls: Vec<Call>,
    more: bool,
}

pub(super) fn erase_account(state_path: &Path, account: &str) -> rusqlite::Result<()> {
    if matches!(path_for(state_path).try_exists(), Ok(false)) {
        return Ok(());
    }
    let mut db = open(state_path)?;
    let tx = db.transaction()?;
    super::zcode_attribution::forget_account(&tx, account)?;
    let changed = tx.execute(
        "UPDATE usage SET account='',session=NULL,parent=NULL,workflow=NULL,time=0,day='',model='',
            tokens=0,input=NULL,output=NULL,cache=NULL,rate_input=0,rate_cache=0 WHERE account=?1",
        [account],
    )?;
    if changed != 0 {
        tx.execute("UPDATE generation SET value=value+1", [])?;
        let encoded = serde_json::to_string(account).expect("account is serializable");
        tx.execute(
            r#"UPDATE identity_evidence
             SET data=replace(replace(data, '"bucket":'||?1, '"bucket":""'), ?1||':', '"":')
             WHERE instr(data, ?1)>0"#,
            [encoded],
        )?;
        tx.execute("DELETE FROM account_count WHERE account=?1", [account])?;
    }
    tx.commit()
}

pub fn size() -> Option<u64> {
    let path = path_for(&super::state_file_path());
    ["", "-journal", "-wal", "-shm"]
        .into_iter()
        .try_fold(0, |total, suffix| {
            let mut name = path.as_os_str().to_os_string();
            name.push(suffix);
            match std::fs::metadata(name) {
                Ok(meta) => Some(total + meta.len()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(total),
                Err(_) => None,
            }
        })
}

pub fn query(filter: HistoryFilter) -> Result<HistoryPage, String> {
    query_at(&super::state_file_path(), filter).map_err(|_| "local_history_unavailable".to_owned())
}

#[derive(Debug, Serialize)]
pub struct RecentUsage {
    source: String,
    account: String,
    model: String,
    today: u64,
    yesterday: u64,
    week: u64,
}

#[derive(Debug, Serialize)]
pub struct RecentUsageSnapshot {
    measured: bool,
    rows: Vec<RecentUsage>,
}

pub fn recent() -> Result<RecentUsageSnapshot, String> {
    let today = chrono::Local::now().date_naive();
    let measured = super::cache_guard().as_ref().is_some_and(|(_, view)| {
        super::coverage_of(view.health.state) == Some(true)
            && view.health.unassigned.period_end_date == today.to_string()
    });
    let read = || {
        let Some(db) = reader(&super::state_file_path())? else {
            return Ok(RecentUsageSnapshot {
                measured,
                rows: Vec::new(),
            });
        };
        recent_at(&db, today).map(|rows| RecentUsageSnapshot { measured, rows })
    };
    read().map_err(|_| "local_history_unavailable".to_owned())
}

fn recent_at(db: &Connection, today: NaiveDate) -> rusqlite::Result<Vec<RecentUsage>> {
    let yesterday = today - chrono::Duration::days(1);
    let start = today - chrono::Duration::days(6);
    let mut stmt = db.prepare(
        "SELECT source, coalesce(nullif(account,''),?4), model,
           sum(CASE WHEN day=?2 THEN tokens ELSE 0 END),
           sum(CASE WHEN day=?3 THEN tokens ELSE 0 END), sum(tokens)
         FROM usage WHERE day BETWEEN ?1 AND ?2 GROUP BY 1,2,3",
    )?;
    let rows = stmt.query_map(
        rusqlite::params![
            start.to_string(),
            today.to_string(),
            yesterday.to_string(),
            super::UNASSIGNED_BUCKET
        ],
        |row| {
            Ok(RecentUsage {
                source: row.get(0)?,
                account: row.get(1)?,
                model: row.get(2)?,
                today: row.get::<_, i64>(3)? as u64,
                yesterday: row.get::<_, i64>(4)? as u64,
                week: row.get::<_, i64>(5)? as u64,
            })
        },
    )?;
    rows.collect()
}

#[cfg(test)]
#[test]
fn recent_usage_groups_both_dimensions_from_the_same_ledger() {
    let dir = std::env::temp_dir().join(format!("recent-groups-{}", uuid::Uuid::new_v4()));
    let db = open(&dir.join("scan-state.json")).unwrap();
    for (source, id, account, day, tokens) in [
        ("kimi", "1", "a", "2026-12-19", 5),
        ("codex", "1", "a", "2026-12-19", 7),
        ("codex", "2", "unassigned", "2026-12-18", 11),
        ("codex", "3", "b", "2026-12-13", 13),
        ("codex", "4", "b", "2026-12-12", 17),
        ("codex", "5", "b", "2026-12-20", 19),
    ] {
        db.execute(
            "INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache)
            VALUES (?1,?2,?3,0,?4,'model',?5,0,0)",
            rusqlite::params![source, id, account, day, tokens],
        )
        .unwrap();
    }
    let summary = recent_at(&db, NaiveDate::from_ymd_opt(2026, 12, 19).unwrap()).unwrap();
    assert_eq!(summary.iter().map(|row| row.today).sum::<u64>(), 12);
    assert_eq!(summary.iter().map(|row| row.yesterday).sum::<u64>(), 11);
    assert_eq!(summary.iter().map(|row| row.week).sum::<u64>(), 36);
    assert_eq!(
        summary
            .iter()
            .filter(|row| row.account == "a")
            .map(|row| row.week)
            .sum::<u64>(),
        12
    );
    assert_eq!(
        summary
            .iter()
            .filter(|row| row.source == "codex")
            .map(|row| row.week)
            .sum::<u64>(),
        31
    );
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}

const PAGE_SIZE: usize = 30;

pub(super) fn query_at(state_path: &Path, filter: HistoryFilter) -> rusqlite::Result<HistoryPage> {
    let mut page = HistoryPage::default();
    let Some(db) = reader(state_path)? else {
        return Ok(page);
    };
    let mut predicates = vec!["account<>''"];
    let mut args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    for (comparison, value) in [
        ("account = ?", filter.account),
        ("source = ?", filter.source),
        ("day >= ?", filter.from.map(|d| d.to_string())),
        ("day <= ?", filter.to.map(|d| d.to_string())),
        ("session = ?", filter.related_session),
        ("workflow = ?", filter.workflow),
    ] {
        if let Some(value) = value {
            predicates.push(comparison);
            args.push(Box::new(value));
        }
    }
    let detail = filter.session.is_some();
    match filter.session {
        Some(session) if session.is_empty() => predicates.push("session IS NULL"),
        Some(session) => {
            predicates.push("session = ?");
            args.push(Box::new(session));
        }
        None => {}
    }
    let where_clause = format!("WHERE {}", predicates.join(" AND "));
    args.push(Box::new(filter.offset));
    let params = rusqlite::params_from_iter(args.iter().map(Box::as_ref));
    if detail {
        let mut stmt = db.prepare(&format!(
            "SELECT time,model,input,output,cache,tokens FROM usage {where_clause}
             ORDER BY time DESC,source,id LIMIT {} OFFSET ?",
            PAGE_SIZE + 1
        ))?;
        page.calls = stmt
            .query_map(params, |r| {
                Ok(Call {
                    time: r.get(0)?,
                    model: r.get(1)?,
                    input: r.get(2)?,
                    output: r.get(3)?,
                    cache: r.get(4)?,
                    tokens: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        page.more = page.calls.len() > PAGE_SIZE;
        page.calls.truncate(PAGE_SIZE);
    } else {
        let mut stmt = db.prepare(&format!(
            "SELECT session,source,account,max(parent),max(time),sum(tokens),count(*),max(workflow)
             FROM usage {where_clause} GROUP BY account,source,session
             ORDER BY max(time) DESC,account,source,session LIMIT {} OFFSET ?",
            PAGE_SIZE + 1
        ))?;
        page.sessions = stmt
            .query_map(params, |r| {
                Ok(Session {
                    session: r.get(0)?,
                    source: r.get(1)?,
                    account: r.get(2)?,
                    parent: r.get(3)?,
                    latest: r.get(4)?,
                    tokens: r.get(5)?,
                    calls: r.get(6)?,
                    workflow: r.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        page.more = page.sessions.len() > PAGE_SIZE;
        page.sessions.truncate(PAGE_SIZE);
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_uses_committed_days_without_waiting_for_scan_or_upgrading_cursors() {
        let dir = std::env::temp_dir().join(format!("usage-preview-{}", uuid::Uuid::new_v4()));
        let path = dir.join("scan-state.json");
        let today = NaiveDate::from_ymd_opt(2026, 12, 22).unwrap();
        let read = || preview_at(&path, vec!["a".into(), "missing".into()], today, 0).unwrap();
        assert!(read().is_empty());
        assert!(!path_for(&path).exists());
        let db = open(&path).unwrap();
        let legacy = r#"{"version":17}"#;
        std::fs::write(&path, legacy).unwrap();
        db.execute_batch(
            "INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache) VALUES
             ('kimi','1','a',0,'2026-12-21','k3',90,80,40),
             ('kimi','2','b',0,'2026-12-22','k3',300,0,0),
             ('kimi','3','a',0,'2026-12-15','k3',80,0,0);
             BEGIN IMMEDIATE;
             UPDATE usage SET tokens=1000 WHERE id='1';",
        ).unwrap();
        let result = read();
        assert_eq!(result.len(), 1);
        let stats = &result["a"];
        assert_eq!(stats.last_scan_at, None);
        assert_eq!(stats.measured, Some(false));
        assert_eq!((stats.today_tokens, stats.yesterday_tokens), (0, 90));
        assert_eq!(stats.daily.len(), 7);
        assert_eq!(stats.daily[5].cache_hit_rate, Some(0.5));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), legacy);
        db.execute_batch("ROLLBACK; BEGIN EXCLUSIVE;").unwrap();
        assert!(preview_at(&path, vec!["a".into()], today, 0).is_err());
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn replay_seeks_both_source_and_proof_even_with_limit_two() {
        let dir = std::env::temp_dir().join(format!("proof-seek-{}", uuid::Uuid::new_v4()));
        let db = open(&dir.join("scan-state.json")).unwrap();
        let plan: String = db
            .query_row(
                &format!("EXPLAIN QUERY PLAN {COPY_CANDIDATES}"),
                ["kimi", "proof"],
                |row| row.get(3),
            )
            .unwrap();
        assert!(
            plan.contains("usage_copy_proof") && plan.contains("copy_proof=?"),
            "{plan}"
        );
        db.execute_batch(
            "WITH RECURSIVE seq(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM seq WHERE i<30000)
             INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache,copy_proof)
             SELECT 'kimi',i,'a',0,'2026-12-22','k3',100,80,0,i FROM seq",
        ).unwrap();
        // As in write(), all lookups share a transaction.
        db.execute_batch("BEGIN").unwrap();
        let start = std::time::Instant::now();
        {
            let mut stmt = db.prepare(COPY_CANDIDATES).unwrap();
            for id in 1..=30000 {
                let proof = id.to_string();
                let mut rows = stmt.query(["kimi", &proof]).unwrap();
                assert_eq!(
                    rows.next().unwrap().unwrap().get::<_, String>(0).unwrap(),
                    proof
                );
                assert!(rows.next().unwrap().is_none());
            }
        }
        println!("30k proof lookups: {:?}", start.elapsed());
        db.execute_batch("COMMIT").unwrap();
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn migrating_history_adds_indexes_and_preserves_entries() {
        let dir = std::env::temp_dir().join(format!("history-upgrade-{}", uuid::Uuid::new_v4()));
        let state = dir.join("scan-state.json");
        let db = open(&state).unwrap();
        db.execute_batch(
            "DROP TRIGGER usage_insert_count;
             DROP TRIGGER usage_delete_count;
             DROP TRIGGER usage_forget_count;
             DROP TABLE account_count;
             DROP TABLE pair_span;
             ALTER TABLE usage DROP COLUMN workflow;
             DROP INDEX usage_copy_proof;
             ALTER TABLE usage DROP COLUMN copy_proof;
             PRAGMA user_version=3;
             INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache)
             VALUES ('kimi','a','account',1800000000000,'2027-01-15','kimi-code/k3',70,60,0);",
        )
        .unwrap();
        drop(db);
        let migrated = open(&state).unwrap();
        let version: i64 = migrated
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 7);
        let page = query_at(&state, HistoryFilter::default()).unwrap();
        assert_eq!((page.sessions[0].tokens, page.sessions[0].calls), (70, 1));
        drop(migrated);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn query_paginates_one_hundred_thousand_calls() {
        let dir = std::env::temp_dir().join(format!("history-page-{}", uuid::Uuid::new_v4()));
        let state = dir.join("scan-state.json");
        let db = open(&state).unwrap();
        let start = std::time::Instant::now();
        db.execute_batch(
            "WITH RECURSIVE seq(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM seq WHERE i<100000)
             INSERT INTO usage(source,id,account,session,time,day,model,tokens,rate_input,rate_cache)
             SELECT 'codex',i,'account',i/100,1800000000000+i,'2027-01-15','gpt-5',12000,11000,0 FROM seq",
        ).unwrap();
        let insert_ms = start.elapsed().as_millis();
        let start = std::time::Instant::now();
        let page = query_at(&state, HistoryFilter::default()).unwrap();
        let sessions_ms = start.elapsed().as_millis();
        assert_eq!(page.sessions.len(), PAGE_SIZE);
        assert!(page.more);
        let session = page.sessions[1].session.clone();
        assert_eq!(
            (page.sessions[1].tokens, page.sessions[1].calls),
            (1_200_000, 100)
        );
        let start = std::time::Instant::now();
        let detail = query_at(
            &state,
            HistoryFilter {
                session,
                account: Some("account".to_owned()),
                source: Some("codex".to_owned()),
                offset: 90,
                ..Default::default()
            },
        )
        .unwrap();
        let calls_ms = start.elapsed().as_millis();
        assert_eq!(detail.calls.len(), 10);
        assert!(!detail.more);
        drop(db);
        let bytes = std::fs::metadata(path_for(&state)).unwrap().len();
        println!("history_100k bytes={bytes} insert_ms={insert_ms} sessions_ms={sessions_ms} calls_ms={calls_ms}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
