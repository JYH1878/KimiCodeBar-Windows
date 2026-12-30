use super::*;
use chrono::{FixedOffset, LocalResult, NaiveDateTime, Timelike};

/// A deterministic clock with a spring gap, fall fold and a skipped midnight.
/// The test process's OS time zone and user settings are never changed.
#[derive(Clone, Copy)]
struct Zone;

fn offset(h: i32) -> FixedOffset {
    FixedOffset::east_opt(h * 3600).unwrap()
}

impl TimeZone for Zone {
    type Offset = FixedOffset;
    fn from_offset(_: &Self::Offset) -> Self {
        Zone
    }
    fn offset_from_local_date(&self, date: &NaiveDate) -> LocalResult<Self::Offset> {
        self.offset_from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
    }
    fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> LocalResult<Self::Offset> {
        let date = local.date();
        if date == d(3, 29) && local.hour() == 2 || date == d(11, 1) && local.hour() == 0 {
            return LocalResult::None;
        }
        if date == d(10, 25) && local.hour() == 2 {
            return LocalResult::Ambiguous(offset(2), offset(1));
        }
        let summer = (*local >= d(3, 29).and_hms_opt(3, 0, 0).unwrap()
            && *local < d(10, 25).and_hms_opt(2, 0, 0).unwrap())
            || date >= d(11, 1);
        LocalResult::Single(offset(if summer { 2 } else { 1 }))
    }
    fn offset_from_utc_date(&self, date: &NaiveDate) -> Self::Offset {
        self.offset_from_utc_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
    }
    fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> Self::Offset {
        let summer = (*utc >= d(3, 29).and_hms_opt(1, 0, 0).unwrap()
            && *utc < d(10, 25).and_hms_opt(1, 0, 0).unwrap())
            || *utc >= d(10, 31).and_hms_opt(23, 0, 0).unwrap();
        offset(if summer { 2 } else { 1 })
    }
}

fn d(month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, month, day).unwrap()
}

#[test]
fn local_days_are_contiguous_across_short_long_and_midnight_transitions() {
    for (date, hours) in [(d(3, 29), 23), (d(10, 25), 25), (d(11, 1), 23)] {
        let day = Day::new(date, &Zone).unwrap();
        assert_eq!(day.until - day.from, hours * 3_600_000);
        assert_eq!(
            Day::new(date.pred_opt().unwrap(), &Zone).unwrap().until,
            day.from
        );
        assert_eq!(
            Day::new(date.succ_opt().unwrap(), &Zone).unwrap().from,
            day.until
        );
        for instant in [day.from, day.until - 1] {
            assert_eq!(
                Zone.timestamp_millis_opt(instant)
                    .single()
                    .unwrap()
                    .date_naive(),
                date
            );
        }
    }
}
