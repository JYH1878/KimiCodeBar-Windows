//! Half-open local calendar intervals. Never subtract a fixed 86,400 seconds
//! from a timestamp to find another local day.
use super::{Filter, Result, INVALID};
use chrono::{DateTime, Days, NaiveDate, TimeZone};

pub(super) fn start<T: TimeZone>(date: NaiveDate, tz: &T) -> Result<i64> {
    let midnight = date.and_hms_opt(0, 0, 0).ok_or(INVALID)?;
    // A transition may skip midnight, repeat it, or skip a whole date.
    // Choose the first representable instant in the date or its successor.
    for minutes in 0..=1440 {
        let local = midnight
            .checked_add_signed(chrono::Duration::minutes(minutes))
            .ok_or(INVALID)?;
        if let Some(dt) = tz.from_local_datetime(&local).earliest() {
            return Ok(dt.timestamp_millis());
        }
    }
    Err(INVALID)
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Day {
    pub date: NaiveDate,
    pub from: i64,
    pub until: i64,
}

impl Day {
    pub fn new<T: TimeZone>(date: NaiveDate, tz: &T) -> Result<Self> {
        Ok(Self {
            date,
            from: start(date, tz)?,
            until: start(date.succ_opt().ok_or(INVALID)?, tz)?,
        })
    }
}

pub(super) struct Calendar {
    pub days: Vec<Day>,
    pub until: i64,
    pub ongoing: bool,
}

impl Calendar {
    pub fn new<T: TimeZone>(filter: &Filter, at: &DateTime<T>) -> Result<Self> {
        if !matches!(filter.days, 1 | 7 | 30 | 90) {
            return Err(INVALID);
        }
        let today = at.date_naive();
        let end = filter.day.unwrap_or(today);
        if end > today || (today - end).num_days() >= i64::from(filter.days) {
            return Err(INVALID);
        }
        let count = if filter.day.is_some() {
            1
        } else {
            u64::from(filter.days)
        };
        let days = (0..count * 2)
            .rev()
            .map(|i| {
                Day::new(
                    end.checked_sub_days(Days::new(i)).ok_or(INVALID)?,
                    &at.timezone(),
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let until = days
            .last()
            .ok_or(INVALID)?
            .until
            .min(at.timestamp_millis().checked_add(1).ok_or(INVALID)?);
        Ok(Self {
            days,
            until,
            ongoing: end == today,
        })
    }

    pub fn middle(&self) -> usize {
        self.days.len() / 2
    }
    pub fn current_from(&self) -> i64 {
        self.days[self.middle()].from
    }
}

#[cfg(test)]
#[path = "calendar_tests.rs"]
mod tests;
