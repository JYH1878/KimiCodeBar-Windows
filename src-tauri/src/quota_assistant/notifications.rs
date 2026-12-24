use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Policy {
    pub low: Option<bool>,
    pub reset: Option<bool>,
    pub recovered: Option<bool>,
    pub risk: Option<bool>,
}

impl Policy {
    pub fn allows(self, defaults: Self, event: Event, legacy: bool) -> bool {
        let pick = |policy: Self| match event {
            Event::Low => policy.low,
            Event::Reset => policy.reset,
            Event::Recovered => policy.recovered,
            Event::Risk => policy.risk,
        };
        pick(self)
            .or_else(|| pick(defaults))
            .unwrap_or(legacy && matches!(event, Event::Low | Event::Reset))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuietHours {
    pub start: u16,
    pub end: u16,
}

impl QuietHours {
    pub fn contains(self, minute: u16) -> bool {
        match (self.start, self.end) {
            (start, end) if start < end => (start..end).contains(&minute),
            (start, end) if start > end && start < 1440 => minute >= start || minute < end,
            _ => false,
        }
    }

    pub fn valid(self) -> bool {
        self.start < 1440 && self.end < 1440
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub analysis: bool,
    pub defaults: Policy,
    pub quiet: Option<QuietHours>,
    pub accounts: BTreeMap<String, Policy>,
}

impl Preferences {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            analysis: true,
            defaults: Policy::default(),
            quiet: None,
            accounts: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    Low,
    Reset,
    Recovered,
    Risk,
}

#[derive(Debug, Clone, Copy)]
pub struct Reading<'a> {
    pub window: &'a str,
    pub reset: Option<i64>,
    pub low: bool,
    pub empty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Claimed {
    event: Event,
    window: String,
    cycle: i64,
    at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoticeState {
    claimed: Vec<Claimed>,
    low: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    low_cycles: BTreeMap<String, i64>,
    recovery_checks: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    exhausted: BTreeSet<String>,
    #[serde(default)]
    pub recovered_at: Option<i64>,
}

impl NoticeState {
    /// A plan change is not a recovery. An unreported but still applicable window
    /// must continue to block recovery, so never call this for a missing sample.
    pub fn retire_weekly(&mut self) {
        self.low.remove("weekly");
        self.low_cycles.remove("weekly");
        self.exhausted.remove("weekly");
        if self.recovery_checks.remove("weekly") && self.exhausted.is_empty() {
            // Pre-upgrade state does not identify which of its checks were empty.
            self.recovery_checks.clear();
        }
    }

    pub fn claim(&mut self, event: Event, window: &str, cycle: i64, now: i64) -> bool {
        self.claimed
            .retain(|entry| entry.cycle >= now || entry.at >= now.saturating_sub(90 * 86400));
        if self
            .claimed
            .iter()
            .any(|entry| entry.event == event && entry.window == window && entry.cycle == cycle)
        {
            return false;
        }
        self.claimed.push(Claimed {
            event,
            window: window.to_owned(),
            cycle,
            at: now,
        });
        if self.claimed.len() > 2048 {
            self.claimed.remove(0);
        }
        true
    }

    pub fn observe<'a>(&mut self, now: i64, readings: &[Reading<'a>]) -> Vec<(Event, &'a str)> {
        let mut notices = Vec::new();
        for reading in readings {
            if !reading.low {
                self.low.remove(reading.window);
                self.low_cycles.remove(reading.window);
                continue;
            }
            let entered_low = self.low.insert(reading.window.to_owned());
            let crossed_reset = reading.reset.is_some_and(|reset| {
                self.low_cycles
                    .insert(reading.window.to_owned(), reset)
                    .is_some_and(|previous| previous <= now && reset > now)
            });
            if (entered_low || crossed_reset)
                && self.claim(
                    Event::Low,
                    reading.window,
                    reading.reset.unwrap_or(now),
                    now,
                )
            {
                notices.push((Event::Low, reading.window));
            }
        }
        if readings.iter().any(|reading| reading.empty) {
            self.recovered_at = None;
            self.exhausted.extend(
                readings
                    .iter()
                    .filter(|r| r.empty)
                    .map(|r| r.window.to_owned()),
            );
            self.recovery_checks
                .extend(readings.iter().map(|reading| reading.window.to_owned()));
        } else if !self.recovery_checks.is_empty()
            && self
                .recovery_checks
                .iter()
                .all(|window| readings.iter().any(|reading| reading.window == window))
        {
            self.recovery_checks.clear();
            self.exhausted.clear();
            self.recovered_at = Some(now);
            if self.claim(Event::Recovered, "account", now, now) {
                notices.push((Event::Recovered, "account"));
            }
        }
        notices
    }

    pub fn load(account_id: &str) -> Self {
        std::fs::read(path(account_id))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, account_id: &str) -> Result<(), String> {
        super::save_json(&path(account_id), self)
    }
}

pub(crate) fn path(account_id: &str) -> PathBuf {
    crate::storage::config_dir().join(format!("quota-notices-{account_id}.json"))
}

/// The caller records events before delivery. Dropped events cannot be replayed.
#[derive(Debug, Clone, Copy, Default)]
pub struct DeliveryGate {
    pub quiet: bool,
    pub fullscreen: bool,
    pub silence: bool,
}

impl DeliveryGate {
    pub fn deliver<'a>(
        self,
        events: impl IntoIterator<Item = (Event, &'a str)>,
        mut send: impl FnMut(Event, &'a str),
    ) {
        if self.quiet || self.fullscreen || self.silence {
            return;
        }
        let mut types = BTreeSet::new();
        for (event, window) in events {
            if types.insert(event) {
                send(event, window);
            }
        }
    }
}
