//! Durable history of the effective usage emitted by the local scanner.

use std::{
    cell::Cell,
    path::{Path, PathBuf},
};

use chrono::{NaiveDate, TimeZone};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    dimensions::{self, Project},
    state::ScanState,
    UsageEvent,
};

#[cfg(test)]
#[path = "history_classification_tests.rs"]
mod history_classification_tests;
#[cfg(test)]
mod journal_tests;
#[cfg(test)]
mod recovery_tests;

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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Box<Details>>,
}

/// Separate from the original session-history "input" (which already
/// includes caches for Kimi/Claude). None means this is a legacy observation.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Details {
    pub project: Option<Project>,
    pub agent: Option<String>,
    pub raw_input: Option<u64>,
    pub cache_write: Option<u64>,
    pub reasoning: Option<u64>,
    pub complete: bool,
}

impl Identity {
    pub fn details_mut(&mut self) -> &mut Details {
        self.details.get_or_insert_with(Default::default)
    }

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

/// Only pending Kimi rows carry this context. Explicit fields on a
/// record still override the project and agent inferred from its file.
#[derive(Debug, PartialEq)]
pub(super) struct WireLabels {
    pub session: String,
    pub parent: Option<String>,
    pub project: Project,
    pub agent: &'static str,
}

#[derive(Debug)]
pub(super) enum Change {
    Wire(String, UsageEvent, std::sync::Arc<WireLabels>),
    Put(String, UsageEvent),
    Remove(UsageEvent),
    Evidence(&'static str, String, String),
    PairSpans(String, Vec<String>),
    ZcodeDetails(String, Box<Details>),
}

pub(super) fn path_for(state_path: &Path) -> PathBuf {
    state_path.with_extension("history.sqlite")
}

pub(super) fn open(state_path: &Path) -> rusqlite::Result<Connection> {
    if let Some(parent) = state_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|_| rusqlite::Error::InvalidPath(parent.to_owned()))?;
    }
    prepare_writer(Connection::open(path_for(state_path))?)
}

fn prepare_writer(mut db: Connection) -> rusqlite::Result<Connection> {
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
    upgrade_statistics(&mut db)?;
    Ok(db)
}

pub(super) fn has_statistics(db: &Connection) -> rusqlite::Result<bool> {
    let installed: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='statistics_meta')",
        [],
        |row| row.get(0),
    )?;
    if installed
        && db.query_row(
            "SELECT version FROM statistics_meta WHERE id=1",
            [],
            |row| row.get::<_, i64>(0),
        )? != 1
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(installed)
}

// v7 is shared with the ZCode writer and the original session query.
// Give the optional extension its own migrator. All new columns are nullable
// so an old ledger never acquires synthetic project, agent or token values.
fn upgrade_statistics(db: &mut Connection) -> rusqlite::Result<()> {
    if has_statistics(db)? {
        return Ok(());
    }
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if !has_statistics(&tx)? {
        tx.execute_batch(
            "ALTER TABLE usage ADD COLUMN project TEXT;
             ALTER TABLE usage ADD COLUMN project_name TEXT;
             ALTER TABLE usage ADD COLUMN agent TEXT;
             ALTER TABLE usage ADD COLUMN raw_input INTEGER;
             ALTER TABLE usage ADD COLUMN cache_write INTEGER;
             ALTER TABLE usage ADD COLUMN reasoning INTEGER;
             ALTER TABLE usage ADD COLUMN complete INTEGER;
             CREATE INDEX usage_time ON usage(time DESC,source,id,account) WHERE account<>'';
             CREATE INDEX usage_project_time ON usage(project,time DESC,source,id) WHERE account<>'';
             CREATE INDEX usage_model_time ON usage(model,time) WHERE account<>'';
             CREATE INDEX usage_agent_time ON usage(agent,time) WHERE account<>'';
             CREATE INDEX usage_source_time ON usage(source,time) WHERE account<>'';
             CREATE TABLE statistics_meta (
                id INTEGER PRIMARY KEY CHECK (id=1), version INTEGER NOT NULL,
                retention INTEGER CHECK(retention IN (30,90,180,365)),
                identity TEXT NOT NULL
             );
             INSERT INTO statistics_meta VALUES (1,1,NULL,lower(hex(randomblob(16))));
             CREATE TABLE statistics_gaps (
                 start_ms INTEGER NOT NULL, until_ms INTEGER NOT NULL, owner TEXT NOT NULL, source TEXT NOT NULL,
                 PRIMARY KEY(start_ms,until_ms,owner,source)
             ) WITHOUT ROWID;
             CREATE TABLE statistics_coverage (
                day TEXT PRIMARY KEY, first_ms INTEGER NOT NULL, last_ms INTEGER NOT NULL,
                reliable INTEGER NOT NULL, sources INTEGER NOT NULL, midnight INTEGER NOT NULL, topology TEXT NOT NULL
             ) WITHOUT ROWID;",
        )?;
    }
    tx.commit()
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
        && !super::dimensions::sensitive(model)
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

// Only a Kimi event proves the secondary role. Today's CLI configuration
// cannot tell us which model served a historical request.
pub(super) fn ledger_model<'a>(source: &str, model: Option<&'a str>) -> &'a str {
    match model {
        None => "unknown",
        Some(super::SECONDARY_SENTINEL) if source != "kimi" => "unknown",
        Some(name) => safe_model(name),
    }
}

fn integer(value: u64) -> rusqlite::Result<i64> {
    i64::try_from(value).map_err(|_| rusqlite::Error::InvalidQuery)
}

fn token_count(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<u64> {
    u64::try_from(row.get::<_, i64>(column)?).map_err(|_| rusqlite::Error::InvalidQuery)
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
    // These four statements live through the entire loop. This connection
    // only writes one batch. Release them before coverage and aggregation.
    let mut remove = tx
        .prepare("DELETE FROM usage WHERE source=?1 AND id=?2 AND account<>'' RETURNING account")?;
    // A lost or obsolete checkpoint can replay the entire ledger. Do not
    // rewrite all dimension indexes for an unchanged row. IS NOT compares
    // NULLs too. Use exactly the same merge for the comparison and update.
    const FIELDS: &str = "(session,parent,workflow,time,day,model,tokens,input,output,cache,
         rate_input,rate_cache,project,project_name,agent,raw_input,cache_write,reasoning,complete)";
    const MERGED: &str = "(COALESCE(excluded.session,usage.session),
         COALESCE(excluded.parent,usage.parent),COALESCE(excluded.workflow,usage.workflow),
         excluded.time,excluded.day,excluded.model,excluded.tokens,
         excluded.input,excluded.output,excluded.cache,excluded.rate_input,excluded.rate_cache,
         excluded.project,excluded.project_name,excluded.agent,excluded.raw_input,
         excluded.cache_write,excluded.reasoning,excluded.complete)";
    let mut put = tx.prepare(&format!(
        "INSERT INTO usage(source,id,account,session,parent,time,day,model,tokens,input,output,cache,rate_input,rate_cache,file_alias,workflow,copy_proof,
                         project,project_name,agent,raw_input,cache_write,reasoning,complete)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24)
         ON CONFLICT DO UPDATE SET {FIELDS}={MERGED}
         WHERE usage.account<>'' AND {FIELDS} IS NOT {MERGED}"
    ))?;
    let mut evidence = tx.prepare(
        "INSERT INTO identity_evidence VALUES (?1,?2,?3) ON CONFLICT(kind,id)
         DO UPDATE SET data=excluded.data",
    )?;
    let mut proof_candidates = tx.prepare(COPY_CANDIDATES)?;
    let mut new_proofs = std::collections::HashSet::new();
    for change in changes {
        match change {
            Change::Evidence(kind, id, value) => {
                evidence.execute(params![kind, id, value])?;
            }
            Change::ZcodeDetails(id, details) => {
                // Keep the canonical event and its accounting counters
                // unchanged. Supplemental labels are reversible on unpair.
                tx.prepare_cached(
                    "UPDATE usage SET project=?2,project_name=?3,agent=?4,cache_write=?5
                   WHERE source='zcode' AND id=?1 AND account<>''",
                )?
                .execute(params![
                    id,
                    details.project.as_ref().map(|p| &p.id),
                    details.project.as_ref().and_then(|p| p.name.as_ref()),
                    details.agent,
                    details.cache_write.map(integer).transpose()?,
                ])?;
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
            Change::Put(account, event) | Change::Wire(account, event, _) => {
                let wire = match change {
                    Change::Wire(_, _, labels) => Some(labels.as_ref()),
                    _ => None,
                };
                let ids = &event.history;
                if let Some(proof) = &ids.copy_proof {
                    if !new_proofs.contains(proof.as_str()) {
                        let matches = proof_candidates
                            .query_map(params![ids.source, proof], |r| {
                                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
                            })?
                            .collect::<rusqlite::Result<Vec<_>>>()?;
                        match matches.as_slice() {
                            [] => {
                                new_proofs.insert(proof.as_str());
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
                let details = ids.details.as_deref();
                let project = details
                    .and_then(|d| d.project.as_ref())
                    .or_else(|| wire.map(|l| &l.project));
                put.execute(params![
                    ids.source,
                    ids.key,
                    account,
                    wire.map(|l| &l.session).or(ids.session.as_ref()),
                    wire.and_then(|l| l.parent.as_ref()).or(ids.parent.as_ref()),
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
                    ids.copy_proof,
                    project.map(|p| &p.id),
                    project.and_then(|p| p.name.as_ref()),
                    details
                        .and_then(|d| d.agent.as_deref())
                        .or_else(|| wire.map(|l| l.agent)),
                    details.and_then(|d| d.raw_input).map(integer).transpose()?,
                    details
                        .and_then(|d| d.cache_write)
                        .map(integer)
                        .transpose()?,
                    details.and_then(|d| d.reasoning).map(integer).transpose()?,
                    details.map(|d| d.complete)
                ])?;
            }
        }
    }
    Ok(())
}

// Only a committed automatic cleanup invalidates an already open legacy
// session view. A cached scan may be consumed by either refresh path.
static AUTOMATIC_CLEANUP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn take_automatic_cleanup() -> bool {
    AUTOMATIC_CLEANUP.swap(false, std::sync::atomic::Ordering::AcqRel)
}

pub(super) fn commit<Tz: TimeZone>(
    mut db: Connection,
    state: &mut ScanState,
    at: &chrono::DateTime<Tz>,
    sources: &[super::LocalSourceHealth],
    tz: &Tz,
) -> rusqlite::Result<()>
where
    Tz::Offset: std::fmt::Display,
{
    let today = at.date_naive();
    // A large import touches several indexes. Use a connection-local
    // page cache sized for the import instead of repeatedly spilling pages.
    if state.history_changes.len() >= 4_096 {
        db.pragma_update(None, "cache_size", -32_768)?;
    }
    // With the count trigger and the dimension indexes, SQLite can spill
    // a statement journal for *each* single-row upsert. The bundled pager
    // picks its subjournal medium at BEGIN. Restore the default immediately
    // for the potentially large GROUP BY. Never change journal_mode/sync.
    // For small deltas keep the default. The in-memory subjournal has
    // measurable fixed overhead even when only a few rows have changed.
    let single_rows = state.history_changes.len() >= 64
        && state
            .history_changes
            .iter()
            .all(|c| matches!(c, Change::Put(..) | Change::Wire(..)));
    if single_rows {
        db.pragma_update(None, "temp_store", "MEMORY")?;
    }
    let mut tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if single_rows {
        tx.pragma_update(None, "temp_store", "DEFAULT")?;
        // Check under the writer lock. Retention can erase an unbounded
        // number of rows in one statement. Restart with the normal pager
        // before writing anything if such a cleanup is possible.
        if tx.query_row(
            "SELECT retention IS NOT NULL FROM statistics_meta WHERE id=1",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            tx.rollback()?;
            tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        }
    }
    let mut generation: i64 = tx.query_row("SELECT value FROM generation", [], |r| r.get(0))?;
    let changed = !state.history_changes.is_empty();
    if changed {
        write(&tx, &state.history_changes, tz)?;
    }
    let expired = super::statistics::retention::automatic(&tx, state, at)?;
    if changed || expired {
        generation += 1;
        tx.execute("UPDATE generation SET value=?1", [generation])?;
    }
    super::statistics::coverage::observe(&tx, at, sources)?;
    if generation != state.history_generation {
        load_buckets(&tx, state, today)?;
    }
    tx.commit()?;
    if expired {
        AUTOMATIC_CLEANUP.store(true, std::sync::atomic::Ordering::Release);
    }
    state.history_generation = generation;
    state.history_changes = Vec::new();
    Ok(())
}

/// Health and failure fallback must never revive a stale aggregate after
/// committed cleanup or owner transfer, even if the cursor rename failed.
pub(super) fn verified_cache(path: &Path, today: NaiveDate) -> ScanState {
    let load = || -> rusqlite::Result<ScanState> {
        let saved = super::state::load_state(path);
        let Some(db) = reader(path)? else {
            return Ok(if saved.history_generation == 0 {
                saved
            } else {
                super::state::fresh_state()
            });
        };
        db.busy_timeout(std::time::Duration::ZERO)?;
        db.execute_batch("BEGIN")?;
        let generation: i64 = db.query_row("SELECT value FROM generation", [], |r| r.get(0))?;
        if saved.history_generation == generation {
            return Ok(saved);
        }
        let mut state = super::state::fresh_state();
        load_buckets(&db, &mut state, today)?;
        Ok(state)
    };
    load().unwrap_or_else(|_| {
        tracing::warn!("Could not verify cached local usage totals");
        super::state::fresh_state()
    })
}

/// Durable identities are loaded only for observations encountered by this scan.
pub(super) struct Evidence {
    db: Option<Connection>,
    failed: Cell<bool>,
}

impl Evidence {
    pub fn open(state_path: &Path, state: &mut ScanState) -> Self {
        let result = (|| {
            let path = path_for(state_path);
            if matches!(path.try_exists(), Ok(false)) {
                return Ok(None);
            }
            // A prior scan can have spilled uncommitted pages. A read-only
            // connection cannot roll them back, so the very first query
            // could fail on every retry. Never create a ledger at this stage.
            // This connection stays on the scan thread. Match the normal
            // rusqlite writer's mutex policy, without CREATE or URI parsing.
            let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let mut db = Connection::open_with_flags(path, flags)?;
            let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
            if version < 7 {
                db = prepare_writer(db)?;
            }
            // Reuse one SQLite read snapshot for the indexed lookups in this scan.
            // End it before starting the write transaction.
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

    pub fn writer(self, state_path: &Path) -> rusqlite::Result<Connection> {
        if self.failed.get() {
            return Err(rusqlite::Error::InvalidQuery);
        }
        let Some(db) = self.db else {
            return open(state_path);
        };
        // End the read snapshot even in WAL mode. The subsequent IMMEDIATE
        // transaction must see any cleanup that committed in the meantime.
        db.execute_batch("ROLLBACK")?;
        db.flush_prepared_statement_cache();
        prepare_writer(db)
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

    pub fn erased(&self, source: &str, id: &str) -> bool {
        self.read(|db| {
            db.prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM usage WHERE source=?1 AND id=?2 AND account='')",
            )?
            .query_row(params![source, id], |row| row.get(0))
        })
        .unwrap_or(false)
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

pub(super) fn load_buckets(
    db: &Connection,
    state: &mut ScanState,
    today: NaiveDate,
) -> rusqlite::Result<()> {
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
        "SELECT account,day,model,sum(tokens),sum(rate_input),sum(rate_cache),source
         FROM usage WHERE day >= ?1 AND account<>'' GROUP BY account,day,model,source",
    )?;
    let mut rows = grouped.query([cutoff.to_string()])?;
    while let Some(row) = rows.next()? {
        let account: String = row.get(0)?;
        let day: String = row.get(1)?;
        let model: Option<String> = row.get(2)?;
        let model = ledger_model(&row.get::<_, String>(6)?, model.as_deref());
        let tokens = token_count(row, 3)?;
        let input = row.get::<_, i64>(4)? as u64;
        let cache = row.get::<_, i64>(5)? as u64;
        let bucket = state.buckets.entry(account).or_default();
        *bucket.by_date.entry(day.clone()).or_default() += tokens;
        *bucket.by_date_input.entry(day.clone()).or_default() += input;
        *bucket.by_date_cache_read.entry(day.clone()).or_default() += cache;
        let total = bucket
            .by_date_model
            .entry(day)
            .or_default()
            .entry(model.to_owned())
            .or_default();
        *total = total
            .checked_add(tokens)
            .ok_or(rusqlite::Error::InvalidQuery)?;
    }
    Ok(())
}

/// Startup only. Do not use the versioned cursor file, advance cursors, or
/// populate SCAN_CACHE: the scanner still needs to validate the sources.
pub fn preview(accounts: Vec<String>) -> std::collections::HashMap<String, super::LocalUsageStats> {
    if accounts.is_empty() || super::cache_guard().is_some() {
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
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    super::zcode_attribution::forget_account(&tx, account)?;
    let mut state = super::state::load_state(state_path);
    let changed = super::statistics::retention::erase_account_rows(&tx, &mut state, account)?;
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
    tx.commit()?;
    if changed != 0 && state_path.is_file() {
        // The old cursor generation must stay stale: a previously pending
        // contribution may still refer to the removed owner.
        state.buckets.remove(account);
        if super::state::save_state(state_path, &state).is_err() {
            tracing::warn!("Could not invalidate the removed account's scan cursor");
        }
    }
    Ok(())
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
    let mut rows = stmt.query(params![
        start.to_string(),
        today.to_string(),
        yesterday.to_string(),
        super::UNASSIGNED_BUCKET
    ])?;
    let mut groups = std::collections::BTreeMap::new();
    while let Some(row) = rows.next()? {
        let source = dimensions::source(&row.get::<_, String>(0)?).to_owned();
        let account = dimensions::account(&row.get::<_, String>(1)?).into_owned();
        let model: Option<String> = row.get(2)?;
        let model = ledger_model(&source, model.as_deref()).to_owned();
        let totals = groups.entry((source, account, model)).or_insert([0u64; 3]);
        for (i, total) in totals.iter_mut().enumerate() {
            *total = total
                .checked_add(token_count(row, i + 3)?)
                .ok_or(rusqlite::Error::InvalidQuery)?;
        }
    }
    Ok(groups
        .into_iter()
        .map(
            |((source, account, model), [today, yesterday, week])| RecentUsage {
                source,
                account,
                model,
                today,
                yesterday,
                week,
            },
        )
        .collect())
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

// Only needed for drilling into an invalid historical owner. Ordinary
// accounts still use their original indexed equality predicate.
pub(super) fn masked_owner(db: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    let mut stmt = db.prepare("SELECT DISTINCT account FROM usage WHERE account<>''")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let value: String = row.get(0)?;
        if dimensions::account(&value) == key {
            return Ok(Some(value));
        }
    }
    Ok(None)
}

pub(super) fn query_at(state_path: &Path, filter: HistoryFilter) -> rusqlite::Result<HistoryPage> {
    let mut page = HistoryPage::default();
    let Some(db) = reader(state_path)? else {
        return Ok(page);
    };
    let mut predicates = vec!["account<>''"];
    let mut args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    let sources = dimensions::SOURCES.join("','");
    let other_source = format!("source NOT IN ('{sources}')");
    let source = match filter.source.as_deref() {
        Some(dimensions::UNKNOWN) => {
            predicates.push(&other_source);
            None
        }
        Some(key) if dimensions::source(key) != key => return Ok(page),
        _ => filter.source,
    };
    let account = match filter.account.as_deref() {
        Some(key) if key.starts_with(dimensions::MASKED_OWNER) => {
            let Some(value) = masked_owner(&db, key)? else {
                return Ok(page);
            };
            Some(value)
        }
        Some(key) if dimensions::account(key) != key => return Ok(page),
        _ => filter.account,
    };
    for (comparison, value) in [
        ("account = ?", account),
        ("source = ?", source),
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
            "SELECT time,model,input,output,cache,tokens,source FROM usage {where_clause}
             ORDER BY time DESC,source,id LIMIT {} OFFSET ?",
            PAGE_SIZE + 1
        ))?;
        page.calls = stmt
            .query_map(params, |r| {
                Ok(Call {
                    time: r.get(0)?,
                    model: ledger_model(
                        &r.get::<_, String>(6)?,
                        r.get::<_, Option<String>>(1)?.as_deref(),
                    )
                    .to_owned(),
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
            "SELECT session,CASE WHEN {other_source} THEN 'unknown' ELSE source END AS public_source,
                account,max(parent),max(time),sum(tokens),count(*),max(workflow)
             FROM usage {where_clause} GROUP BY account,public_source,session
             ORDER BY max(time) DESC,account,public_source,session LIMIT {} OFFSET ?",
            PAGE_SIZE + 1
        ))?;
        page.sessions = stmt
            .query_map(params, |r| {
                Ok(Session {
                    session: r.get(0)?,
                    source: r.get(1)?,
                    account: dimensions::account(&r.get::<_, String>(2)?).into_owned(),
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
