use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub mod notifications;
#[cfg(test)]
mod resident_tests;

const RETENTION: i64 = 90 * 86400;
const MAX_SUMMARIES: usize = 600;
const MAX_GAP: i64 = 1800;
const MIN_IDLE: i64 = 1800;
const EDGE_TOLERANCE: i64 = 300;
const LOOKBACK: i64 = 3600;
const MIN_SPAN: i64 = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowKind {
    FiveHour,
    Weekly,
    Monthly,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub at: i64,
    pub reset: i64,
    pub used: f64,
    pub limit: f64,
    pub remaining: f64,
}

impl Sample {
    fn valid(self, at: i64) -> bool {
        self.at == at
            && at < self.reset
            && self.limit.is_finite()
            && self.limit > 0.0
            && self.used.is_finite()
            && self.used >= 0.0
            && self.remaining.is_finite()
            && self.remaining >= 0.0
            && self.remaining <= self.limit
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    #[serde(default)]
    pub provider: String,
    pub kind: WindowKind,
    pub start: Option<i64>,
    pub reset: i64,
    pub first_at: i64,
    pub last_at: i64,
    pub first_used: f64,
    pub last_used: f64,
    pub samples: u32,
    pub covered_seconds: i64,
    pub gaps: u32,
    pub adjustments: u32,
    pub observed_used: f64,
    pub complete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Window {
    summary: Summary,
    last: Sample,
    recent: VecDeque<Sample>,
    missing: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Ledger {
    #[serde(default)]
    provider: String,
    active: BTreeMap<WindowKind, Window>,
    closed: VecDeque<Summary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Estimate {
    pub kind: WindowKind,
    pub reset: i64,
    pub sampled_at: i64,
    pub remaining_pct: f64,
    pub sample_count: usize,
    pub span_seconds: i64,
    pub rate_pph: Option<f64>,
    /// Remaining percentage points per 24 hours. Never an observed rate or a daily reset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_budget_pct: Option<f64>,
    #[serde(default)]
    pub stationary: bool,
    pub exhaust_at: Option<i64>,
    pub before_reset: bool,
}

impl Estimate {
    /// A long window only needs a single fresh reading with a known future reset.
    /// Dividing by seconds avoids assumptions about subscription dates or day boundaries.
    pub fn budget(kind: WindowKind, sample: Sample, now: i64, freshness: i64) -> Option<Self> {
        if kind == WindowKind::FiveHour
            || !sample.valid(sample.at)
            || sample.at > now
            || now.saturating_sub(sample.at) > freshness.min(MAX_GAP)
        {
            return None;
        }
        let seconds = sample.reset.checked_sub(now)?;
        if seconds < 86400 || sample.remaining <= 0.0 {
            return None;
        }
        let remaining_pct = sample.remaining / sample.limit * 100.0;
        Some(Self {
            kind,
            reset: sample.reset,
            sampled_at: sample.at,
            remaining_pct,
            sample_count: 1,
            span_seconds: 0,
            rate_pph: None,
            daily_budget_pct: Some(remaining_pct * 86400.0 / seconds as f64),
            stationary: false,
            exhaust_at: None,
            before_reset: false,
        })
    }
}

impl Ledger {
    pub fn discard_short_window(&mut self) -> bool {
        self.active.remove(&WindowKind::FiveHour).is_some()
    }

    /// Old experiment files may still contain retired weekly/monthly forecast samples.
    /// Closed factual summaries are independent and remain intact.
    pub fn keep_short_window(&mut self) -> bool {
        let n = self.active.len();
        self.active.retain(|kind, _| *kind == WindowKind::FiveHour);
        n != self.active.len()
    }

    pub fn set_provider(&mut self, provider: &str) -> bool {
        if self.provider == provider {
            return false;
        }
        if !self.provider.is_empty() {
            self.active.clear();
        }
        self.provider = provider.to_owned();
        true
    }
    pub fn observe(
        &mut self,
        kind: WindowKind,
        sample: Option<Sample>,
        at: i64,
        duration: Option<i64>,
    ) -> bool {
        self.observe_with_history(kind, sample, at, duration, true)
    }

    pub fn observe_prediction(
        &mut self,
        kind: WindowKind,
        sample: Option<Sample>,
        at: i64,
        duration: Option<i64>,
    ) -> bool {
        self.observe_with_history(kind, sample, at, duration, false)
    }

    fn observe_with_history(
        &mut self,
        kind: WindowKind,
        sample: Option<Sample>,
        at: i64,
        duration: Option<i64>,
        keep_history: bool,
    ) -> bool {
        if keep_history {
            self.closed
                .retain(|window| window.reset >= at.saturating_sub(RETENTION));
        }
        if let Some(window) = self.active.get_mut(&kind) {
            if at < window.last.at {
                // A rollback makes the observation interval ambiguous.
                let changed = !window.missing;
                window.missing = true;
                window.recent.clear();
                return changed;
            }
            if at == window.last.at {
                return false;
            }
        }
        let Some(sample) = sample.filter(|s| {
            s.valid(at) && duration.map_or(true, |span| s.reset.saturating_sub(at) <= span)
        }) else {
            return self.active.get_mut(&kind).is_some_and(|window| {
                let changed = !window.missing;
                window.missing = true;
                window.recent.clear();
                changed
            });
        };
        if let Some(window) = self.active.get_mut(&kind) {
            if sample.reset < window.last.reset {
                // Backward corrections cannot establish a new identity safely.
                window.recent.clear();
                window.missing = true;
                return true;
            }
            if sample.reset == window.last.reset {
                window.append(sample);
                return true;
            }
        }
        let mut observed_start = None;
        if let Some(mut previous) = self.active.remove(&kind) {
            let summary = &mut previous.summary;
            let adjacent_reset = sample.reset.checked_sub(summary.reset).is_some_and(|span| {
                duration.map_or(
                    kind == WindowKind::Monthly && (27 * 86400..=32 * 86400).contains(&span),
                    |expected| expected == span,
                )
            });
            let continuous_boundary = at >= summary.reset
                && at.saturating_sub(summary.reset) <= EDGE_TOLERANCE
                && summary.reset.saturating_sub(summary.last_at) <= EDGE_TOLERANCE
                && at.saturating_sub(summary.last_at) <= MAX_GAP
                && adjacent_reset
                && !previous.missing;
            summary.complete = continuous_boundary
                && summary
                    .start
                    .is_some_and(|start| summary.first_at - start <= EDGE_TOLERANCE)
                && summary.first_used == 0.0
                && summary.gaps == 0
                && summary.adjustments == 0;
            if continuous_boundary && kind == WindowKind::Monthly {
                observed_start = Some(summary.reset);
            }
            if keep_history {
                self.closed.push_back(previous.summary);
                if self.closed.len() > MAX_SUMMARIES {
                    self.closed.pop_front();
                }
            }
        }
        let start = duration
            .and_then(|duration| sample.reset.checked_sub(duration))
            .filter(|start| *start <= at)
            .or(observed_start);
        self.active.insert(
            kind,
            Window {
                summary: Summary {
                    provider: self.provider.clone(),
                    kind,
                    start,
                    reset: sample.reset,
                    first_at: at,
                    last_at: at,
                    first_used: sample.used,
                    last_used: sample.used,
                    samples: 1,
                    covered_seconds: 0,
                    gaps: 0,
                    adjustments: 0,
                    observed_used: 0.0,
                    complete: false,
                },
                last: sample,
                recent: VecDeque::from([sample]),
                missing: false,
            },
        );
        true
    }

    pub fn closed(&self) -> &VecDeque<Summary> {
        &self.closed
    }

    pub fn estimates(&self, now: i64, freshness: i64) -> Vec<Estimate> {
        self.active
            .values()
            .filter_map(|window| window.estimate(now, freshness))
            .collect()
    }

    pub fn load(account_id: &str) -> Self {
        std::fs::read(path(account_id))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, account_id: &str) -> Result<(), String> {
        save_json(&path(account_id), self)
    }
}

fn save_json(target: &std::path::Path, value: &impl Serialize) -> Result<(), String> {
    let temporary = target.with_extension("json.tmp");
    std::fs::create_dir_all(crate::storage::config_dir()).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    std::fs::write(&temporary, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(temporary, target).map_err(|e| e.to_string())
}

pub(crate) fn path(account_id: &str) -> PathBuf {
    crate::storage::config_dir().join(format!("quota-windows-{account_id}.json"))
}

impl Window {
    fn append(&mut self, sample: Sample) {
        let elapsed = sample.at - self.last.at;
        let adjusted = sample.limit != self.last.limit
            || sample.used < self.last.used
            || (sample.remaining > self.last.remaining && sample.used >= self.last.used);
        let gap = self.missing || elapsed > MAX_GAP;
        self.summary.gaps += u32::from(gap);
        self.summary.adjustments += u32::from(adjusted);
        if !adjusted {
            self.summary.observed_used += sample.used - self.last.used;
        }
        if !gap {
            self.summary.covered_seconds += elapsed;
        }
        if adjusted || gap {
            self.recent.clear();
        }
        self.missing = false;
        self.summary.last_at = sample.at;
        self.summary.last_used = sample.used;
        self.summary.samples += 1;
        self.last = sample;
        // Evict before appending so a full deque never grows just to discard
        // the extra slot. The current sample is always inside its own lookback.
        if self.recent.len() >= 128 {
            self.recent.pop_front();
        }
        while self
            .recent
            .front()
            .is_some_and(|first| sample.at - first.at > LOOKBACK)
        {
            self.recent.pop_front();
        }
        self.recent.push_back(sample);
    }

    fn estimate(&self, now: i64, freshness: i64) -> Option<Estimate> {
        let last = self.last;
        if self.missing
            || last.reset <= now
            || last.at > now
            || now - last.at > freshness.min(MAX_GAP)
        {
            return None;
        }
        if self.summary.kind != WindowKind::FiveHour {
            return Estimate::budget(self.summary.kind, last, now, freshness);
        }
        let first = self.recent.front()?;
        let span = last.at - first.at;
        let remaining_pct = last.remaining / last.limit * 100.0;
        let rate_pph = if self.recent.len() >= 3 && span >= MIN_SPAN {
            Some((last.used - first.used) / last.limit * 360000.0 / span as f64)
        } else {
            None
        };
        let stationary = rate_pph.is_some()
            && self
                .recent
                .iter()
                .rev()
                .take_while(|sample| sample.used == last.used)
                .last()
                .is_some_and(|sample| last.at - sample.at >= MIN_IDLE);
        let exhaust_at = rate_pph
            .filter(|rate| *rate > 0.0 && !stationary && remaining_pct > 0.0)
            .and_then(|rate| {
                last.at
                    .checked_add((remaining_pct / rate * 3600.0).round() as i64)
            })
            .filter(|at| *at > now);
        Some(Estimate {
            kind: self.summary.kind,
            reset: last.reset,
            sampled_at: last.at,
            remaining_pct,
            sample_count: self.recent.len(),
            span_seconds: span,
            rate_pph,
            daily_budget_pct: None,
            stationary,
            exhaust_at,
            before_reset: exhaust_at.is_some_and(|at| at < last.reset),
        })
    }
}
