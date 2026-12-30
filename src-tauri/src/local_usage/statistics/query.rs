#[cfg(test)]
mod compact_tests;
mod keys;
#[cfg(test)]
mod page_tests;
mod zero;

use super::{coverage, Error, Filter, Read, Result};
use crate::local_usage::{dimensions::UNKNOWN, SECONDARY_SENTINEL, UNASSIGNED_BUCKET};
use chrono::NaiveDate;
use keys::project_name;
use rusqlite::{params_from_iter, types::Value, Connection, Row};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use zero::Zeroes;

const PAGE: usize = 30;
const OPTIONS: usize = 100;
const MAX_ALIAS_KEYS: usize = 512;
const MAX_ALIAS_BYTES: usize = 1024;
const MAX_SAFE: u64 = (1u64 << 53) - 1;

// Same projection, predicates and tie break for summaries, pages and exports.
// v7's Kimi/Claude input was cache-inclusive. Old fabricated zeroes are
// deliberately not used as proof of a measured component.
const GROUP_FIELDS: &str = "time,source,account,project,project_name,agent,model,
 CASE WHEN tokens>0 OR complete=1 THEN tokens END";
const DETAILS: &str = ",
 CASE WHEN complete IS NOT NULL THEN raw_input
      WHEN source IN ('opencode','zcode') THEN input
      WHEN source='codex' THEN nullif(input,0) END,
 CASE WHEN complete IS NULL AND source IN ('kimi','claude','codex') THEN nullif(output,0) ELSE output END,
 CASE WHEN complete IS NULL AND source IN ('kimi','claude') THEN nullif(cache,0) ELSE cache END,
 cache_write,reasoning,coalesce(complete,0)";

// Seek distinct values in the existing dimension index, then probe the
// requested time range for each value. Keeping time out of MIN avoids
// walking years of older entries before reaching a narrow date range.
pub(super) fn alias_sql(kind: Dimension) -> String {
    let column = kind.column();
    let index = format!("usage INDEXED BY usage_{column}_time");
    format!(
        "WITH RECURSIVE names(v) AS (
            SELECT min({column}) FROM {index} WHERE account<>''
            UNION ALL
            SELECT (SELECT min({column}) FROM {index}
                WHERE account<>'' AND {column}>names.v)
            FROM names WHERE v IS NOT NULL
         )
         SELECT v, EXISTS(SELECT 1 FROM {index} WHERE account<>'' AND {column}=names.v
                AND time>=?1 AND time<?2) FROM names WHERE v IS NOT NULL
         UNION ALL SELECT NULL,1 WHERE EXISTS(
            SELECT 1 FROM {index} WHERE account<>'' AND {column} IS ?3 AND time>=?1 AND time<?2)"
    )
}

#[derive(Default)]
struct Aliases {
    names: Vec<String>,
    nullable: bool,
}

impl Aliases {
    // Bound both the number of index seeks and the bytes bound to SQL.
    // None requests a streaming comparison, never a truncated set.
    fn find(db: &Connection, kind: Dimension, from: i64, until: i64) -> Result<Option<Self>> {
        let mut stmt = db.prepare(&alias_sql(kind))?;
        let mut rows = stmt.query(rusqlite::params![from, until, Option::<&str>::None])?;
        let mut out = Self::default();
        let mut count = 0;
        while let Some(row) = rows.next()? {
            count += 1;
            if count > MAX_ALIAS_KEYS {
                return Ok(None);
            }
            if !row.get::<_, bool>(1)? {
                continue;
            }
            match text(row, 0)? {
                None => out.nullable = true,
                Some(name) if name.len() > MAX_ALIAS_BYTES => return Ok(None),
                // Include the unresolved sentinel here. Its source decides
                // exact bucket membership in the final predicate.
                Some(name) if kind.key("", name) == UNKNOWN => out.names.push(name.to_owned()),
                Some(_) => {}
            }
        }
        Ok(Some(out))
    }

    fn bind(self, kind: Dimension, args: &mut Vec<Value>) -> Option<String> {
        let column = kind.column();
        let mut clauses = Vec::new();
        if self.nullable {
            clauses.push(format!("{column} IS NULL"));
        }
        if !self.names.is_empty() {
            let params = vec!["?"; self.names.len()].join(",");
            clauses.push(format!("{column} IN ({params})"));
            args.extend(self.names.into_iter().map(Value::Text));
        }
        (!clauses.is_empty()).then(|| clauses.join(" OR "))
    }
}

struct Predicate<'a> {
    sql: String,
    args: Vec<Value>,
    index: &'static str,
    // Common restrictions and the parameter slots for a small model-only
    // union. All other shapes keep the ordinary partitioned query.
    model_ranges: Option<(String, std::ops::RangeInclusive<usize>)>,
    // Rare non-invertible keys are checked while streaming the indexed
    // interval. An OFFSET must never be applied before this check.
    remaining: Vec<(Dimension, &'a str)>,
}

impl<'a> Predicate<'a> {
    fn new(db: &Connection, filter: &'a Filter, from: i64, until: i64) -> Result<Self> {
        // Without statistics SQLite tends to pick the low-cardinality source
        // index, even when a concrete project is more selective.
        let index = if filter.project.as_deref().is_some_and(|s| s != UNKNOWN) {
            " INDEXED BY usage_project_time"
        } else {
            ""
        };
        let mut p = Self {
            sql: String::from("account<>'' AND time>=?1 AND time<?2"),
            args: vec![from.into(), until.into()],
            index,
            model_ranges: None,
            remaining: Vec::new(),
        };
        for (kind, value) in keys::selected(filter) {
            let column = kind.column();
            if value == UNKNOWN && !matches!(kind, Dimension::Account) {
                let Some(aliases) = Aliases::find(db, kind, from, until)? else {
                    p.remaining.push((kind, value));
                    continue;
                };
                if matches!(kind, Dimension::Model) {
                    if aliases.names.iter().any(|n| n == SECONDARY_SENTINEL) {
                        p.args.push(SECONDARY_SENTINEL.to_owned().into());
                        p.sql.push_str(&format!(
                            " AND NOT (source='kimi' AND model IS ?{})",
                            p.args.len()
                        ));
                    }
                    if !aliases.nullable
                        && (2..=8).contains(&aliases.names.len())
                        && keys::selected(filter).count() == 1
                    {
                        let slots = p.args.len() + 1..=p.args.len() + aliases.names.len();
                        p.model_ranges = Some((p.sql.clone(), slots));
                    }
                }
                if let Some(clause) = aliases.bind(kind, &mut p.args) {
                    p.sql.push_str(&format!(" AND ({clause})"));
                } else {
                    return Ok(p.empty());
                }
            } else if matches!(kind, Dimension::Account) && kind.context_dependent(value) {
                if let Some(raw) = super::history::masked_owner(db, value)? {
                    p.sql.push_str(" AND account=?");
                    p.args.push(raw.into());
                } else {
                    return Ok(p.empty());
                }
            } else if kind.key("kimi", value) != value {
                // Never allow a guessed, private spelling as a second key.
                return Ok(p.empty());
            } else {
                p.sql.push_str(&format!(" AND {column}=?"));
                p.args.push(value.to_owned().into());
                if matches!(kind, Dimension::Model) && value == SECONDARY_SENTINEL {
                    p.sql.push_str(" AND source='kimi'");
                }
            }
        }
        Ok(p)
    }

    fn empty(mut self) -> Self {
        // Bind false at execution time. A literal AND 0 lets SQLite drop
        // account<>'' before planning, making the partial project index
        // ineligible even though the query explicitly requests it.
        self.sql.push_str(" AND ?");
        self.args.push(0.into());
        self
    }

    fn matches(&self, row: &Row<'_>) -> Result<bool> {
        for &(dimension, value) in &self.remaining {
            if dimension.read(row)? != value {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn select(&self, paged: bool) -> String {
        let Self { index, sql, .. } = self;
        if paged {
            // Apply OFFSET to narrow index entries. Fetch at most PAGE+1
            // full records and order those once more after the key lookup.
            let keys = if let Some((common, slots)) = &self.model_ranges {
                // IN over several models forces a sort of all matches.
                // Merge disjoint index streams so LIMIT can stop early.
                let ranges = slots
                    .clone()
                    .map(|slot| {
                        format!(
                            "SELECT time,source,id FROM usage INDEXED BY usage_model_time
                     WHERE {common} AND model=?{slot}"
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" UNION ALL ");
                format!("SELECT source,id FROM ({ranges} ORDER BY time DESC,source,id LIMIT ? OFFSET ?)")
            } else {
                format!("SELECT source,id FROM usage{index} WHERE {sql} ORDER BY time DESC,source,id LIMIT ? OFFSET ?")
            };
            format!("SELECT {GROUP_FIELDS}{DETAILS} FROM usage WHERE (source,id) IN ({keys}) ORDER BY time DESC,source,id")
        } else {
            self.ordered(DETAILS)
        }
    }

    fn ordered(&self, details: &str) -> String {
        let Self { index, sql, .. } = self;
        format!("SELECT {GROUP_FIELDS}{details} FROM usage{index} WHERE {sql} ORDER BY time DESC,source,id")
    }
}

fn text<'a>(r: &'a Row<'_>, column: usize) -> rusqlite::Result<Option<&'a str>> {
    match r.get_ref(column)? {
        rusqlite::types::ValueRef::Null => Ok(None),
        other => other
            .as_str()
            .map(Some)
            .map_err(|_| rusqlite::Error::InvalidQuery),
    }
}

fn required<'a>(r: &'a Row<'_>, column: usize) -> rusqlite::Result<&'a str> {
    text(r, column)?.ok_or(rusqlite::Error::InvalidQuery)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Call {
    pub time: i64,
    pub source: String,
    pub account: String,
    pub project: Option<String>,
    pub project_name: Option<String>,
    pub agent: Option<String>,
    pub model: String,
    pub tokens: Option<u64>,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub reasoning: Option<u64>,
    pub cache_in_input: bool,
    pub complete: bool,
}

impl Call {
    fn read(r: &Row<'_>) -> Result<Self> {
        let source = Dimension::Source.read(r)?;
        let project = Dimension::Project.read(r)?;
        let agent = Dimension::Agent.read(r)?;
        let [tokens, input, output, cache_read, cache_write, reasoning] = counts(r)?;
        Ok(Self {
            time: r.get(0)?,
            cache_in_input: matches!(source.as_ref(), "codex" | "zcode"),
            source: source.into_owned(),
            account: Dimension::Account.read(r)?.into_owned(),
            project_name: project_name(r, &project)?.map(str::to_owned),
            project: (project != UNKNOWN).then(|| project.into_owned()),
            agent: (agent != UNKNOWN).then(|| agent.into_owned()),
            model: Dimension::Model.read(r)?.into_owned(),
            tokens,
            input,
            output,
            cache_read,
            cache_write,
            reasoning,
            complete: r.get(13)?,
        })
    }
}

fn count(r: &Row<'_>, index: usize) -> Result<Option<u64>> {
    r.get::<_, Option<i64>>(index)?
        .map(|n| u64::try_from(n).map_err(|_| Error::Invalid))
        .transpose()
}

fn counts(r: &Row<'_>) -> Result<[Option<u64>; 6]> {
    let parts = [
        count(r, 7)?,
        count(r, 8)?,
        count(r, 9)?,
        count(r, 10)?,
        count(r, 11)?,
        count(r, 12)?,
    ];
    if parts.iter().flatten().any(|&n| n > MAX_SAFE) {
        return Err(Error::TooLarge);
    }
    Ok(parts)
}

fn add(sum: &mut Option<u64>, value: Option<u64>) -> Result<()> {
    if let Some(n) = value {
        *sum = Some(
            sum.unwrap_or_default()
                .checked_add(n)
                .filter(|&s| s <= MAX_SAFE)
                .ok_or(Error::TooLarge)?,
        );
    }
    Ok(())
}

#[derive(Debug, Default, Serialize)]
pub struct Part {
    pub tokens: Option<u64>,
    pub known: u64,
}

impl Part {
    fn push(&mut self, value: Option<u64>) -> Result<()> {
        self.known += u64::from(value.is_some());
        add(&mut self.tokens, value)
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Parts {
    pub input: Part,
    pub output: Part,
    pub cache_read: Part,
    pub cache_write: Part,
    pub reasoning: Part,
}

impl Parts {
    fn push(&mut self, parts: [Option<u64>; 6]) -> Result<()> {
        self.input.push(parts[1])?;
        self.output.push(parts[2])?;
        self.cache_read.push(parts[3])?;
        self.cache_write.push(parts[4])?;
        self.reasoning.push(parts[5])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Coverage {
    Recorded,
    Zero,
    Partial,
    Missing,
}

#[derive(Debug, Serialize)]
pub struct Daily {
    pub day: NaiveDate,
    pub calls: u64,
    pub tokens: Option<u64>,
    pub coverage: Coverage,
    pub last_scan_ms: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct Period {
    pub from: NaiveDate,
    pub through: NaiveDate,
    pub ongoing: bool,
    pub calls: u64,
    pub tokens: Option<u64>,
    pub coverage: Coverage,
    pub covered_days: usize,
    pub parts: Parts,
}

impl Period {
    fn from_days(days: &[Daily], ongoing: bool, parts: Parts) -> Result<Self> {
        let mut tokens = None;
        let mut calls = 0;
        let mut covered_days = 0;
        for day in days {
            add(&mut tokens, day.tokens)?;
            calls += day.calls;
            covered_days +=
                usize::from(matches!(day.coverage, Coverage::Zero | Coverage::Recorded));
        }
        let coverage = if covered_days == days.len() {
            if tokens == Some(0) {
                Coverage::Zero
            } else {
                Coverage::Recorded
            }
        } else if days.iter().all(|d| d.coverage == Coverage::Missing) {
            Coverage::Missing
        } else {
            if tokens == Some(0) {
                tokens = None;
            }
            Coverage::Partial
        };
        Ok(Self {
            from: days[0].day,
            through: days[days.len() - 1].day,
            calls,
            tokens,
            coverage,
            covered_days,
            ongoing,
            parts,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Entry {
    pub value: String,
    pub name: Option<String>,
    pub calls: u64,
    pub tokens: Option<u64>,
}

#[derive(Debug, Default, Serialize)]
pub struct Choices {
    pub entries: Vec<Entry>,
    pub more: bool,
}

// Until pagination the map key is the only owner of the public value.
#[derive(Debug, Default)]
struct Group {
    name: Option<Box<str>>,
    calls: u64,
    tokens: Option<u64>,
}

#[derive(Debug, Default)]
struct Groups(HashMap<Box<str>, Group>);

impl Groups {
    fn push(&mut self, kind: Dimension, row: &Row<'_>, tokens: Option<u64>) -> Result<()> {
        let raw = kind.raw(row)?;
        // Repeated public keys have already passed validation. Never reuse
        // a source-specific sentinel or an account pseudonym as a raw key.
        let existing = if kind.context_dependent(raw) {
            None
        } else {
            self.0.get_mut(raw)
        };
        let entry = if let Some(entry) = existing {
            entry
        } else {
            let key = kind.key(required(row, 1)?, raw);
            let name = if matches!(kind, Dimension::Project) {
                project_name(row, &key)?.map(Box::from)
            } else {
                None
            };
            self.0.entry(key.into()).or_insert_with(|| Group {
                name,
                ..Default::default()
            })
        };
        entry.calls += 1;
        // A measured zero cannot turn a missing component into a known
        // group total. Preserve any positive amount in either order.
        match (entry.tokens, tokens) {
            (None, Some(0)) | (Some(0), None) if entry.calls > 1 => {
                entry.tokens = None;
                Ok(())
            }
            _ => add(&mut entry.tokens, tokens),
        }
    }
    fn finish(mut self, offset: usize) -> Choices {
        let count = self.0.len().saturating_sub(offset).min(OPTIONS);
        if count == 0 {
            return Choices::default();
        }
        let more = offset + count < self.0.len();
        let mut entries = Vec::with_capacity(count);
        if count == self.0.len() {
            entries.extend(self.0.into_iter().map(|(value, group)| Entry {
                value: value.into_string(),
                name: group.name.map(String::from),
                tokens: group.tokens,
                calls: group.calls,
            }));
        } else {
            // Select on two references per group. Only the requested keys
            // need copying; the names move directly into the returned page.
            let mut all: Vec<_> = self.0.iter_mut().collect();
            if offset != 0 {
                all.select_nth_unstable_by_key(offset, |(key, g)| {
                    (std::cmp::Reverse(g.tokens), *key)
                });
            }
            if more {
                all[offset..].select_nth_unstable_by_key(count, |(key, g)| {
                    (std::cmp::Reverse(g.tokens), *key)
                });
            }
            entries.extend(
                all.into_iter()
                    .skip(offset)
                    .take(count)
                    .map(|(value, group)| Entry {
                        value: value.to_string(),
                        name: group.name.take().map(String::from),
                        tokens: group.tokens,
                        calls: group.calls,
                    }),
            );
        }
        entries
            .sort_unstable_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.value.cmp(&b.value)));
        Choices { entries, more }
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dimension {
    Project,
    Agent,
    Model,
    Account,
    Source,
}

#[derive(Debug, Serialize)]
pub struct Facets {
    pub project: Choices,
    pub agent: Choices,
    pub model: Choices,
    pub account: Choices,
    pub source: Choices,
}

#[derive(Debug, Serialize)]
pub struct Page {
    pub offset: u32,
    pub calls: Vec<Call>,
    pub more: bool,
}

#[derive(Debug, Serialize)]
pub struct Overview {
    pub snapshot: super::Snapshot,
    pub current: Period,
    pub previous: Period,
    pub days: Vec<Daily>,
    pub facets: Facets,
    pub page: Page,
}

#[derive(Default)]
struct Bucket {
    calls: u64,
    tokens: Option<u64>,
    incomplete: bool,
}

impl Bucket {
    fn finish(self, day: NaiveDate, evidence: coverage::Evidence) -> Daily {
        let (tokens, coverage) = if evidence.confirmed && !self.incomplete {
            if self.tokens.unwrap_or_default() == 0 {
                (Some(0), Coverage::Zero)
            } else {
                (self.tokens, Coverage::Recorded)
            }
        } else if self.calls > 0 || evidence.seen {
            (self.tokens.filter(|&n| n > 0), Coverage::Partial)
        } else {
            (None, Coverage::Missing)
        };
        Daily {
            day,
            calls: self.calls,
            tokens,
            coverage,
            last_scan_ms: evidence.last_ms,
        }
    }
}

impl Read<'_> {
    pub(super) fn calls(
        &self,
        offset: Option<u32>,
        mut visit: impl FnMut(Call) -> Result<()>,
    ) -> Result<()> {
        let mut predicate = Predicate::new(
            &self.db,
            self.filter,
            self.calendar.current_from(),
            self.calendar.until,
        )?;
        let indexed_page = offset.is_some() && predicate.remaining.is_empty();
        let sql = predicate.select(indexed_page);
        let mut skip = offset.unwrap_or_default();
        if indexed_page {
            predicate.args.push(((PAGE + 1) as i64).into());
            predicate.args.push(skip.into());
            skip = 0;
        }
        let mut stmt = self.db.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(predicate.args.iter()))?;
        let mut taken = 0;
        while let Some(r) = rows.next()? {
            self.check()?;
            if !predicate.matches(r)? {
                continue;
            }
            if skip > 0 {
                skip -= 1;
                continue;
            }
            visit(Call::read(r)?)?;
            if offset.is_some() {
                taken += 1;
                if taken > PAGE {
                    break;
                }
            }
        }
        Ok(())
    }

    pub(super) fn page(&self, offset: u32) -> Result<Page> {
        let mut calls = Vec::with_capacity(PAGE + 1);
        self.calls(Some(offset), |call| {
            calls.push(call);
            Ok(())
        })?;
        let more = calls.len() > PAGE;
        calls.truncate(PAGE);
        Ok(Page {
            offset,
            calls,
            more,
        })
    }

    pub(super) fn choices(&self, dimension: Dimension, offset: u32) -> Result<Choices> {
        let mut groups = Groups::default();
        let predicate = Predicate::new(
            &self.db,
            self.filter,
            self.calendar.current_from(),
            self.calendar.until,
        )?;
        // Paged choices need the same public keys and token semantics,
        // but no input/output/cache breakdown for the matching calls.
        let mut stmt = self.db.prepare(&predicate.ordered(""))?;
        let mut rows = stmt.query(params_from_iter(predicate.args.iter()))?;
        while let Some(r) = rows.next()? {
            self.check()?;
            if predicate.matches(r)? {
                groups.push(dimension, r, count(r, 7)?)?;
            }
        }
        if groups.has_zero() {
            let mut evidence =
                coverage::load(&self.db, &self.calendar, self.snapshot.at_ms, self.filter)?;
            // A clean scan need not change the ledger generation, but
            // newer coverage can change the order of zeros and unknowns.
            if evidence.days[self.calendar.middle()..]
                .iter()
                .any(|e| e.last_ms.is_some_and(|ms| ms > self.snapshot.at_ms))
            {
                return Err(Error::Stale);
            }
            self.check_unknowns(&mut evidence, &mut [(dimension, &mut groups)])?;
        }
        self.check()?;
        Ok(groups.finish(offset as usize))
    }

    pub(super) fn overview(self) -> Result<Overview> {
        let calendar = &self.calendar;
        let middle = calendar.middle();
        let mut evidence = coverage::load(&self.db, calendar, self.snapshot.at_ms, self.filter)?;
        let mut days: Vec<Bucket> = (0..calendar.days.len())
            .map(|_| Bucket::default())
            .collect();
        let mut current = Parts::default();
        let mut previous = Parts::default();
        let mut first_page = Vec::with_capacity(PAGE);
        let [mut project, mut agent, mut model, mut account, mut source] =
            std::array::from_fn(|_| Groups::default());
        let predicate =
            Predicate::new(&self.db, self.filter, calendar.days[0].from, calendar.until)?;
        {
            // Stream a single indexed read. Keep totals and distinct names only.
            let mut stmt = self.db.prepare(&predicate.select(false))?;
            let mut rows = stmt.query(params_from_iter(predicate.args.iter()))?;
            let mut index = days.len() - 1;
            while let Some(r) = rows.next()? {
                self.check()?;
                if !predicate.matches(r)? {
                    continue;
                }
                let time = r.get::<_, i64>(0)?;
                while index > 0 && time < calendar.days[index].from {
                    index -= 1;
                }
                let bucket = &mut days[index];
                let parts = counts(r)?;
                bucket.calls += 1;
                bucket.incomplete |= !r.get::<_, bool>(13)?;
                add(&mut bucket.tokens, parts[0])?;
                if index < middle {
                    previous.push(parts)?;
                    continue;
                }
                current.push(parts)?;
                if first_page.len() < PAGE {
                    first_page.push(Call::read(r)?);
                }
                let tokens = parts[0];
                source.push(Dimension::Source, r, tokens)?;
                account.push(Dimension::Account, r, tokens)?;
                project.push(Dimension::Project, r, tokens)?;
                agent.push(Dimension::Agent, r, tokens)?;
                model.push(Dimension::Model, r, tokens)?;
            }
        }
        self.check_unknowns(
            &mut evidence,
            &mut [
                (Dimension::Project, &mut project),
                (Dimension::Agent, &mut agent),
                (Dimension::Model, &mut model),
                (Dimension::Account, &mut account),
                (Dimension::Source, &mut source),
            ],
        )?;
        self.check()?;
        let mut days: Vec<_> = days
            .into_iter()
            .zip(&calendar.days)
            .zip(evidence.days)
            .map(|((b, d), e)| b.finish(d.date, e))
            .collect();
        let current = Period::from_days(&days[middle..], calendar.ongoing, current)?;
        let previous = Period::from_days(&days[..middle], false, previous)?;
        let page = Page {
            offset: 0,
            more: current.calls > PAGE as u64,
            calls: first_page,
        };
        Ok(Overview {
            snapshot: self.snapshot,
            current,
            previous,
            days: days.split_off(middle),
            page,
            facets: Facets {
                project: project.finish(0),
                agent: agent.finish(0),
                model: model.finish(0),
                account: account.finish(0),
                source: source.finish(0),
            },
        })
    }

    // A clean file scan cannot establish zero for a specific project (etc.)
    // if the same interval contains observations with unknown attribution.
    fn check_unknowns(
        &self,
        interval: &mut coverage::Interval,
        facets: &mut [(Dimension, &mut Groups)],
    ) -> Result<()> {
        let middle = self.calendar.middle();
        let evidence = &mut interval.days;
        let mut zeroes = Vec::new();
        for (kind, groups) in facets {
            if let Some(check) = Zeroes::prepare(&interval.current, *kind, groups) {
                zeroes.push(check);
            }
        }
        let from = self.calendar.days[0].from;
        let until = self.calendar.until;
        for (kind, target) in keys::selected(self.filter) {
            self.check()?;
            if zeroes.is_empty() && !evidence.iter().any(|e| e.confirmed) {
                break;
            }
            if target == UNKNOWN {
                continue;
            }
            // Use the same index probes as a drill-down. Confirmed days
            // with no uncertain keys need no per-call validation at all.
            let aliases = if matches!(kind, Dimension::Account) {
                Some(Aliases {
                    names: [UNASSIGNED_BUCKET, UNKNOWN]
                        .into_iter()
                        .filter(|s| *s != target)
                        .map(str::to_owned)
                        .collect(),
                    nullable: false,
                })
            } else {
                Aliases::find(&self.db, kind, from, until)?
            };
            let streaming = aliases.is_none();
            let mut args = vec![Value::Null, Value::Null];
            let condition = match aliases {
                Some(names) => match names.bind(kind, &mut args) {
                    Some(sql) => sql,
                    None => continue,
                },
                None => "1".to_owned(),
            };
            let mut stmt = self.db.prepare(&format!(
                "SELECT time,source,account,project,project_name,agent,model
                 FROM usage WHERE account<>'' AND time>=? AND time<? AND ({condition})"
            ))?;
            for (i, (d, e)) in self
                .calendar
                .days
                .iter()
                .zip(evidence.iter_mut())
                .enumerate()
            {
                let check_groups = i >= middle && !zeroes.is_empty();
                if e.confirmed || check_groups {
                    args[0] = d.from.into();
                    args[1] = d.until.min(until).into();
                    let mut rows = stmt.query(params_from_iter(args.iter()))?;
                    while let Some(row) = rows.next()? {
                        self.check()?;
                        if keys::ambiguous(row, self.filter)? {
                            e.confirmed = false;
                            if !check_groups {
                                break;
                            }
                            for check in &mut zeroes {
                                check.block(row)?;
                            }
                        }
                    }
                }
            }
            if streaming {
                // The fallback already checked every dimension.
                break;
            }
        }
        for check in zeroes {
            check.finish();
        }
        Ok(())
    }
}

#[cfg(test)]
pub(in crate::local_usage) fn plans(
    db: &rusqlite::Connection,
    filter: &Filter,
    from: i64,
    until: i64,
    paged: bool,
) -> Vec<String> {
    let mut predicate = Predicate::new(db, filter, from, until).unwrap();
    let paged = paged && predicate.remaining.is_empty();
    let sql = format!("EXPLAIN QUERY PLAN {}", predicate.select(paged));
    if paged {
        predicate.args.extend([31.into(), 60.into()]);
    }
    let mut stmt = db.prepare(&sql).unwrap();
    let rows = stmt
        .query_map(params_from_iter(predicate.args.iter()), |r| {
            r.get::<_, String>(3)
        })
        .unwrap();
    rows.collect::<rusqlite::Result<_>>().unwrap()
}
