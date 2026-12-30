//! Demand-driven statistics over the effective ledger. Scanner code records
//! only a coverage observation and (if opted in) enforces retention.
mod calendar;
#[cfg(test)]
mod classification_tests;
pub(super) mod coverage;
mod export;
mod interactive;
mod query;
mod redact;
pub(super) mod retention;
#[cfg(test)]
pub(super) use export::export_at;
pub use export::{export, Format, Receipt};
pub use interactive::Interactive;
pub use retention::{apply, policy, preview, set_policy, Policy, Preview, Scope};

use super::history;
use calendar::Calendar;
use chrono::{DateTime, Local, NaiveDate, TimeZone};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[cfg(test)]
pub(super) use query::plans;
pub use query::{Choices, Dimension, Overview, Page};
pub(super) type Result<T> = std::result::Result<T, Error>;
const INVALID: Error = Error::Invalid;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Error {
    Invalid,
    Unavailable,
    Stale,
    TooLarge,
    ExportFailed,
    CacheFailed,
}

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Unavailable
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Filter {
    pub days: u16,
    pub day: Option<NaiveDate>,
    pub project: Option<String>,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub account: Option<String>,
    pub source: Option<String>,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            days: 7,
            day: None,
            project: None,
            agent: None,
            model: None,
            account: None,
            source: None,
        }
    }
}

impl Filter {
    fn validate(&self) -> Result<()> {
        if [
            &self.project,
            &self.agent,
            &self.model,
            &self.account,
            &self.source,
        ]
        .into_iter()
        .flatten()
        .any(|s| s.is_empty() || s.len() > 128 || s.chars().any(char::is_control))
            || self
                .source
                .as_deref()
                .is_some_and(|s| super::dimensions::source(s) != s)
        {
            return Err(INVALID);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub at_ms: i64,
    pub key: String,
}

// WAL is enabled lazily for the app's own ledger. The long reader does not
// acquire SCAN_LOCK, hold a rollback-journal lock or touch source databases.
fn reader(path: &Path) -> Result<Connection> {
    let ready = |db: &Connection| -> rusqlite::Result<bool> {
        Ok(history::has_statistics(db)?
            && db.pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0))? == "wal")
    };
    let db = match history::reader(path)? {
        Some(db) if ready(&db)? => db,
        _ => {
            // Serialize only first-use schema/journal setup with the scanner.
            let _guard = super::SCAN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let writer = history::open(path)?;
            writer.pragma_update(None, "journal_mode", "WAL")?;
            if !ready(&writer)? {
                return Err(Error::Unavailable);
            }
            drop(writer);
            history::reader(path)?.ok_or(Error::Unavailable)?
        }
    };
    // Bounded demand paging avoids repeated random disk reads without
    // allocating a large page cache on a background scanner connection.
    db.execute_batch("PRAGMA mmap_size=67108864; PRAGMA query_only=ON; BEGIN")?;
    Ok(db)
}

#[cfg(test)]
thread_local! {
    pub(super) static STATISTICS_READS: std::cell::Cell<usize> = const {std::cell::Cell::new(0)};
}

struct Read<'a> {
    db: Connection,
    end: Option<tokio::sync::watch::Receiver<()>>,
    filter: &'a Filter,
    calendar: Calendar,
    snapshot: Snapshot,
}

impl<'a> Read<'a> {
    fn new<T: TimeZone>(
        path: &Path,
        filter: &'a Filter,
        now: DateTime<T>,
        snapshot: Option<&Snapshot>,
    ) -> Result<Self> {
        filter.validate()?;
        let at = if let Some(previous) = snapshot {
            let at = now
                .timezone()
                .timestamp_millis_opt(previous.at_ms)
                .single()
                .ok_or(INVALID)?;
            if at > now || at.date_naive() != now.date_naive() {
                return Err(Error::Stale);
            }
            at
        } else {
            now
        };
        let calendar = Calendar::new(filter, &at)?;
        #[cfg(test)]
        STATISTICS_READS.with(|count| count.set(count.get() + 1));
        let db = reader(path)?;
        let (id, generation): (String,i64) = db.query_row(
            "SELECT identity,value FROM statistics_meta CROSS JOIN generation WHERE statistics_meta.id=1 AND generation.id=1",
            [], |r| Ok((r.get(0)?,r.get(1)?)),
        )?;
        let at_ms = at.timestamp_millis();
        let key = history::fingerprint(&(
            id,
            generation,
            filter,
            at_ms,
            calendar.current_from(),
            calendar.until,
        ));
        let stamp = Snapshot { at_ms, key };
        if snapshot.is_some_and(|s| s != &stamp) {
            return Err(Error::Stale);
        }
        Ok(Self {
            db,
            end: None,
            filter,
            calendar,
            snapshot: stamp,
        })
    }
}

pub fn overview(filter: Filter) -> Result<Overview> {
    overview_at(&super::state_file_path(), &filter, Local::now())
}

pub(super) fn overview_at<T: TimeZone>(
    path: &Path,
    filter: &Filter,
    now: DateTime<T>,
) -> Result<Overview> {
    Read::new(path, filter, now, None)?.overview()
}

pub fn choices(
    filter: Filter,
    snapshot: Snapshot,
    dimension: Dimension,
    offset: u32,
) -> Result<Choices> {
    Read::new(
        &super::state_file_path(),
        &filter,
        Local::now(),
        Some(&snapshot),
    )?
    .choices(dimension, offset)
}

pub fn page(filter: Filter, snapshot: Snapshot, offset: u32) -> Result<Page> {
    page_at(
        &super::state_file_path(),
        &filter,
        Local::now(),
        &snapshot,
        offset,
    )
}

pub(super) fn page_at<T: TimeZone>(
    path: &Path,
    filter: &Filter,
    now: DateTime<T>,
    snapshot: &Snapshot,
    offset: u32,
) -> Result<Page> {
    Read::new(path, filter, now, Some(snapshot))?.page(offset)
}

#[cfg(test)]
mod concurrent_tests {
    use super::*;

    #[test]
    fn live_snapshot_does_not_block_a_zero_timeout_writer_and_stays_consistent() {
        let dir = std::env::temp_dir().join(format!("kcb-wal-{}", uuid::Uuid::new_v4()));
        let path = dir.join("scan-state.json");
        let filter = Filter::default();
        let at = chrono::Utc.with_ymd_and_hms(2027, 1, 15, 9, 0, 0).unwrap();
        {
            let snapshot = Read::new(&path, &filter, at, None).unwrap();
            let mut writer = history::open(&path).unwrap();
            writer.busy_timeout(std::time::Duration::ZERO).unwrap();
            let tx = writer
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .unwrap();
            tx.execute(
                "INSERT INTO usage(source,id,account,time,day,model,tokens,rate_input,rate_cache)
                VALUES ('kimi','call','a',?1,'2027-01-15','m',21,0,0)",
                [at.timestamp_millis()],
            )
            .unwrap();
            tx.execute("UPDATE generation SET value=value+1", [])
                .unwrap();
            tx.commit().unwrap();
            assert!(snapshot.page(0).unwrap().calls.is_empty());
            assert_eq!(
                overview_at(&path, &filter, at).unwrap().current.tokens,
                Some(21)
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod choice_tests {
    use super::*;

    #[test]
    fn high_cardinality_labels_stay_bounded_and_can_be_paged_in_order() {
        let dir = std::env::temp_dir().join(format!("kcb-more-{}", uuid::Uuid::new_v4()));
        let path = dir.join("scan-state.json");
        let at = chrono::Utc.with_ymd_and_hms(2026, 7, 2, 8, 15, 0).unwrap();
        let db = history::open(&path).unwrap();
        db.execute(
            "WITH RECURSIVE labels(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM labels WHERE n<205)
            INSERT INTO usage(source,id,account,time,day,model,agent,tokens,rate_input,rate_cache)
            SELECT 'codex',n,'owner',?1,'2026-07-02','m','agent-'||n,n,0,0 FROM labels",
            [at.timestamp_millis()],
        )
        .unwrap();
        drop(db);
        let filter = Filter::default();
        let result = overview_at(&path, &filter, at).unwrap();
        assert_eq!(result.facets.agent.entries.len(), 100);
        assert!(result.facets.agent.more);
        assert_eq!(result.facets.agent.entries[99].tokens, Some(106));
        {
            let read = Read::new(&path, &filter, at, Some(&result.snapshot)).unwrap();
            let next = read.choices(Dimension::Agent, 100).unwrap();
            assert_eq!(next.entries.len(), 100);
            assert!(next.more);
            assert_eq!(next.entries[0].tokens, Some(105));
            let last = read.choices(Dimension::Agent, 200).unwrap();
            assert_eq!(last.entries.len(), 5);
            assert!(!last.more);
            assert_eq!(last.entries[4].tokens, Some(1));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
