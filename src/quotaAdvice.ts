import type { AccountPanel, QuotaEstimate } from "./types";

/** Accept old snapshots during upgrade without reviving retired personal windows. */
export function accountWindows(panel: AccountPanel) {
  const { account, quota } = panel;
  const five = quota?.five_hour;
  const weekly = account.provider === "glm" || quota?.business ? quota?.weekly : undefined;
  const monthly = account.provider === "kimi" ? panel.monthly : undefined;
  return { five, weekly, monthly };
}

export function overviewWindows(panel: AccountPanel) {
  const { five, weekly, monthly } = accountWindows(panel);
  const rows: { key: string; remaining: number; reset?: string; cached?: boolean }[] = [];
  if (five) rows.push({ key: "overview.fiveHour", remaining: five.percent_remaining, reset: five.reset_time });
  if (weekly) rows.push({ key: "overview.weekly", remaining: weekly.percent_remaining, reset: weekly.reset_time });
  if (monthly) rows.push({ key: "overview.monthly", remaining: 100 - monthly.total_pct,
    reset: monthly.reset_time, cached: !panel.monthly_live });
  if (panel.quota?.total) rows.push({ key: "panel.totalQuota", remaining: panel.quota.total.percent_remaining });
  return rows;
}

export function validEstimates(panel: AccountPanel, now: number, freshness: number): QuotaEstimate[] {
  if (panel.error !== null || !panel.credential) return [];
  const { five, weekly, monthly } = accountWindows(panel);
  return (panel.estimates ?? []).filter((estimate) => {
    if (estimate.kind === "weekly" && !weekly) return false;
    if (estimate.kind === "monthly" && (!monthly || !panel.monthly_live || panel.monthly_conflict)) return false;
    if (estimate.kind === "five_hour" && (!five || five.conflicting)) return false;
    const index = estimate.kind === "five_hour" ? 0 : estimate.kind === "weekly" ? 1 : null;
    return (index === null || panel.glm_window_trust?.[index] !== false)
      && estimate.sampled_at <= now && now - estimate.sampled_at <= Math.min(freshness, 1800)
      && estimate.reset > now;
  });
}
