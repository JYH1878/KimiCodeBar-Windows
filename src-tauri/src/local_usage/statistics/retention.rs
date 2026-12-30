//! Policy is opt-in and lives in the ledger, not in a disposable scan cache.
//! A preview is bound to the database, generation, local interval and owner.
//! The writer rechecks it inside an immediate transaction under SCAN_LOCK.
use super::{calendar, history, redact::Targets, Error, Result};
use crate::local_usage::{
    cache_guard,
    state::{self, ScanState},
    state_file_path, SCAN_LOCK,
};
use chrono::{DateTime, Days, Local, NaiveDate, TimeZone};
use rusqlite::{params, Connection, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::Path};

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub from: Option<NaiveDate>,
    pub through: NaiveDate,
    pub account: Option<String>,
    pub all_accounts: bool,
}

#[derive(Debug, Serialize)]
pub struct Preview {
    pub token: String,
    pub calls: u64,
    pub tokens: Option<u64>,
    pub accounts: u64,
}

#[derive(Debug, Serialize)]
pub struct Policy {
    pub days: Option<u16>,
    pub today: NaiveDate,
}

fn valid_days(days: Option<u16>) -> bool {
    matches!(days, None | Some(30 | 90 | 180 | 365))
}

fn read_policy(db: &Connection) -> rusqlite::Result<Option<u16>> {
    let days = db.query_row(
        "SELECT retention FROM statistics_meta WHERE id=1",
        [],
        |r| r.get(0),
    )?;
    if !valid_days(days) {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(days)
}

pub fn policy() -> Result<Policy> {
    Ok(Policy {
        days: read_policy(&super::reader(&state_file_path())?)?,
        today: Local::now().date_naive(),
    })
}

pub fn set_policy(days: Option<u16>) -> Result<Policy> {
    let _guard = SCAN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    set_policy_at(&state_file_path(), days)?;
    Ok(Policy {
        days,
        today: Local::now().date_naive(),
    })
}

pub(in crate::local_usage) fn set_policy_at(path: &Path, days: Option<u16>) -> Result<()> {
    if !valid_days(days) {
        return Err(Error::Invalid);
    }
    let mut db = history::open(path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if tx.execute("UPDATE statistics_meta SET retention=?1 WHERE id=1", [days])? != 1 {
        return Err(Error::Unavailable);
    }
    tx.commit()?;
    Ok(())
}

#[derive(Serialize)]
struct Selection<'a> {
    start: i64,
    until: i64,
    owner: Option<&'a str>,
}

impl Scope {
    fn selection<T: TimeZone>(&self, now: &DateTime<T>) -> Result<Selection<'_>> {
        if self.account.is_none() != self.all_accounts
            || self
                .account
                .as_deref()
                .is_some_and(|s| s.trim().is_empty() || s.len() > 128)
            || self.through > now.date_naive()
            || self.from.is_some_and(|from| from > self.through)
        {
            return Err(Error::Invalid);
        }
        let tz = now.timezone();
        let start = self
            .from
            .map(|d| calendar::start(d, &tz))
            .transpose()?
            .unwrap_or(i64::MIN);
        let until = calendar::start(self.through.succ_opt().ok_or(Error::Invalid)?, &tz)?;
        if start >= until {
            return Err(Error::Invalid);
        }
        Ok(Selection {
            start,
            until,
            owner: self.account.as_deref(),
        })
    }
}

const SELECTED: &str = "account<>'' AND time>=?1 AND time<?2 AND (?3 IS NULL OR account=?3)";

impl Selection<'_> {
    fn preview(&self, db: &Connection) -> Result<Preview> {
        let (db_id,generation):(String,i64)=db.query_row(
            "SELECT identity,value FROM statistics_meta CROSS JOIN generation WHERE statistics_meta.id=1 AND generation.id=1",
            [],|r|Ok((r.get(0)?,r.get(1)?)))?;
        let (calls, tokens, accounts): (i64, Option<i64>, i64) = db.query_row(
            &format!(
                "SELECT count(*),sum(CASE WHEN tokens>0 OR complete=1 THEN tokens END),
                 count(DISTINCT account) FROM usage WHERE {SELECTED}"
            ),
            params![self.start, self.until, self.owner],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if tokens.is_some_and(|n| !(0..=(1 << 53) - 1).contains(&n)) {
            return Err(Error::TooLarge);
        }
        Ok(Preview {
            token: history::fingerprint(&(db_id, generation, self, calls, tokens, accounts)),
            calls: calls as u64,
            tokens: tokens.map(|n| n as u64),
            accounts: accounts as u64,
        })
    }

    fn erase<T: TimeZone>(
        &self,
        tx: &Transaction<'_>,
        state: &mut ScanState,
        tz: &T,
    ) -> rusqlite::Result<usize> {
        let mut targets = Targets::default();
        let mut gaps = HashSet::new();
        let mut count = 0;
        {
            let mut stmt = tx.prepare(&format!(
                "SELECT source,id,account,time FROM usage WHERE {SELECTED}"
            ))?;
            let mut rows = stmt.query(params![self.start, self.until, self.owner])?;
            while let Some(row) = rows.next()? {
                let source: String = row.get(0)?;
                let owner: String = row.get(2)?;
                let instant = tz
                    .timestamp_millis_opt(row.get(3)?)
                    .single()
                    .ok_or(rusqlite::Error::InvalidQuery)?;
                targets.include(&source, &row.get::<_, String>(1)?);
                let source = crate::local_usage::dimensions::source(&source).to_owned();
                gaps.insert((instant.date_naive(), history::fingerprint(&owner), source));
                count += 1;
            }
        }
        if count == 0 {
            return Ok(0);
        }
        let sql=format!("UPDATE usage SET account='',session=NULL,parent=NULL,workflow=NULL,time=0,day='',model='',
            tokens=0,input=NULL,output=NULL,cache=NULL,rate_input=0,rate_cache=0,
            project=NULL,project_name=NULL,agent=NULL,raw_input=NULL,cache_write=NULL,reasoning=NULL,complete=NULL
            WHERE {SELECTED}");
        let changed = tx.execute(&sql, params![self.start, self.until, self.owner])?;
        if changed != count {
            return Err(rusqlite::Error::InvalidQuery);
        }
        targets.scrub(tx, state)?;
        // Keep the interval of an affected natural day, never the exact
        // call timestamp. The user's time zone may change after cleanup.
        let mut gap = tx.prepare(
            "INSERT OR IGNORE INTO statistics_gaps(start_ms,until_ms,owner,source) VALUES(?1,?2,?3,?4)"
        )?;
        for (date, owner, source) in gaps {
            let day = calendar::Day::new(date, tz).map_err(|_| rusqlite::Error::InvalidQuery)?;
            gap.execute(params![day.from, day.until, owner, source])?;
        }
        // The ledger trigger updates account_count exactly once per row.
        for (id, agg) in &mut state.buckets {
            if self.owner.map_or(true, |owner| owner == id) {
                agg.step_samples
                    .retain(|sample| sample.ts_ms < self.start || sample.ts_ms >= self.until);
            }
        }
        Ok(changed)
    }
}

pub(in crate::local_usage) fn erase_account_rows(
    tx: &Transaction<'_>,
    state: &mut ScanState,
    account: &str,
) -> rusqlite::Result<usize> {
    Selection {
        start: i64::MIN,
        until: i64::MAX,
        owner: Some(account),
    }
    .erase(tx, state, &Local)
}

pub fn preview(scope: Scope) -> Result<Preview> {
    preview_at(&state_file_path(), &scope, Local::now())
}

pub(in crate::local_usage) fn preview_at<T: TimeZone>(
    path: &Path,
    scope: &Scope,
    now: DateTime<T>,
) -> Result<Preview> {
    scope.selection(&now)?.preview(&super::reader(path)?)
}

pub fn apply(scope: Scope, token: String) -> Result<u64> {
    let _guard = SCAN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let result = apply_at(&state_file_path(), &scope, &token, Local::now());
    if matches!(result, Ok(1..) | Err(Error::CacheFailed)) {
        *cache_guard() = None;
    }
    result
}

pub(in crate::local_usage) fn apply_at<T: TimeZone>(
    path: &Path,
    scope: &Scope,
    token: &str,
    now: DateTime<T>,
) -> Result<u64> {
    let selection = scope.selection(&now)?;
    let mut db = history::open(path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let preview = selection.preview(&tx)?;
    if preview.token != token {
        return Err(Error::Stale);
    }
    if preview.calls == 0 {
        return Ok(0);
    }
    let mut state = state::load_state(path);
    let generation: i64 = tx.query_row("SELECT value FROM generation", [], |r| r.get(0))?;
    if generation != state.history_generation {
        state = state::fresh_state();
    }
    let changed = selection.erase(&tx, &mut state, &now.timezone())?;
    if changed as u64 != preview.calls {
        return Err(Error::Stale);
    }
    tx.execute("UPDATE generation SET value=value+1", [])?;
    history::load_buckets(&tx, &mut state, now.date_naive())?;
    state.history_generation = generation + 1;
    tx.commit()?;
    // SQLite remains authoritative even after power loss between these two
    // writes. A missed cursor generation forces revalidation on next scan.
    state::save_state(path, &state).map_err(|_| Error::CacheFailed)?;
    Ok(changed as u64)
}

pub(in crate::local_usage) fn automatic<T: TimeZone>(
    tx: &Transaction<'_>,
    state: &mut ScanState,
    now: &DateTime<T>,
) -> rusqlite::Result<bool> {
    let Some(days) = read_policy(tx)? else {
        return Ok(false);
    };
    let date = now
        .date_naive()
        .checked_sub_days(Days::new(u64::from(days - 1)))
        .ok_or(rusqlite::Error::InvalidQuery)?;
    let until =
        calendar::start(date, &now.timezone()).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let selection = Selection {
        start: i64::MIN,
        until,
        owner: None,
    };
    Ok(selection.erase(tx, state, &now.timezone())? > 0)
}
