//! model_usage is the per-attempt ledger. Workflow counters and turn summaries
//! deliberately never enter the accounting path.
use super::{history, zcode::Record, UsageEvent};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use super::zcode_pairing::{match_projections, Candidate};

pub(super) fn call_id(id: &str) -> String {
    format!("db-row/{}", history::fingerprint(id))
}

#[derive(Default, Debug, Serialize, Deserialize)]
pub(super) struct Cursor {
    high: i64,
    sweep: i64,
    pub booked: HashMap<String, Booked>,
    file: Option<(u64, u32)>,
    anchor: Option<String>,
    pending: Vec<i64>,
    pairs: HashMap<String, Pair>,
    #[serde(skip)]
    dirty: HashSet<String>,
    #[serde(skip)]
    fresh: HashSet<String>,
    #[serde(skip)]
    changed_spans: HashSet<String>,
    #[serde(skip)]
    loaded_links: HashSet<String>,
    #[serde(skip)]
    loaded_spans: HashSet<String>,
}

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub(super) struct Pair {
    database: Vec<String>,
    mirrors: Vec<Projection>,
    ambiguous: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Mirror {
    Sdk,
    Rollout,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Projection {
    source: Mirror,
    entry: Entry,
    paired_db: Option<String>,
    #[serde(skip)]
    pending: bool,
}

#[derive(Default)]
pub(super) struct Changes {
    pub add: Vec<Entry>,
    pub remove: Vec<Entry>,
    pub duplicates: u64,
    pub evidence: Vec<history::Change>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Booked {
    pub link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(flatten)]
    pub entry: Entry,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Entry {
    /// Hash of the amount tuple for one-to-one matching of late mirrors.
    /// Never keep the original counters, model, session, project or owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired: Option<String>,
    pub id: Option<String>,
    pub model: String,
    pub time: i64,
    pub bucket: String,
    pub cache: u64,
    pub input: u64,
    pub tokens: u64,
    pub span: Option<String>,
    pub attempt: Option<u64>,
    #[serde(default)]
    pub history: super::history::Identity,
}

impl Entry {
    fn amount_proof(&self) -> String {
        self.retired
            .clone()
            .unwrap_or_else(|| history::fingerprint(&(self.input, self.tokens)))
    }

    pub fn same_amounts(&self, other: &Self) -> bool {
        if self.retired.is_some() || other.retired.is_some() {
            self.amount_proof() == other.amount_proof()
        } else {
            self.input == other.input && self.tokens == other.tokens
        }
    }

    pub fn retire(&mut self) {
        self.retired = Some(self.amount_proof());
        self.model.clear();
        self.bucket.clear();
        self.time = 0;
        self.input = 0;
        self.tokens = 0;
        self.cache = 0;
        self.history = history::Identity {
            source: "zcode".into(),
            key: std::mem::take(&mut self.history.key),
            file_alias: self.history.file_alias.take(),
            ..Default::default()
        };
    }

    fn combined_details(&self, mirrors: &[&Entry]) -> Option<Box<history::Details>> {
        if self.retired.is_some() {
            return None;
        }
        let mut details = self.history.details.clone()?;
        let candidates: Vec<_> = mirrors
            .iter()
            .filter(|m| {
                m.retired.is_none()
                    && self.same_amounts(m)
                    && m.history.input == self.history.input
                    && m.history.output == self.history.output
            })
            .filter_map(|m| m.history.details.as_deref().map(|d| (m.history.cache, d)))
            .collect();
        fn agreed<T: Eq>(mut values: impl Iterator<Item = T>) -> Option<T> {
            let value = values.next()?;
            values.all(|v| v == value).then_some(value)
        }
        if details.cache_write.is_none() {
            details.cache_write = agreed(
                candidates
                    .iter()
                    .filter(|(cache, _)| *cache == self.history.cache)
                    .filter_map(|(_, d)| d.cache_write),
            );
        }
        if details.project.is_none() {
            details.project = agreed(candidates.iter().filter_map(|(_, d)| d.project.clone()));
        }
        if details.agent.is_none() {
            details.agent = agreed(candidates.iter().filter_map(|(_, d)| d.agent.clone()));
        }
        Some(details)
    }

    pub fn same_usage(&self, other: &Self) -> bool {
        self.retired == other.retired
            && self.model == other.model
            && self.time == other.time
            && self.bucket == other.bucket
            && self.cache == other.cache
            && self.input == other.input
            && self.tokens == other.tokens
    }

    pub fn usage(&self) -> UsageEvent {
        UsageEvent {
            ts_ms: self.time,
            model: self.model.clone(),
            tokens: self.tokens,
            input_total: self.input,
            cache_read: self.cache,
            history: self.history.clone(),
        }
    }
}

impl Pair {
    pub fn redact(&mut self, removed: &HashSet<String>) -> bool {
        let mut changed = false;
        for copy in &mut self.mirrors {
            if removed.contains(&copy.entry.history.key)
                || copy
                    .paired_db
                    .as_ref()
                    .is_some_and(|id| removed.contains(&history::fingerprint(id)))
            {
                copy.entry.retire();
                changed = true;
            }
        }
        changed
    }

    fn spans<'a>(&'a self, booked: &'a HashMap<String, Booked>) -> impl Iterator<Item = &'a str> {
        self.database
            .iter()
            .filter_map(|id| booked.get(id).map(|row| &row.entry))
            .chain(self.mirrors.iter().map(|m| &m.entry))
            .filter_map(|entry| entry.span.as_deref())
    }
}

impl Cursor {
    pub fn add_database(&mut self, booked: Booked, old: Option<&Booked>) {
        let Some(id) = booked.entry.id.clone() else {
            return;
        };
        if old.is_none() {
            self.fresh.insert(id.clone());
        }
        if let Some((key, old)) = old.and_then(|old| Some((old.link.as_ref()?, old))) {
            if let Some(pair) = self.pairs.get_mut(key) {
                pair.database.retain(|row| row != &id);
                self.dirty.insert(key.clone());
                self.changed_spans.extend(old.entry.span.iter().cloned());
            }
        }
        if let Some(key) = &booked.link {
            self.dirty.insert(key.clone());
            self.pairs
                .entry(key.clone())
                .or_default()
                .database
                .push(id.clone());
        }
        self.booked.insert(id, booked);
    }

    pub fn add_mirror(&mut self, key: String, source: Mirror, entry: Entry) {
        self.dirty.insert(key.clone());
        self.pairs.entry(key).or_default().mirrors.push(Projection {
            source,
            entry,
            paired_db: None,
            pending: true,
        });
    }

    pub fn restore_component(
        &mut self,
        evidence: &history::Evidence,
        link: Option<&str>,
        span: Option<&str>,
    ) {
        let mut links = link.into_iter().map(str::to_owned).collect::<Vec<_>>();
        if let Some(span) = span.filter(|span| self.loaded_spans.insert((*span).to_owned())) {
            links.extend(evidence.links(span));
        }
        while let Some(link) = links.pop() {
            if !self.loaded_links.insert(link.clone()) {
                continue;
            }
            if let Some(pair) = evidence.get::<Pair>("pair", &link) {
                for id in &pair.database {
                    if let Some(booked) = evidence.get("call", id) {
                        self.booked.insert(id.clone(), booked);
                    }
                }
                for span in pair.spans(&self.booked) {
                    if self.loaded_spans.insert(span.to_owned()) {
                        links.extend(evidence.links(span));
                    }
                }
                self.pairs.insert(link, pair);
            }
        }
    }

    pub fn has_mirror(&self, link: &str, identity: &history::Identity) -> bool {
        self.pairs.get(link).is_some_and(|pair| {
            pair.mirrors.iter().any(|mirror| {
                let old = &mirror.entry.history;
                old.key == identity.key
                    || old
                        .file_alias
                        .as_ref()
                        .is_some_and(|alias| identity.file_alias.as_ref() == Some(alias))
            })
        })
    }

    pub fn reconcile(&mut self) -> Changes {
        let mut changes = Changes::default();
        if self.dirty.is_empty() {
            return changes;
        }

        // A strong span can connect aliases and incomplete lineages.
        // Build its reverse lookup once, then evaluate each affected
        // component once after all three sources have supplied observations.
        let mut components = Vec::new();
        {
            let mut by_span = HashMap::<&str, Vec<&str>>::new();
            for (link, pair) in &self.pairs {
                for span in pair.spans(&self.booked) {
                    by_span.entry(span).or_default().push(link);
                }
            }
            let mut visited = HashSet::new();
            let mut spans = HashSet::new();
            let mut seeds = self.dirty.iter().map(String::as_str).collect::<Vec<_>>();
            for span in &self.changed_spans {
                seeds.extend(by_span.get(span.as_str()).into_iter().flatten().copied());
            }
            for seed in seeds {
                if !visited.insert(seed) {
                    continue;
                }
                let mut group = Vec::new();
                let mut queue = vec![seed];
                while let Some(key) = queue.pop() {
                    group.push(key.to_owned());
                    for span in self.pairs[key]
                        .spans(&self.booked)
                        .filter(|span| spans.insert(*span))
                    {
                        queue.extend(
                            by_span[span]
                                .iter()
                                .copied()
                                .filter(|link| visited.insert(*link)),
                        );
                    }
                }
                components.push(group);
            }
        }
        self.dirty.clear();
        self.changed_spans.clear();

        for group in components {
            self.reconcile_component(&group, &mut changes);
            for key in group {
                let mut pair = self.pairs[&key].clone();
                for mirror in &mut pair.mirrors {
                    // The source's request label is only used in scan traces.
                    mirror.entry.id = None;
                    mirror.entry.model = history::safe_model(&mirror.entry.model).to_owned();
                }
                let mut spans = pair
                    .spans(&self.booked)
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                spans.sort_unstable();
                spans.dedup();
                changes
                    .evidence
                    .push(history::Change::PairSpans(key.clone(), spans));
                changes.evidence.push(history::Change::Evidence(
                    "pair",
                    key,
                    serde_json::to_string(&pair).expect("pair is serializable"),
                ));
            }
        }
        changes
    }

    fn reconcile_component(&mut self, group: &[String], changes: &mut Changes) {
        let mut decisions = Vec::new();
        let mut ambiguous = false;
        {
            let database = group
                .iter()
                .flat_map(|key| {
                    self.pairs[key].database.iter().map(|id| Candidate {
                        lineage: key,
                        entry: &self.booked[id].entry,
                    })
                })
                .collect::<Vec<_>>();
            for source in [Mirror::Sdk, Mirror::Rollout] {
                let mut positions = Vec::new();
                let mut mirrors = Vec::new();
                for key in group {
                    for (index, projection) in self.pairs[key].mirrors.iter().enumerate() {
                        if projection.source == source {
                            positions.push((key, index));
                            mirrors.push(Candidate {
                                lineage: key,
                                entry: &projection.entry,
                            });
                        }
                    }
                }
                let (matched, uncertain) = match_projections(source, &database, &mirrors);
                ambiguous |= uncertain;
                decisions.extend(
                    positions.into_iter().zip(
                        matched
                            .into_iter()
                            .map(|row| row.and_then(|i| database[i].entry.id.clone())),
                    ),
                );
            }
        }
        for key in group {
            self.pairs.get_mut(key).expect("reconciled group").ambiguous = ambiguous;
        }
        // A late canonical database row can replace an already-erased
        // standalone rollout. Retire only the newly matched row, never an
        // independently booked, pre-existing call in the same lineage.
        for ((key, index), paired_db) in &decisions {
            if self.pairs[*key].mirrors[*index].entry.retired.is_none() {
                continue;
            }
            let Some(id) = paired_db.as_ref().filter(|id| self.fresh.contains(*id)) else {
                continue;
            };
            let Some(booked) = self.booked.get_mut(id) else {
                continue;
            };
            if booked.entry.retired.is_none() {
                changes.remove.push(booked.entry.clone());
                booked.entry.retire();
                changes.evidence.push(history::Change::Evidence(
                    "call",
                    id.clone(),
                    serde_json::to_string(booked).expect("redacted call is serializable"),
                ));
            }
        }
        // Keep the original DB identity in replay evidence. Enrich only
        // the visible row from the current one-to-one, amount-equal matches.
        // A later unpair removes previously supplied fields.
        let mut matches: HashMap<&str, Vec<&Entry>> = HashMap::new();
        for ((key, index), current) in &decisions {
            let projection = &self.pairs[*key].mirrors[*index];
            if let Some(old) = projection.paired_db.as_deref() {
                matches.entry(old).or_default();
            }
            if let Some(id) = current.as_deref() {
                matches.entry(id).or_default().push(&projection.entry);
            }
        }
        for (id, mirrors) in matches {
            if let Some(db) = self.booked.get(id) {
                if let Some(details) = db.entry.combined_details(&mirrors) {
                    changes.evidence.push(history::Change::ZcodeDetails(
                        db.entry.history.key.clone(),
                        details,
                    ));
                }
            }
        }
        for ((key, index), paired_db) in decisions {
            let projection = &mut self.pairs.get_mut(key).expect("reconciled group").mirrors[index];
            if projection.pending
                && paired_db
                    .as_ref()
                    .and_then(|id| self.booked.get(id))
                    .is_some_and(|b| b.entry.retired.is_some())
            {
                projection.entry.retire();
            }
            if projection.pending && paired_db.is_some() {
                changes.duplicates += 1;
            }
            let was_counted = !projection.pending && projection.paired_db.is_none();
            let counted = paired_db.is_none();
            if was_counted != counted && projection.entry.retired.is_none() {
                let entries = if counted {
                    &mut changes.add
                } else {
                    &mut changes.remove
                };
                entries.push(projection.entry.clone());
            }
            projection.pending = false;
            projection.paired_db = paired_db;
        }
    }

    pub fn ambiguous(&self) -> bool {
        self.pairs.values().any(|p| p.ambiguous)
    }

    pub fn was_present(&self) -> bool {
        self.anchor.is_some()
    }

    pub fn prune(&mut self, cutoff: i64) -> HashSet<String> {
        let mut pinned = HashSet::new();
        let mut replay = HashSet::new();
        // A canonical projection can be outside the retained dates while
        // the log copy is still in scope (and vice versa). Keep only the
        // historical endpoint of each such match.
        for group in self.pairs.values_mut() {
            group.mirrors.retain(|projection| {
                let counterpart = projection
                    .paired_db
                    .as_ref()
                    .and_then(|id| self.booked.get(id));
                if projection.entry.time >= cutoff {
                    if let Some(old) = counterpart.filter(|db| db.entry.time < cutoff) {
                        pinned.extend(old.entry.id.iter().cloned());
                    }
                    true
                } else if counterpart.is_some_and(|db| db.entry.time >= cutoff) {
                    if let Some(span) = &projection.entry.span {
                        replay.insert(format!("sdk-span/{span}/{:?}", projection.entry.attempt));
                    }
                    true
                } else {
                    false
                }
            });
        }
        self.booked
            .retain(|id, booked| booked.entry.time >= cutoff || pinned.contains(id));
        self.pairs.retain(|_, p| {
            p.database.retain(|id| self.booked.contains_key(id));
            !p.database.is_empty() || !p.mirrors.is_empty()
        });
        replay.extend(pinned);
        replay
    }
}

// The two clients do not use the same request ID. Require the complete lineage,
// then use the amounts as a consistency check, never as a standalone identity.
pub(super) fn lineage(
    ids: [Option<&str>; 4],
    span: Option<&str>,
    event: &UsageEvent,
) -> Option<String> {
    if ids.iter().any(|v| v.unwrap_or_default().is_empty()) || event.model == "unknown" {
        return span.map(|s| format!("span/{}", history::fingerprint(s)));
    }
    Some(history::fingerprint(&(ids, &event.model)))
}

#[derive(Default)]
pub(super) struct Batch {
    pub records: Vec<Record>,
    pub failed: bool,
    pub scanned: usize,
}

pub(super) fn read(path: &Path, cursor: &mut Cursor) -> rusqlite::Result<Batch> {
    let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.execute_batch("PRAGMA query_only=ON")?;
    let tx = conn.transaction()?;
    let file = super::tail::open_ident(path).and_then(|(i, _)| i.strong());
    let mut high = if file == cursor.file { cursor.high } else { 0 };
    let mut anchor = cursor.anchor.clone();
    if let Some(id) = &anchor {
        let valid: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM model_usage WHERE rowid=?1 AND id=?2)",
            rusqlite::params![high, id],
            |r| r.get(0),
        )?;
        if !valid {
            high = 0;
            anchor = None;
        }
    }
    let columns = usage_columns(&tx)?;
    let mut stmt = tx.prepare(&format!(
        "SELECT {columns} FROM model_usage WHERE rowid>?1
         UNION ALL SELECT {columns} FROM model_usage
         WHERE rowid<=?1 AND rowid IN (SELECT value FROM json_each(?2))"
    ))?;
    read_batch(&mut stmt, cursor, file, high, anchor)
}

fn usage_columns(db: &Connection) -> rusqlite::Result<String> {
    let span = if db.column_exists(None, "model_usage", "span_id")? {
        "span_id"
    } else {
        "NULL"
    };
    // ORDER BY across an OR can force a full table scan even for an empty
    // tail. Split the non-overlapping rowid ranges into two indexed searches.
    let parent = if db.column_exists(None, "session", "parent_id")? {
        "(SELECT s.parent_id FROM session s WHERE s.id=model_usage.session_id)"
    } else {
        "NULL"
    };
    let workflow = if db.column_exists(None, "dwf_actor", "session_id")? {
        "(SELECT CASE WHEN min(a.run_id)=max(a.run_id) THEN min(a.run_id) END
          FROM dwf_actor a WHERE a.session_id=model_usage.session_id)"
    } else {
        "NULL"
    };
    let started = if db.column_exists(None, "model_usage", "started_at")? {
        "started_at"
    } else {
        "NULL"
    };
    // Optional fields vary across client versions. Select only columns
    // explicitly present. A missing write counter never becomes zero.
    let mut write = "NULL";
    for column in [
        "cache_write_input_tokens",
        "cache_creation_input_tokens",
        "cache_write_tokens",
    ] {
        if db.column_exists(None, "model_usage", column)? {
            write = column;
            break;
        }
    }
    let optional = |column: &str| -> rusqlite::Result<String> {
        Ok(if db.column_exists(None, "model_usage", column)? {
            format!("model_usage.{column}")
        } else if db.column_exists(None, "session", column)? {
            format!("(SELECT s.{column} FROM session s WHERE s.id=model_usage.session_id)")
        } else {
            "NULL".into()
        })
    };
    let (project, agent, cwd) = (
        optional("project_id")?,
        optional("agent_id")?,
        optional("cwd")?,
    );
    Ok(format!(
        "rowid,id,logical_request_id,attempt_index,session_id,turn_id,trace_id,
        provider_id,model_id,completed_at,input_tokens,output_tokens,cache_read_input_tokens,
        computed_total_tokens,status,{span},{parent},{workflow},{started},{write},{project},{agent},{cwd}"
    ))
}

pub(super) fn read_membership(
    root: &Path,
    channel: &str,
    from: i64,
    through: i64,
) -> rusqlite::Result<Vec<Record>> {
    let db = Connection::open_with_flags(
        root.join("cli/db/db.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    db.execute_batch("PRAGMA query_only=ON")?;
    let columns = usage_columns(&db)?;
    let mut stmt = db.prepare(&format!(
        "SELECT {columns} FROM model_usage
         WHERE provider_id=?1 AND completed_at BETWEEN ?2 AND ?3 ORDER BY id"
    ))?;
    let mut rows = stmt.query(rusqlite::params![channel, from, through])?;
    let mut records = Vec::new();
    while let Some(row) = rows.next()? {
        records.push(decode(row, row.get(1)?)?.ok_or(rusqlite::Error::InvalidQuery)?);
    }
    Ok(records)
}

pub(super) fn latest_membership_start(root: &Path, channel: &str) -> rusqlite::Result<Option<i64>> {
    let db = Connection::open_with_flags(
        root.join("cli/db/db.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    if !db.column_exists(None, "model_usage", "started_at")? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    db.query_row(
        "SELECT max(started_at) FROM model_usage
         WHERE provider_id=?1 AND started_at>0 AND started_at<=completed_at",
        [channel],
        |row| row.get(0),
    )
}

fn read_batch(
    stmt: &mut rusqlite::Statement<'_>,
    cursor: &mut Cursor,
    file: Option<(u64, u32)>,
    mut high: i64,
    mut anchor: Option<String>,
) -> rusqlite::Result<Batch> {
    // The DB has no update timestamp. Recheck the newest 128 rows and a
    // rotating older slice by primary key, without scanning the whole table.
    let mut ids = cursor.pending.clone();
    if high > 0 {
        let split = high.saturating_sub(128).max(0);
        let start = cursor.sweep.min(split);
        let end = (start + 512).min(split);
        ids.extend(start + 1..=end);
        ids.extend(split + 1..=high);
        cursor.sweep = if end == split { 0 } else { end };
    }
    let pending = serde_json::to_string(&ids).unwrap();
    let previous = high;
    let mut rows = stmt.query(rusqlite::params![high, pending])?;
    let mut batch = Batch::default();
    let mut retry = Vec::new();
    while let Some(row) = rows.next()? {
        let index: i64 = row.get(0)?;
        let id: String = row.get(1)?;
        if index > high {
            high = index;
            anchor = Some(id.clone());
        }
        batch.scanned += 1;
        match decode(row, id) {
            Ok(Some(mut record)) => {
                record.revisit = index <= previous && !cursor.pending.contains(&index);
                batch.records.push(record);
            }
            Ok(None) | Err(_) => {
                batch.failed = true;
                retry.push(index);
            }
        }
    }
    cursor.file = file;
    cursor.high = high;
    cursor.anchor = anchor;
    cursor.pending = retry;
    Ok(batch)
}

fn decode(row: &rusqlite::Row<'_>, id: String) -> rusqlite::Result<Option<Record>> {
    let logical: Option<String> = row.get(2)?;
    let attempt: i64 = row.get(3)?;
    let session: Option<String> = row.get(4)?;
    let turn: Option<String> = row.get(5)?;
    let trace: Option<String> = row.get(6)?;
    let provider: Option<String> = row.get(7)?;
    let model: Option<String> = row.get(8)?;
    let ts_ms: i64 = row.get(9)?;
    let input: i64 = row.get(10)?;
    let output: i64 = row.get(11)?;
    let cache: Option<i64> = row.get(12)?;
    let total: i64 = row.get(13)?;
    let status: String = row.get(14)?;
    if [attempt, input, output, total, cache.unwrap_or(0)]
        .iter()
        .any(|n| *n < 0)
    {
        return Ok(None);
    }
    let (attempt, input, output, total, cache) = (
        attempt as u64,
        input as u64,
        output as u64,
        total as u64,
        cache.map(|n| n as u64),
    );
    if !matches!(status.as_str(), "completed" | "error" | "cancelled")
        || id.is_empty()
        || ts_ms <= 0
        || input.checked_add(output) != Some(total)
        || cache.unwrap_or(0) > input
    {
        return Ok(None);
    }
    let mut history = super::history::Identity::new("zcode", "", session.as_deref());
    history.set_parent(row.get::<_, Option<String>>(16)?.as_deref());
    history.workflow = row
        .get::<_, Option<String>>(17)?
        .as_deref()
        .filter(|id| !id.is_empty())
        .map(history::fingerprint);
    history.input = Some(input);
    history.output = Some(output);
    history.cache = cache;
    let child = history.parent.is_some();
    let details = history.details_mut();
    details.complete = true;
    details.raw_input = Some(input);
    if let rusqlite::types::ValueRef::Integer(n) = row.get_ref(19)? {
        details.cache_write = u64::try_from(n)
            .ok()
            .filter(|&n| n <= input - cache.unwrap_or(0));
    }
    let label = |index: usize| {
        row.get_ref(index)
            .ok()?
            .as_str()
            .ok()
            .filter(|s| !s.is_empty())
    };
    details.project = label(22)
        .and_then(super::dimensions::Project::directory)
        .or_else(|| label(20).map(|id| super::dimensions::Project::opaque("zcode", id)));
    details.agent = label(21)
        .and_then(|id| super::dimensions::agent_id("zcode", id))
        .or_else(|| child.then(|| "subagent".into()));
    let event = UsageEvent {
        ts_ms,
        model: model.unwrap_or_else(|| "unknown".into()),
        tokens: total,
        input_total: input,
        cache_read: cache.unwrap_or(0),
        history,
    };
    let span = row.get::<_, Option<String>>(15)?.filter(|s| !s.is_empty());
    let link = lineage(
        [
            session.as_deref(),
            turn.as_deref(),
            trace.as_deref(),
            provider.as_deref(),
        ],
        span.as_deref(),
        &event,
    );
    let request = logical
        .filter(|x| !x.is_empty())
        .unwrap_or_else(|| id.clone());
    Ok(Some(Record {
        revisit: false,
        sdk: false,
        database_id: Some(id),
        event,
        span,
        provider,
        started_at: row
            .get::<_, Option<i64>>(18)?
            .filter(|start| *start > 0 && *start <= ts_ms),
        request: Some(request),
        attempt: Some(attempt),
        link,
    }))
}
