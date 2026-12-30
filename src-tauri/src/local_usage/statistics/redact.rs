//! Erase effective calls and scrub the corresponding revision evidence.
//! Only the exact selected identities and their previously paired aliases
//! are retired. Tombstones remain in the original unique indexes.
use crate::local_usage::{claude, history, opencode, state::ScanState, zcode_db};
use rusqlite::{params, Transaction};
use serde::{de::DeserializeOwned, Serialize};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Targets {
    pub claude: HashSet<String>,
    pub opencode: HashSet<String>,
    pub zcode: HashSet<String>,
    pub codex: bool,
}

impl Targets {
    pub fn include(&mut self, source: &str, id: &str) {
        match source {
            "claude" => {
                self.claude.insert(id.to_owned());
            }
            "opencode" => {
                self.opencode.insert(id.to_owned());
            }
            "zcode" => {
                self.zcode.insert(id.to_owned());
            }
            "codex" => self.codex = true,
            _ => {}
        }
    }

    pub fn scrub(&self, tx: &Transaction<'_>, state: &mut ScanState) -> rusqlite::Result<()> {
        if !self.claude.is_empty() {
            change_evidence::<claude::ClaudeIdEntry>(tx, "claude", |id, entry| {
                let changed = entry.redact(id, &self.claude);
                if changed {
                    state.claude_ids.remove(id);
                }
                changed
            })?;
        }
        if !self.opencode.is_empty() {
            change_evidence::<Option<opencode::Copies>>(tx, "open-group", |key, group| {
                if self.opencode.contains(&history::fingerprint(key)) {
                    *group = None;
                    state.oc_copies.remove(key);
                    true
                } else {
                    false
                }
            })?;
            change_evidence::<(opencode::Observation, opencode::BookedMessage)>(
                tx,
                "open-row",
                |id, (obs, book)| {
                    if self
                        .opencode
                        .contains(&history::fingerprint(&obs.signature))
                    {
                        obs.redact();
                        book.bucket.clear();
                        book.provider = None;
                        if let Some((root, row)) = id.split_once('/') {
                            if let Some(db) = state.opencode.get_mut(root) {
                                db.observations.remove(row);
                                db.booked.remove(row);
                            }
                        }
                        true
                    } else {
                        false
                    }
                },
            )?;
        }
        if !self.zcode.is_empty() {
            change_evidence::<zcode_db::Booked>(tx, "call", |_, book| {
                if self.zcode.contains(&book.entry.history.key) {
                    book.entry.retire();
                    true
                } else {
                    false
                }
            })?;
            change_evidence::<zcode_db::Pair>(tx, "pair", |_, pair| pair.redact(&self.zcode))?;
            // Retained span/link hashes are needed by the pairing algorithm.
            // Keep other rows in the same undo batch independently reversible.
            let has_backfill:bool=tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='zcode_backfill')",
                [], |row|row.get(0))?;
            if has_backfill {
                let mut delete = tx.prepare("DELETE FROM zcode_backfill WHERE id=?1")?;
                for id in &self.zcode {
                    delete.execute([id])?;
                }
            }
            // This derived cursor can contain unsanitized copies of both
            // aliases. The next scan restores only the scrubbed evidence.
            state.zdb = Default::default();
        }
        if !self.zcode.is_empty() || self.codex {
            // Cross-source replay cache (includes legacy Codex token tuples).
            // Durable usage keys and 'seen' evidence survive without this map.
            state.requests.clear();
        }
        Ok(())
    }
}

// The original evidence format nests contributions by message/link rather
// than effective row id. Walk only affected kinds, in bounded batches. Never
// update a row being iterated by an open SQLite cursor.
fn change_evidence<T: DeserializeOwned + Serialize>(
    tx: &Transaction<'_>,
    kind: &str,
    mut change: impl FnMut(&str, &mut T) -> bool,
) -> rusqlite::Result<()> {
    let mut select = tx.prepare(
        "SELECT id,data FROM identity_evidence
        WHERE kind=?1 AND id>?2 ORDER BY id LIMIT 128",
    )?;
    let mut update = tx.prepare("UPDATE identity_evidence SET data=?3 WHERE kind=?1 AND id=?2")?;
    let mut after = String::new();
    loop {
        let batch = select
            .query_map(params![kind, after], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if batch.is_empty() {
            break;
        }
        for (id, data) in batch {
            let mut entry: T =
                serde_json::from_str(&data).map_err(|_| rusqlite::Error::InvalidQuery)?;
            if change(&id, &mut entry) {
                let safe =
                    serde_json::to_string(&entry).map_err(|_| rusqlite::Error::InvalidQuery)?;
                update.execute(params![kind, id, safe])?;
            }
            after = id;
        }
    }
    Ok(())
}
