//! Select one monthly reading per account. Only 5h predictions use a sampled slope.
#[cfg(test)]
mod tests;

use super::{AccountPanel, AccountRuntime, KimiQuota, MonthlyInfo, QuotaFetchStatus};
use kimicodebar::quota_assistant::{Estimate, Sample, WindowKind};

#[derive(Default)]
pub(super) struct MonthlyView {
    pub info: Option<MonthlyInfo>,
    pub sampled_at: Option<i64>,
    pub from_quota: bool,
    pub live: bool,
    pub conflict: bool,
}

pub(crate) fn reset_second(info: &MonthlyInfo) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(info.reset_time.as_deref()?)
        .ok()
        .map(|t| t.timestamp())
}

fn fresh(at: Option<i64>, now: i64, freshness: i64) -> bool {
    at.is_some_and(|at| at <= now && now.saturating_sub(at) <= freshness)
}

impl MonthlyView {
    pub(super) fn select(runtime: &AccountRuntime, now: i64, freshness: i64) -> Self {
        let quota = runtime.last_quota.as_ref();
        let primary = quota.and_then(|(q, at)| q.usage_monthly.as_ref().map(|m| (m, *at)));
        // A personal web subscription must never be grafted onto an enterprise workspace.
        let web = runtime
            .monthly
            .as_ref()
            .filter(|_| !quota.is_some_and(|(q, _)| q.business));
        let current = |info: &MonthlyInfo, at| {
            (0.0..=100.0).contains(&info.total_pct)
                && fresh(at, now, freshness)
                && reset_second(info).map_or(true, |end| end > now)
        };
        let web_live = runtime.monthly_live
            && runtime.monthly_error.is_none()
            && web.is_some_and(|m| current(m, runtime.monthly_fetched_at));
        if let Some((info, at)) = primary {
            let live = runtime.quota_fetch == QuotaFetchStatus::Live && current(info, Some(at));
            if live || !web_live {
                // The quota request is tied to the active Code account. Never add two totals,
                // combine their breakdowns or take a reset from the other response.
                let conflict = live && web_live && web.is_some_and(|m| {
                    (info.total_pct - m.total_pct).abs() > 1.0
                        || matches!((reset_second(info),reset_second(m)),(Some(a),Some(b)) if a!=b)
                });
                return Self {
                    info: Some(info.clone()),
                    sampled_at: Some(at),
                    live,
                    conflict,
                    from_quota: true,
                };
            }
        }
        Self {
            info: web.cloned(),
            sampled_at: web.and(runtime.monthly_fetched_at),
            live: web_live,
            ..Self::default()
        }
    }

    pub(super) fn budget(&self, now: i64, freshness: i64) -> Option<Estimate> {
        if !self.live || self.conflict {
            return None;
        }
        let info = self.info.as_ref()?;
        Estimate::budget(
            WindowKind::Monthly,
            Sample {
                at: self.sampled_at?,
                reset: reset_second(info)?,
                used: info.total_pct,
                limit: 100.0,
                remaining: 100.0 - info.total_pct,
            },
            now,
            freshness,
        )
    }
}

pub(super) fn quota_estimates(
    runtime: &AccountRuntime,
    quota: &KimiQuota,
    trust: (bool, bool),
    now: i64,
    freshness: i64,
) -> Vec<Estimate> {
    let mut estimates = Vec::new();
    if runtime.quota_fetch != QuotaFetchStatus::Live {
        return estimates;
    }
    let Some((_, at)) = runtime.last_quota.as_ref() else {
        return estimates;
    };
    if let Some(five) = quota
        .five_hour
        .as_ref()
        .filter(|q| trust.0 && !q.conflicting)
    {
        estimates.extend(
            runtime
                .quota_windows
                .estimates(now, freshness)
                .into_iter()
                .filter(|e| {
                    e.kind == WindowKind::FiveHour
                        && e.sampled_at == *at
                        && Some(e.reset) == five.reset_time.map(|t| t.timestamp())
                        && (e.remaining_pct - five.percent_remaining).abs() < 1e-6
                }),
        );
    }
    if let Some(week) = quota.weekly.as_ref().filter(|q| trust.1 && !q.conflicting) {
        if let Some(reset) = week
            .reset_time
            .map(|time| time.timestamp())
            .filter(|t| t.saturating_sub(*at) <= 7 * 86400)
        {
            estimates.extend(Estimate::budget(
                WindowKind::Weekly,
                Sample {
                    at: *at,
                    reset,
                    used: week.used,
                    limit: week.limit,
                    remaining: week.remaining,
                },
                now,
                freshness,
            ));
        }
    }
    estimates
}

impl AccountPanel {
    pub(crate) fn active_monthly(&self) -> Option<&MonthlyInfo> {
        self.monthly.as_ref().filter(|_| {
            self.monthly_live && (self.monthly_from_quota || self.monthly_error.is_none())
        })
    }
}
