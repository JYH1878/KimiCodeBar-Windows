//! Explicit ownership of ZCode membership calls. ZCode itself is read-only.
use std::path::{Path, PathBuf};

use chrono::Local;
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};

use super::{history, zcode_db, SCAN_LOCK, UNASSIGNED_BUCKET};
use crate::storage::Settings;

const CHANNELS: [&str; 2] = [
    "account:bigmodel-individual-coding-plan",
    "account:bigmodel-start-plan",
];
const UNAVAILABLE: &str = "zcode_history_unavailable";
const INVALID: &str = "zcode_invalid_scope";
const STALE: &str = "zcode_preview_changed";

pub(super) fn membership(provider: Option<&str>) -> Option<&'static str> {
    let provider = provider?;
    CHANNELS.into_iter().find(|channel| *channel == provider)
}

fn root() -> Result<PathBuf, String> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|home| PathBuf::from(home).join(".zcode"))
        .ok_or_else(|| UNAVAILABLE.to_owned())
}

fn selected_membership(bytes: &[u8]) -> Option<&'static str> {
    #[derive(Deserialize)]
    struct SettingsSelection {
        #[serde(rename = "providerFamilyConnectionSelections")]
        families: Families,
    }
    #[derive(Deserialize)]
    struct Families {
        bigmodel: Selection,
    }
    #[derive(Deserialize)]
    struct Selection {
        kind: String,
    }
    let settings: SettingsSelection = serde_json::from_slice(bytes).ok()?;
    match settings.families.bigmodel.kind.as_str() {
        "individual-coding-plan" => Some(CHANNELS[0]),
        "start-plan" => Some(CHANNELS[1]),
        _ => None,
    }
}

fn root_id(root: &Path) -> String {
    history::fingerprint(&super::tail::path_key(root))
}

pub(super) fn binding_guard(root: &Path) -> Option<String> {
    let db = super::tail::open_ident(&root.join("cli/db/db.sqlite"))?
        .0
        .strong()?;
    // The login backend may be the OS keyring. Watch the local login artifacts
    // as invalidation signals, without opening their contents.
    let mut markers = Vec::new();
    for relative in ["v2/credentials.json", "v2/credential-source"] {
        match std::fs::metadata(root.join(relative)) {
            Ok(meta) => markers.push(Some((
                meta.len(),
                meta.modified()
                    .ok()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_nanos(),
            ))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => markers.push(None),
            Err(_) => return None,
        }
    }
    Some(history::fingerprint(&(db, markers)))
}

fn local_error(_: rusqlite::Error) -> String {
    UNAVAILABLE.to_owned()
}

pub(super) fn valid_account(settings: &Settings, id: &str) -> bool {
    settings
        .accounts
        .iter()
        .any(|a| a.id == id && a.provider == "glm" && !a.glm_team)
}

fn has_table(db: &Connection, name: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [name],
        |r| r.get(0),
    )
}

#[derive(Debug, Clone, Serialize)]
pub struct Binding {
    pub channel: String,
    pub account: String,
    pub since_ms: i64,
    pub active: bool,
}

pub(super) fn bindings(path: &Path, root: &Path) -> rusqlite::Result<Vec<Binding>> {
    let Some(db) = history::reader(path)? else {
        return Ok(Vec::new());
    };
    if !has_table(&db, "zcode_binding")? {
        return Ok(Vec::new());
    }
    let guard = binding_guard(root);
    let mut stmt = db.prepare(
        "SELECT channel,account,since_ms,guard FROM zcode_binding WHERE root=?1 ORDER BY channel",
    )?;
    let rows = stmt.query_map([root_id(root)], |r| {
        let stored: String = r.get(3)?;
        Ok(Binding {
            channel: r.get(0)?,
            account: r.get(1)?,
            since_ms: r.get(2)?,
            active: guard.as_deref() == Some(stored.as_str()),
        })
    })?;
    rows.collect()
}

fn writer(path: &Path) -> rusqlite::Result<Connection> {
    // This feature adds optional tables only. Leave the existing ledger schema
    // version alone and let the scanner own any ordinary ledger migration.
    let db = Connection::open_with_flags(
        history::path_for(path),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    if db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? != 7 {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(db)
}

pub fn set_binding(channel: &str, account: Option<&str>, create_only: bool) -> Result<(), String> {
    let _guard = SCAN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = root()?;
    if (create_only && account.is_none())
        || membership(Some(channel)).is_none()
        || account.is_some_and(|id| {
            !valid_account(&crate::storage::load_settings().unwrap_or_default(), id)
        })
        || (account.is_some() && !root.join("cli/db/db.sqlite").is_file())
    {
        return Err(INVALID.to_owned());
    }
    set_binding_at(
        &super::state_file_path(),
        &root,
        channel,
        account,
        Local::now().timestamp_millis(),
        create_only,
    )?;
    *super::cache_guard() = None;
    Ok(())
}

pub(super) fn set_binding_at(
    state_path: &Path,
    root: &Path,
    channel: &str,
    account: Option<&str>,
    now_ms: i64,
    create_only: bool,
) -> Result<(), String> {
    let mut db = writer(state_path).map_err(local_error)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(local_error)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS zcode_binding (
        root TEXT NOT NULL,channel TEXT NOT NULL,account TEXT NOT NULL,since_ms INTEGER NOT NULL,guard TEXT NOT NULL,
        PRIMARY KEY(root,channel)
    ) WITHOUT ROWID",
    )
    .map_err(local_error)?;
    let profile = root_id(root);
    if let Some(account) = account {
        let guard = binding_guard(root).ok_or_else(|| UNAVAILABLE.to_owned())?;
        if create_only {
            let existing: Option<(String, String)> = tx
                .query_row(
                    "SELECT account,guard FROM zcode_binding WHERE root=?1 AND channel=?2",
                    params![profile, channel],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(local_error)?;
            if let Some((owner, previous_guard)) = existing {
                return if owner == account && previous_guard == guard {
                    Ok(())
                } else {
                    Err("zcode_binding_conflict".to_owned())
                };
            }
        }
        let since = now_ms.max(
            zcode_db::latest_membership_start(root, channel)
                .map_err(local_error)?
                .unwrap_or(0),
        );
        if binding_guard(root).as_deref() != Some(&guard) {
            return Err(STALE.to_owned());
        }
        tx.execute(
            "INSERT INTO zcode_binding VALUES (?1,?2,?3,?4,?5)
             ON CONFLICT(root,channel) DO UPDATE SET account=excluded.account,since_ms=excluded.since_ms,guard=excluded.guard
             WHERE zcode_binding.account<>excluded.account OR zcode_binding.guard<>excluded.guard",
            params![profile, channel, account, since, guard],
        ).map_err(local_error)?;
    } else {
        tx.execute(
            "DELETE FROM zcode_binding WHERE root=?1 AND channel=?2",
            params![profile, channel],
        )
        .map_err(local_error)?;
    }
    ensure_notice_table(&tx).map_err(local_error)?;
    record_notice(&tx, root, channel, true, false).map_err(local_error)?;
    tx.commit().map_err(local_error)?;
    Ok(())
}

pub(super) fn forget_account(tx: &Transaction<'_>, account: &str) -> rusqlite::Result<()> {
    if has_table(tx, "zcode_binding")? {
        tx.execute("DELETE FROM zcode_binding WHERE account=?1", [account])?;
    }
    if has_table(tx, "zcode_backfill")? {
        tx.execute("DELETE FROM zcode_backfill WHERE account=?1", [account])?;
    }
    Ok(())
}

fn ensure_notice_table(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS zcode_association_notice (
         root TEXT NOT NULL, channel TEXT NOT NULL, seen INTEGER NOT NULL, delivered INTEGER NOT NULL,
         PRIMARY KEY(root,channel)) WITHOUT ROWID",
    )
}

fn notice_channels(
    db: &Connection,
    root: &Path,
    only_undelivered: bool,
) -> rusqlite::Result<Vec<String>> {
    let mut channels = Vec::new();
    let profile = root_id(root);
    let has_notices = has_table(db, "zcode_association_notice")?;
    let has_bindings = has_table(db, "zcode_binding")?;
    for channel in CHANNELS {
        if has_bindings
            && db.query_row(
                "SELECT EXISTS(SELECT 1 FROM zcode_binding WHERE root=?1 AND channel=?2)",
                params![profile, channel],
                |row| row.get::<_, bool>(0),
            )?
        {
            continue;
        }
        if has_notices
            && db.query_row(
                "SELECT EXISTS(SELECT 1 FROM zcode_association_notice
             WHERE root=?1 AND channel=?2 AND (seen=1 OR (?3 AND delivered=1)))",
                params![profile, channel, only_undelivered],
                |row| row.get::<_, bool>(0),
            )?
        {
            continue;
        }
        if zcode_db::latest_membership_start(root, channel)
            .ok()
            .flatten()
            .is_some()
        {
            channels.push(channel.to_owned());
        }
    }
    Ok(channels)
}

fn record_notice(
    db: &Connection,
    root: &Path,
    channel: &str,
    seen: bool,
    delivered: bool,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO zcode_association_notice VALUES (?1,?2,?3,?4)
         ON CONFLICT(root,channel) DO UPDATE SET seen=max(seen,excluded.seen), delivered=max(delivered,excluded.delivered)",
        params![root_id(root), channel, seen, delivered],
    )?;
    Ok(())
}

pub fn acknowledge_notices() -> Result<(), String> {
    let _guard = SCAN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = root()?;
    let mut db = writer(&super::state_file_path()).map_err(local_error)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(local_error)?;
    let channels = notice_channels(&tx, &root, false).map_err(local_error)?;
    if !channels.is_empty() {
        ensure_notice_table(&tx).map_err(local_error)?;
        for channel in channels {
            record_notice(&tx, &root, &channel, true, false).map_err(local_error)?;
        }
    }
    tx.commit().map_err(local_error)
}

pub fn deliver_notice(deliver: impl FnOnce() -> bool) -> Result<bool, String> {
    let _guard = SCAN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = root()?;
    if !root.join("cli/db/db.sqlite").is_file() {
        return Ok(false);
    }
    let mut db = writer(&super::state_file_path()).map_err(local_error)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(local_error)?;
    let channels = notice_channels(&tx, &root, true).map_err(local_error)?;
    if channels.is_empty() || !deliver() {
        return Ok(false);
    }
    ensure_notice_table(&tx).map_err(local_error)?;
    for channel in channels {
        record_notice(&tx, &root, &channel, false, true).map_err(local_error)?;
    }
    tx.commit().map_err(local_error)?;
    Ok(true)
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Status {
    pub available: bool,
    pub bindings: Vec<Binding>,
    pub assigned_calls: u64,
    pub assigned_tokens: u64,
    pub unassigned_calls: u64,
    pub unassigned_tokens: u64,
    pub undo: Option<String>,
    pub pending_channels: Vec<String>,
    pub selected_channel: Option<String>,
}

pub fn status() -> Result<Status, String> {
    let _guard = SCAN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = root()?;
    let path = super::state_file_path();
    let available = root.join("cli/db/db.sqlite").is_file();
    // Presentation hint only. Every attribution decision still uses the call's provider ID.
    let selected_channel = std::fs::read(root.join("v2/setting.json"))
        .ok()
        .and_then(|bytes| selected_membership(&bytes))
        .map(str::to_owned);
    let Some(db) = history::reader(&path).map_err(local_error)? else {
        return Ok(Status {
            available,
            selected_channel,
            ..Status::default()
        });
    };
    let settings = crate::storage::load_settings().unwrap_or_default();
    let active = bindings(&path, &root)
        .map_err(local_error)?
        .into_iter()
        .filter(|binding| valid_account(&settings, &binding.account))
        .collect();
    let mut status = db
        .query_row(
            "SELECT
             count(*) FILTER (WHERE account<>?1),coalesce(sum(tokens) FILTER (WHERE account<>?1),0),
             count(*) FILTER (WHERE account=?1),coalesce(sum(tokens) FILTER (WHERE account=?1),0)
         FROM usage WHERE source='zcode' AND account<>''",
            [UNASSIGNED_BUCKET],
            |r| {
                Ok(Status {
                    available,
                    bindings: active,
                    assigned_calls: r.get::<_, i64>(0)? as u64,
                    assigned_tokens: r.get::<_, i64>(1)? as u64,
                    unassigned_calls: r.get::<_, i64>(2)? as u64,
                    unassigned_tokens: r.get::<_, i64>(3)? as u64,
                    undo: None,
                    pending_channels: Vec::new(),
                    selected_channel,
                })
            },
        )
        .map_err(local_error)?;
    if available {
        status.pending_channels = notice_channels(&db, &root, false).map_err(local_error)?;
    }
    if has_table(&db, "zcode_backfill").map_err(local_error)? {
        let root = root_id(&root);
        status.undo = db
            .query_row(
                "SELECT batch FROM zcode_backfill WHERE root=?1 AND undone=0
             GROUP BY batch ORDER BY max(created_ms) DESC,batch DESC LIMIT 1",
                [root],
                |r| r.get(0),
            )
            .optional()
            .map_err(local_error)?;
    }
    Ok(status)
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowScope {
    All,
    Workflow,
    Ordinary,
}

#[derive(Deserialize, Serialize)]
pub struct Scope {
    pub channel: String,
    pub account: String,
    pub from_ms: i64,
    pub through_ms: i64,
    pub workflow: WorkflowScope,
}

impl Scope {
    fn validate(&self) -> Result<(), String> {
        let tz = Local;
        let day = |ms| super::date_key(ms, &tz);
        if membership(Some(&self.channel)).is_none()
            || self.from_ms <= 0
            || self.through_ms < self.from_ms
            || day(self.from_ms).is_none()
            || day(self.through_ms).is_none()
            || !valid_account(
                &crate::storage::load_settings().unwrap_or_default(),
                &self.account,
            )
        {
            return Err(INVALID.to_owned());
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct Preview {
    pub token: String,
    pub calls: u64,
    pub tokens: u64,
    pub workflow_calls: u64,
    pub unmatched_calls: u64,
}

#[derive(Debug, Serialize)]
struct Candidate {
    db_id: String,
    id: String,
    time: i64,
    model: String,
    session: Option<String>,
    parent: Option<String>,
    workflow: Option<String>,
    input: Option<u64>,
    output: Option<u64>,
    cache: Option<u64>,
    tokens: u64,
}

fn plan(db: &Connection, root: &Path, scope: &Scope) -> Result<(Preview, Vec<Candidate>), String> {
    let records = zcode_db::read_membership(root, &scope.channel, scope.from_ms, scope.through_ms)
        .map_err(local_error)?;
    let mut rows = Vec::new();
    let mut unmatched = 0;
    let mut find = db
        .prepare(
            "SELECT account, time=?2 AND model=?3 AND session IS ?4 AND parent IS ?5
             AND workflow IS ?6 AND input IS ?7 AND output IS ?8 AND cache IS ?9
             AND tokens=?10 AND rate_input=?7 AND rate_cache=coalesce(?9,0)
         FROM usage WHERE source='zcode' AND id=?1",
        )
        .map_err(local_error)?;
    let mut find_call = db
        .prepare(
            "SELECT json_extract(data,'$.bucket'),json_extract(data,'$.history.key')
         FROM identity_evidence WHERE kind='call' AND id=?1",
        )
        .map_err(local_error)?;
    for record in records {
        let event = record.event;
        let ids = event.history;
        let in_scope = match scope.workflow {
            WorkflowScope::All => true,
            WorkflowScope::Workflow => ids.workflow.is_some(),
            WorkflowScope::Ordinary => ids.workflow.is_none(),
        };
        if !in_scope {
            continue;
        }
        let db_id = zcode_db::call_id(&record.database_id.ok_or_else(|| INVALID.to_owned())?);
        let id = history::fingerprint(&db_id);
        let model = history::safe_model(&event.model).to_owned();
        let row = find
            .query_row(
                params![
                    id,
                    event.ts_ms,
                    model,
                    ids.session,
                    ids.parent,
                    ids.workflow,
                    ids.input.map(|n| n as i64),
                    ids.output.map(|n| n as i64),
                    ids.cache.map(|n| n as i64),
                    event.tokens as i64
                ],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
            )
            .optional()
            .map_err(local_error)?;
        let Some((account, matching)) = row else {
            unmatched += 1;
            continue;
        };
        if account != UNASSIGNED_BUCKET {
            continue;
        }
        let call = find_call
            .query_row([&db_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .optional()
            .map_err(local_error)?;
        if !matching
            || call
                .as_ref()
                .map_or(true, |(bucket, key)| bucket != &account || key != &id)
        {
            unmatched += 1;
            continue;
        }
        rows.push(Candidate {
            db_id,
            id,
            time: event.ts_ms,
            model,
            session: ids.session,
            parent: ids.parent,
            workflow: ids.workflow,
            input: ids.input,
            output: ids.output,
            cache: ids.cache,
            tokens: event.tokens,
        });
    }
    let preview = Preview {
        token: history::fingerprint(&(root_id(root), scope, &rows)),
        calls: rows.len() as u64,
        tokens: rows.iter().map(|r| r.tokens).sum(),
        workflow_calls: rows.iter().filter(|r| r.workflow.is_some()).count() as u64,
        unmatched_calls: unmatched,
    };
    Ok((preview, rows))
}

pub fn preview(scope: &Scope) -> Result<Preview, String> {
    let _guard = SCAN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    scope.validate()?;
    preview_at(&super::state_file_path(), &root()?, scope)
}

pub(super) fn preview_at(path: &Path, root: &Path, scope: &Scope) -> Result<Preview, String> {
    let db = history::reader(path)
        .map_err(local_error)?
        .ok_or_else(|| UNAVAILABLE.to_owned())?;
    plan(&db, root, scope).map(|(preview, _)| preview)
}

fn transfer(
    tx: &Transaction<'_>,
    id: &str,
    db_id: &str,
    before: &str,
    after: &str,
) -> Result<(), String> {
    let count = tx
        .execute(
            "UPDATE usage SET account=?1 WHERE source='zcode' AND id=?2 AND account=?3",
            params![after, id, before],
        )
        .map_err(local_error)?;
    let evidence = tx
        .execute(
            "UPDATE identity_evidence SET data=json_set(data,'$.bucket',?1)
         WHERE kind='call' AND id=?2 AND json_extract(data,'$.bucket')=?3
           AND json_extract(data,'$.history.key')=?4",
            params![after, db_id, before, id],
        )
        .map_err(local_error)?;
    if count != 1 || evidence != 1 {
        return Err(STALE.to_owned());
    }
    let updated = tx
        .execute(
            "UPDATE account_count SET n=n-1 WHERE account=?1 AND n>0",
            [before],
        )
        .map_err(local_error)?;
    if updated != 1 {
        return Err(UNAVAILABLE.to_owned());
    }
    tx.execute(
        "INSERT INTO account_count VALUES (?1,1) ON CONFLICT(account) DO UPDATE SET n=n+1",
        [after],
    )
    .map_err(local_error)?;
    Ok(())
}

pub fn apply(scope: &Scope, token: &str) -> Result<u64, String> {
    let _guard = SCAN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    scope.validate()?;
    let updated = apply_at(&super::state_file_path(), &root()?, scope, token)?;
    if updated > 0 {
        *super::cache_guard() = None;
    }
    Ok(updated)
}

pub(super) fn apply_at(
    path: &Path,
    root: &Path,
    scope: &Scope,
    token: &str,
) -> Result<u64, String> {
    let mut db = writer(path).map_err(local_error)?;
    let (before, _) = plan(&db, root, scope)?;
    let root_key = root_id(root);
    if before.token != token {
        if before.calls == 0 && has_table(&db, "zcode_backfill").map_err(local_error)? {
            let repeated: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM zcode_backfill WHERE batch=?1 AND root=?2 AND scope=?3 AND undone=0)",
                params![token, root_key, history::fingerprint(scope)], |r| r.get(0),
            ).map_err(local_error)?;
            if repeated {
                return Ok(0);
            }
        }
        return Err(STALE.to_owned());
    }
    if before.calls == 0 {
        return Ok(0);
    }
    let backup = path.with_extension(format!("zcode-backup-{}.sqlite", uuid::Uuid::new_v4()));
    db.execute(
        "VACUUM INTO ?1",
        [backup.to_str().ok_or_else(|| UNAVAILABLE.to_owned())?],
    )
    .map_err(local_error)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(local_error)?;
    let (current, rows) = plan(&tx, root, scope)?;
    if current.token != token {
        return Err(STALE.to_owned());
    }
    tx.execute_batch("CREATE TABLE IF NOT EXISTS zcode_backfill (
        batch TEXT NOT NULL, id TEXT NOT NULL, db_id TEXT NOT NULL, root TEXT NOT NULL,
        account TEXT NOT NULL, scope TEXT NOT NULL, created_ms INTEGER NOT NULL, undone INTEGER NOT NULL,
        PRIMARY KEY(batch,id)
    ) WITHOUT ROWID").map_err(local_error)?;
    let now = Local::now().timestamp_millis();
    let scope_key = history::fingerprint(scope);
    for row in rows {
        transfer(&tx, &row.id, &row.db_id, UNASSIGNED_BUCKET, &scope.account)?;
        tx.execute(
            "INSERT INTO zcode_backfill VALUES (?1,?2,?3,?4,?5,?6,?7,0)
             ON CONFLICT(batch,id) DO UPDATE SET created_ms=excluded.created_ms,undone=0",
            params![
                token,
                row.id,
                row.db_id,
                root_key,
                scope.account,
                scope_key,
                now
            ],
        )
        .map_err(local_error)?;
    }
    tx.execute("UPDATE generation SET value=value+1", [])
        .map_err(local_error)?;
    tx.commit().map_err(local_error)?;
    Ok(current.calls)
}

pub fn undo(token: &str) -> Result<u64, String> {
    let _guard = SCAN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let count = undo_at(&super::state_file_path(), &root()?, token)?;
    if count > 0 {
        *super::cache_guard() = None;
    }
    Ok(count)
}

pub(super) fn undo_at(path: &Path, root: &Path, token: &str) -> Result<u64, String> {
    let mut db = writer(path).map_err(local_error)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(local_error)?;
    let root = root_id(root);
    let rows = {
        let mut select = tx.prepare(
            "SELECT id,db_id,account FROM zcode_backfill WHERE batch=?1 AND root=?2 AND undone=0",
        ).map_err(local_error)?;
        let rows = select
            .query_map(params![token, root], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(local_error)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(local_error)?
    };
    if rows.is_empty() {
        return Ok(0);
    }
    for (id, db_id, account) in &rows {
        transfer(&tx, id, db_id, account, UNASSIGNED_BUCKET)?;
    }
    tx.execute(
        "UPDATE zcode_backfill SET undone=1 WHERE batch=?1 AND root=?2",
        params![token, root],
    )
    .map_err(local_error)?;
    tx.execute("UPDATE generation SET value=value+1", [])
        .map_err(local_error)?;
    tx.commit().map_err(local_error)?;
    Ok(rows.len() as u64)
}

#[cfg(test)]
mod selection_tests {
    use super::{
        ensure_notice_table, notice_channels, record_notice, selected_membership, Connection,
        CHANNELS,
    };

    #[test]
    fn selects_only_an_exact_personal_bigmodel_plan() {
        assert_eq!(
            selected_membership(
                br#"{"providerFamilyConnectionSelections":{"bigmodel":{"kind":"start-plan"}}}"#
            ),
            Some(CHANNELS[1])
        );
        assert_eq!(
            selected_membership(br#"{"providerFamilyConnectionSelections":{"bigmodel":{"kind":"individual-coding-plan"}}}"#),
            Some(CHANNELS[0])
        );
        assert_eq!(
            selected_membership(br#"{"providerFamilyConnectionSelections":{"zai":{"kind":"start-plan"},"bigmodel":{"kind":"team-coding-plan"}}}"#),
            None
        );
        assert_eq!(selected_membership(b"corrupt"), None);
    }

    #[test]
    fn delivered_notice_remains_visible_until_seen_and_survives_reopening() {
        let root = std::env::temp_dir().join(format!("kcb-zcode-notice-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("cli/db")).unwrap();
        let source = Connection::open(root.join("cli/db/db.sqlite")).unwrap();
        source.execute_batch(
            "CREATE TABLE model_usage(provider_id TEXT, started_at INTEGER, completed_at INTEGER);
             INSERT INTO model_usage VALUES ('account:bigmodel-start-plan', 1, 2);",
        ).unwrap();
        drop(source);
        let path = root.join("notice.sqlite");
        let db = Connection::open(&path).unwrap();
        ensure_notice_table(&db).unwrap();
        assert_eq!(notice_channels(&db, &root, true).unwrap(), [CHANNELS[1]]);
        record_notice(&db, &root, CHANNELS[1], false, true).unwrap();
        drop(db);

        let db = Connection::open(path).unwrap();
        assert!(notice_channels(&db, &root, true).unwrap().is_empty());
        assert_eq!(notice_channels(&db, &root, false).unwrap(), [CHANNELS[1]]);
        record_notice(&db, &root, CHANNELS[1], true, false).unwrap();
        assert!(notice_channels(&db, &root, false).unwrap().is_empty());
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
}
