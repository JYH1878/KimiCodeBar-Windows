//! Coverage is evidence from the scanner, not a side effect of opening the
//! dashboard. A clean scan at noon proves nothing about yesterday or 00:00.
use super::{Calendar, Dimension, Filter};
use crate::local_usage::{dimensions, kinds, LocalSourceHealth, SourceState, UNASSIGNED_BUCKET};
use chrono::{DateTime, TimeZone};
use rusqlite::{params, Connection, Transaction};
use std::collections::HashSet;

const GAP_MS: i64 = 15 * 60 * 1000;

#[cfg(test)]
thread_local! {
    pub(super) static COVERAGE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn bit(name: &str) -> i64 {
    match name {
        "kimi" | kinds::KIMI_CLI | kinds::WSL | kinds::EXTRA_DIR => 1,
        "claude" | kinds::CLAUDE_CODE => 2,
        "codex" => 4,
        "opencode" => 8,
        "zcode" => 16,
        _ => 0,
    }
}

pub(in crate::local_usage) fn observe<T: TimeZone>(
    tx: &Transaction<'_>,
    at: &DateTime<T>,
    sources: &[LocalSourceHealth],
) -> rusqlite::Result<()> {
    let active = sources
        .iter()
        .filter(|s| s.state == SourceState::Ok && s.files > 0)
        .fold(0, |bits, s| bits | bit(&s.kind));
    let topology = super::history::fingerprint(
        &sources
            .iter()
            .filter(|s| s.state == SourceState::Ok && s.files > 0)
            .map(|s| (&s.kind, s.ordinal, &s.label))
            .collect::<Vec<_>>(),
    );
    let clean = active != 0
        && sources.iter().all(|s| {
            !s.state.is_degraded()
                && s.state != SourceState::Idle
                && s.files_failed == 0
                && s.partial_tails == 0
                && s.lines.unrecognized == 0
        });
    let now = at.timestamp_millis();
    let date = at.date_naive();
    let start =
        super::calendar::start(date, &at.timezone()).map_err(|_| rusqlite::Error::InvalidQuery)?;
    // Only a short, successful scan interval spanning midnight can close
    // yesterday. Never repair a gap by opening the app after the fact.
    if let Some(previous) = date.pred_opt().filter(|_| now - start <= GAP_MS) {
        tx.execute(
            "UPDATE statistics_coverage SET last_ms=?1,
             reliable=reliable AND ?2 AND (sources=?3) AND (topology=?6)
             WHERE day=?4 AND last_ms>=?5 AND last_ms<?1",
            params![
                start,
                clean,
                active,
                previous.to_string(),
                now - GAP_MS,
                topology
            ],
        )?;
    }
    tx.execute(
        "INSERT INTO statistics_coverage(day,first_ms,last_ms,reliable,sources,midnight,topology)
             VALUES (?1,?2,?2,?3,?4,?5,?8)
         ON CONFLICT(day) DO UPDATE SET last_ms=excluded.last_ms,
           reliable=reliable AND ?7 AND midnight=excluded.midnight
             AND sources=excluded.sources AND topology=excluded.topology AND excluded.last_ms BETWEEN last_ms AND last_ms+?6",
        params![
            date.to_string(),
            now,
            clean && now - start <= GAP_MS,
            active,
            start,
            GAP_MS,
            clean,
            topology
        ],
    )?;
    Ok(())
}

#[derive(Default, Clone, Copy)]
pub(super) struct Evidence {
    pub seen: bool,
    pub confirmed: bool,
    pub last_ms: Option<i64>,
}

pub(super) struct Interval {
    pub days: Vec<Evidence>,
    pub current: Current,
}

// Keep only the current period's intersection of source masks and sets
// of affected identities. A child scope can exclude an unrelated gap.
pub(super) struct Current {
    reliable: bool,
    sources: i64,
    owners_with_gaps: HashSet<String>,
    sources_with_gaps: HashSet<String>,
    ambiguous_owner: bool,
}

impl Current {
    pub(super) fn confirms(&self, kind: Dimension, key: &str) -> bool {
        self.reliable
            && match kind {
                Dimension::Account => {
                    self.owners_with_gaps.is_empty()
                        || ((!self.ambiguous_owner || key == dimensions::UNKNOWN)
                            && !self
                                .owners_with_gaps
                                .contains(&dimensions::owner_digest(key)))
                }
                Dimension::Source => {
                    self.sources & bit(key) != 0
                        && !self.sources_with_gaps.contains(key)
                        && !self.sources_with_gaps.contains(dimensions::UNKNOWN)
                }
                _ => self.owners_with_gaps.is_empty(),
            }
    }
}

pub(super) fn load(
    db: &Connection,
    calendar: &Calendar,
    at: i64,
    filter: &Filter,
) -> rusqlite::Result<Interval> {
    #[cfg(test)]
    COVERAGE_READS.with(|reads| reads.set(reads.get() + 1));
    let days = &calendar.days;
    let middle = calendar.middle();
    let mut throughout = !0;
    let mut out = vec![Evidence::default(); days.len()];
    let mut stmt = db.prepare(
        "SELECT day,midnight,first_ms,last_ms,reliable,sources FROM statistics_coverage
         WHERE day BETWEEN ?1 AND ?2 ORDER BY day",
    )?;
    let mut rows = stmt.query(params![
        days[0].date.to_string(),
        days[days.len() - 1].date.to_string()
    ])?;
    let mut i = 0;
    while let Some(row) = rows.next()? {
        let date: String = row.get(0)?;
        while i < days.len() && days[i].date.to_string() < date {
            i += 1;
        }
        if i == days.len() || days[i].date.to_string() != date {
            continue;
        }
        let day = days[i];
        let first: i64 = row.get(2)?;
        let last: i64 = row.get(3)?;
        let sources: i64 = row.get(5)?;
        if i >= middle {
            throughout &= sources;
        }
        let source_ok = filter
            .source
            .as_deref()
            .map_or(sources != 0, |s| sources & bit(s) != 0);
        let covered_end = if at < day.until {
            (at.saturating_sub(GAP_MS)..=at).contains(&last)
        } else {
            last == day.until
        };
        out[i] = Evidence {
            seen: true,
            last_ms: (day.from..=day.until).contains(&last).then_some(last),
            confirmed: source_ok
                && day.from == row.get::<_, i64>(1)?
                && (day.from..=day.from.saturating_add(GAP_MS)).contains(&first)
                && last >= first
                && covered_end
                && row.get::<_, bool>(4)?,
        };
    }
    let mut current = Current {
        reliable: out[middle..].iter().all(|e| e.confirmed),
        sources: throughout,
        owners_with_gaps: HashSet::new(),
        sources_with_gaps: HashSet::new(),
        ambiguous_owner: false,
    };
    // An unknown owner or source could have been a match before deletion.
    // A different known owner/source still rules the deleted record out.
    let owner = filter.account.as_deref().map(dimensions::owner_digest);
    let uncertain = filter
        .account
        .as_deref()
        .is_some_and(|key| key != dimensions::UNKNOWN);
    let unassigned = super::history::fingerprint(UNASSIGNED_BUCKET);
    let unknown = super::history::fingerprint(dimensions::UNKNOWN);
    let mut gaps = db.prepare(
        "SELECT start_ms,until_ms,source,owner FROM statistics_gaps WHERE start_ms<?2 AND until_ms>?1
        AND (?3 IS NULL OR owner IN (?3,?4,?5))",
    )?;
    let mut gap_rows = gaps.query(params![
        days[0].from,
        days[days.len() - 1].until,
        owner,
        uncertain.then_some(&unassigned),
        uncertain.then_some(&unknown)
    ])?;
    while let Some(row) = gap_rows.next()? {
        let raw: String = row.get(2)?;
        let source = dimensions::source(&raw);
        if source != dimensions::UNKNOWN && filter.source.as_deref().is_some_and(|s| source != s) {
            continue;
        }
        let start: i64 = row.get(0)?;
        let until: i64 = row.get(1)?;
        if until <= start {
            return Err(rusqlite::Error::InvalidQuery);
        }
        let first = days.partition_point(|d| d.until <= start);
        let end = days.partition_point(|d| d.from < until);
        if end > middle && first < end {
            let owner: String = row.get(3)?;
            current.ambiguous_owner |= owner == unassigned || owner == unknown;
            current.owners_with_gaps.insert(owner);
            current.sources_with_gaps.insert(source.to_owned());
        }
        for evidence in &mut out[first..end] {
            evidence.confirmed = false;
        }
    }
    Ok(Interval { days: out, current })
}
