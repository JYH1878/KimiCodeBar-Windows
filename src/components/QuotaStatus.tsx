import { useTranslation } from "react-i18next";
import type { QuotaDetail, QuotaEstimate } from "../types";

function resetSecond(detail: QuotaDetail) {
  return Math.floor(Date.parse(detail.reset_time ?? "") / 1000);
}

export function quotaStatus(detail: QuotaDetail, estimate: QuotaEstimate | undefined, now: number, threshold = 20) {
  const reset = resetSecond(detail);
  const remaining = detail.percent_remaining;
  if (!Number.isFinite(remaining) || detail.limit <= 0 || reset <= now) return null;
  if (remaining <= 0) return "depleted";
  const low = remaining < threshold;
  const fallback = low ? "low" : null;
  if (!estimate || detail.conflicting || estimate.reset !== reset || estimate.sampled_at > now ||
    !Number.isFinite(estimate.remaining_pct) || Math.abs(estimate.remaining_pct - remaining) > 1e-6) return fallback;

  // Reject old hourly estimates on long windows, even during an upgrade.
  if (estimate.kind !== "five_hour") {
    const budget = estimate.daily_budget_pct;
    return !low && reset - now >= 86400 && budget != null && Number.isFinite(budget)
      && budget > 0 && budget <= 100 ? "budget" : fallback;
  }
  const eta = estimate.exhaust_at;
  if (estimate.sample_count >= 3 && estimate.span_seconds >= 600 &&
    estimate.rate_pph != null && Number.isFinite(estimate.rate_pph) && estimate.rate_pph > 0 &&
    !estimate.stationary && estimate.before_reset && eta !== null && eta > now && eta < reset) {
    return eta - now <= 1800 ? "minutes" : "eta";
  }
  return fallback;
}

export function QuotaStatus({ detail, estimate, now, threshold }: {
  detail: QuotaDetail;
  estimate?: QuotaEstimate;
  now: number;
  threshold?: number;
}) {
  const { t } = useTranslation();
  const status = quotaStatus(detail, estimate, now, threshold);
  if (!status) return null;
  const minutes = Math.ceil(((estimate?.exhaust_at ?? now) - now) / 60);
  const budget = estimate?.daily_budget_pct;
  const amount = budget != null && budget < 0.01 ? "<0.01" : budget?.toFixed(2);
  const basis = status === "budget" ? t("assistant.budgetBasis", { amount })
    : (status === "minutes" || status === "eta") && estimate?.rate_pph != null
      ? t("assistant.rate", { rate: estimate.rate_pph.toFixed(1), count: estimate.sample_count,
        minutes: Math.round(estimate.span_seconds / 60) })
      : undefined;
  const message = status === "budget" ? t("assistant.result.budget", { amount })
    : status === "minutes" || status === "eta" ? t("assistant.result.minutes", { minutes })
    : t(`assistant.result.${status}`);
  return <span className={`quota-status quota-status-${status}`} tabIndex={basis ? 0 : undefined}
    title={basis} aria-description={basis}>
    {message}
    {basis && <span className="quota-status-basis" aria-hidden="true">{basis}</span>}
  </span>;
}
