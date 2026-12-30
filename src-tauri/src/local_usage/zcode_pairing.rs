//! Each source gets its own set of database slots. Retain competing
//! observations until the evidence supports a one-to-one match.
use std::collections::HashMap;

use super::zcode_db::{Entry, Mirror};

pub(super) struct Candidate<'a> {
    pub lineage: &'a str,
    pub entry: &'a Entry,
}

#[derive(Default, Clone, Copy)]
struct Choice {
    rank: u8,
    index: usize,
    count: usize,
}

impl Choice {
    fn add(&mut self, rank: u8, index: usize) {
        if rank > self.rank {
            *self = Self {
                rank,
                index,
                count: 1,
            };
        } else if rank == self.rank {
            self.count += 1;
        }
    }
}

pub(super) fn match_projections(
    source: Mirror,
    database: &[Candidate<'_>],
    mirrors: &[Candidate<'_>],
) -> (Vec<Option<usize>>, bool) {
    let mut used = vec![false; database.len()];
    let mut matched = vec![None; mirrors.len()];
    if database.is_empty() || mirrors.is_empty() {
        return (matched, false);
    }
    let evidence = |row: &Candidate<'_>, mirror: &Candidate<'_>| {
        let same_attempt = row.entry.attempt.is_some() && row.entry.attempt == mirror.entry.attempt;
        if source == Mirror::Sdk && row.entry.span.is_some() && row.entry.span == mirror.entry.span
        {
            // Transport retry ordinals may differ from the DB logical attempt.
            // When several projections share a span, prefer an agreeing ordinal.
            return if same_attempt { 4 } else { 3 };
        }
        if row.lineage != mirror.lineage
            || row.lineage.starts_with("span/")
            || !same_attempt
            || (row.entry.span.is_some() && mirror.entry.span.is_some())
        {
            return 0;
        }
        if row.entry.same_amounts(mirror.entry) {
            2
        } else if row.entry.retired.is_none()
            && mirror.entry.retired.is_none()
            && row.entry.time.abs_diff(mirror.entry.time) <= 100
        {
            1
        } else {
            0
        }
    };

    for rank in (1..=if source == Mirror::Sdk { 4 } else { 2 }).rev() {
        let mut rows = vec![Choice::default(); database.len()];
        let mut copies = vec![Choice::default(); mirrors.len()];
        for (i, row) in database.iter().enumerate().filter(|(i, _)| !used[*i]) {
            for (j, mirror) in mirrors
                .iter()
                .enumerate()
                .filter(|(j, _)| matched[*j].is_none())
            {
                let strength = evidence(row, mirror);
                if strength >= rank {
                    rows[i].add(strength, j);
                    copies[j].add(strength, i);
                }
            }
        }
        for (j, copy) in copies.into_iter().enumerate() {
            if copy.rank == rank && copy.count == 1 {
                let row = rows[copy.index];
                if row.rank == rank && row.count == 1 {
                    matched[j] = Some(copy.index);
                    used[copy.index] = true;
                }
            }
        }
        if source == Mirror::Rollout && rank == 2 {
            match_equivalent_rollouts(database, mirrors, &mut used, &mut matched, evidence);
        }
    }

    let ambiguous = mirrors.iter().enumerate().any(|(j, mirror)| {
        matched[j].is_none()
            && database
                .iter()
                .enumerate()
                .any(|(i, row)| !used[i] && evidence(row, mirror) > 0)
    });
    (matched, ambiguous)
}

fn match_equivalent_rollouts(
    database: &[Candidate<'_>],
    mirrors: &[Candidate<'_>],
    used: &mut [bool],
    matched: &mut [Option<usize>],
    evidence: impl Fn(&Candidate<'_>, &Candidate<'_>) -> u8,
) {
    // Legacy rollout has no span. Booking is invariant under permutations
    // when equivalent, anonymous DB rows cover every eligible rollout.
    let mut cohorts = HashMap::<_, (Vec<usize>, Vec<usize>)>::new();
    let key = |i: &Entry| (i.attempt, i.input, i.tokens);
    for (i, row) in database.iter().enumerate().filter(|(i, _)| !used[*i]) {
        if row.entry.span.is_none() {
            cohorts
                .entry((row.lineage, key(row.entry)))
                .or_default()
                .0
                .push(i);
        }
    }
    for (i, row) in mirrors
        .iter()
        .enumerate()
        .filter(|(i, _)| matched[*i].is_none())
    {
        if let Some(cohort) = cohorts.get_mut(&(row.lineage, key(row.entry))) {
            cohort.1.push(i);
        }
    }
    for (rows, copies) in cohorts.into_values() {
        let first = database[rows[0]].entry;
        if rows.len() >= copies.len()
            && rows.iter().all(|&i| first.same_usage(database[i].entry))
            && copies
                .iter()
                .all(|&i| evidence(&database[rows[0]], &mirrors[i]) == 2)
            && copies.iter().all(|&i| {
                !database.iter().enumerate().any(|(j, row)| {
                    !used[j] && row.entry.span.is_some() && evidence(row, &mirrors[i]) == 2
                })
            })
        {
            for (row, copy) in rows.into_iter().zip(copies) {
                used[row] = true;
                matched[copy] = Some(row);
            }
        }
    }
}
