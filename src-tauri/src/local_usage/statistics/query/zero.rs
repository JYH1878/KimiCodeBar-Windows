//! A call can report zero even though a whole period cannot be certified.
//! Only zero-valued groups need evidence before ranking and paging.
use super::{coverage, Dimension, Groups, Result, UNKNOWN};
use rusqlite::Row;
use std::collections::HashSet;

impl Groups {
    pub(super) fn has_zero(&self) -> bool {
        self.0.values().any(|e| e.tokens == Some(0))
    }
}

pub(super) struct Zeroes<'a> {
    kind: Dimension,
    groups: &'a mut Groups,
    uncertain: HashSet<Box<str>>,
}

impl<'a> Zeroes<'a> {
    pub(super) fn prepare(
        evidence: &coverage::Current,
        kind: Dimension,
        groups: &'a mut Groups,
    ) -> Option<Self> {
        for (value, entry) in &mut groups.0 {
            if entry.tokens == Some(0) && !evidence.confirms(kind, value) {
                entry.tokens = None;
            }
        }
        if !groups.has_zero() {
            return None;
        }
        // Matching but unattributed calls can belong to a known sibling.
        let uncertain = groups
            .0
            .keys()
            .filter(|key| kind.uncertain(key))
            .cloned()
            .collect();
        Some(Self {
            kind,
            groups,
            uncertain,
        })
    }

    // A parent filter lost a possible match. Only compatible children
    // are affected. Share the parent's indexed probes for all five facets.
    pub(super) fn block(&mut self, row: &Row<'_>) -> Result<()> {
        let key = self.kind.read(row)?;
        if let Some(entry) = self.groups.0.get_mut(key.as_ref()) {
            if entry.tokens == Some(0) {
                entry.tokens = None;
            }
        }
        if self.kind.uncertain(&key) {
            self.uncertain.insert(key.into());
        }
        Ok(())
    }

    pub(super) fn finish(self) {
        if !self.uncertain.is_empty() {
            for (value, entry) in &mut self.groups.0 {
                if entry.tokens == Some(0)
                    && value.as_ref() != UNKNOWN
                    && self.uncertain.iter().any(|key| key != value)
                {
                    entry.tokens = None;
                }
            }
        }
    }
}
