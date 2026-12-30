//! Public keys are derived from the ledger, never persisted back into it.
//! In particular, only validated raw keys have a one-to-one SQL predicate.
use super::{required, text, Dimension, Filter, Result};
use crate::local_usage::{
    dimensions::{self, safe_label, MASKED_OWNER, UNKNOWN},
    history, SECONDARY_SENTINEL, UNASSIGNED_BUCKET,
};
use rusqlite::Row;
use std::borrow::Cow;

pub(super) fn selected(filter: &Filter) -> impl Iterator<Item = (Dimension, &str)> {
    [
        (Dimension::Project, &filter.project),
        (Dimension::Agent, &filter.agent),
        (Dimension::Model, &filter.model),
        (Dimension::Account, &filter.account),
        (Dimension::Source, &filter.source),
    ]
    .into_iter()
    .filter_map(|(dimension, value)| value.as_deref().map(|s| (dimension, s)))
}

pub(super) fn project_name<'a>(row: &'a Row<'_>, key: &str) -> Result<Option<&'a str>> {
    Ok(text(row, 4)?.filter(|name| key != UNKNOWN && safe_label(name)))
}

impl Dimension {
    pub(super) fn column(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Agent => "agent",
            Self::Model => "model",
            Self::Account => "account",
            Self::Source => "source",
        }
    }

    pub(super) fn raw<'a>(self, row: &'a Row<'_>) -> Result<&'a str> {
        let column = match self {
            Self::Source => 1,
            Self::Account => 2,
            Self::Project => 3,
            Self::Agent => 5,
            Self::Model => 6,
        };
        Ok(text(row, column)?.unwrap_or(UNKNOWN))
    }

    pub(super) fn key<'a>(self, source: &str, value: &'a str) -> Cow<'a, str> {
        Cow::Borrowed(match self {
            Self::Model => history::ledger_model(source, Some(value)),
            Self::Project if value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()) => {
                value
            }
            Self::Agent if value.len() <= 128 && safe_label(value) => value,
            Self::Account => return dimensions::account(value),
            Self::Source => dimensions::source(value),
            _ => UNKNOWN,
        })
    }

    pub(super) fn read<'a>(self, row: &'a Row<'_>) -> Result<Cow<'a, str>> {
        Ok(self.key(required(row, 1)?, self.raw(row)?))
    }

    // All other public keys are fixed points, independent of source.
    pub(super) fn context_dependent(self, value: &str) -> bool {
        match self {
            Self::Account => value.starts_with(MASKED_OWNER),
            Self::Model => value == SECONDARY_SENTINEL,
            _ => false,
        }
    }

    pub(super) fn uncertain(self, key: &str) -> bool {
        key == UNKNOWN
            || match self {
                Self::Account => key == UNASSIGNED_BUCKET,
                Self::Model => key == SECONDARY_SENTINEL,
                _ => false,
            }
    }
}

// A known mismatch excludes a call even if another dimension is missing.
// An explicit request for the unknown bucket itself is an exact condition.
pub(super) fn ambiguous(row: &Row<'_>, filter: &Filter) -> Result<bool> {
    let mut uncertain = false;
    for (kind, target) in selected(filter) {
        let key = kind.read(row)?;
        if key != target {
            if !kind.uncertain(&key) || target == UNKNOWN {
                return Ok(false);
            }
            uncertain = true;
        }
    }
    Ok(uncertain)
}
