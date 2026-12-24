import { render, screen } from "@testing-library/react";
import { expect, it } from "vitest";
import i18n from "./i18n";
import { QuotaStatus, quotaStatus } from "./components/QuotaStatus";
import { HeroPair } from "./components/HeroPair";
import { MonthlyCard } from "./components/MonthlyCard";
import type { QuotaEstimate } from "./types";

it("uses a fixed clock for depletion, low allowance, stationary usage and reset", async () => {
  await i18n.changeLanguage("en");
  const now = 1700000000;
  const estimate: QuotaEstimate = { kind: "five_hour", reset: now + 3600, sampled_at: now,
    remaining_pct: 50, sample_count: 3, span_seconds: 600, rate_pph: 0,
    exhaust_at: null, before_reset: false };
  const detail = { used: 50, remaining: 50, limit: 100, percent_remaining: 50,
    reset_time: new Date(estimate.reset * 1000).toISOString() };
  expect(quotaStatus(detail, estimate, now)).toBeNull();
  expect(quotaStatus(detail, { ...estimate, rate_pph: null }, now)).toBeNull();
  expect(quotaStatus({ ...detail, percent_remaining: 0 }, undefined, now)).toBe("depleted");
  expect(quotaStatus({ ...detail, percent_remaining: 19 }, undefined, now)).toBe("low");
  expect(quotaStatus(detail, estimate, estimate.reset)).toBeNull();
  render(<QuotaStatus detail={detail} now={now} estimate={{ ...estimate, rate_pph: 100,
    before_reset: true, exhaust_at: now + 300 }} />);
  const status = screen.getByText("May run out in about 5 min");
  expect(status.tabIndex).toBe(0);
  expect(status.getAttribute("title")).toContain("100.0");
});

const now = 1700000000;
const reset = now + 3600;
const detailAt = (remaining: number, offset = 0) => ({
  used: 100 - remaining, remaining, limit: 100, percent_remaining: remaining,
  reset_time: new Date(reset * 1000 + offset).toISOString(),
});
const stationary = (remaining: number): QuotaEstimate => ({
  kind: "five_hour", reset, sampled_at: now, remaining_pct: remaining, sample_count: 40,
  span_seconds: 3600, rate_pph: 0, exhaust_at: null, before_reset: false,
});
const risk = { ...stationary(25), rate_pph: 300, exhaust_at: now + 300, before_reset: true };

it("applies changes to the configured threshold to the status and card color", async () => {
  await i18n.changeLanguage("en");
  const hero = (threshold: number, remaining: number) => <HeroPair now={now}
    fiveHour={detailAt(remaining)} estimates={[stationary(remaining)]} threshold={threshold} />;
  const { container, rerender } = render(hero(30, 25));
  expect(container.querySelector(".hero-card.low .quota-status-low")).not.toBeNull();
  rerender(hero(10, 15));
  expect(container.querySelector(".hero-card:not(.low)")).not.toBeNull();
  expect(container.querySelector(".quota-status")).toBeNull();
  rerender(hero(15, 15));
  expect(container.querySelector(".hero-card:not(.low)")).not.toBeNull();
  expect(container.querySelector(".quota-status")).toBeNull();
  expect(quotaStatus(detailAt(25), risk, now, 30)).toBe("minutes");
  expect(quotaStatus(detailAt(0), risk, now, 30)).toBe("depleted");
});

it.each([0, 1, 500, 987, 999])("matches the backend reset second with a %i ms tail", async (offset) => {
  await i18n.changeLanguage("en");
  render(<QuotaStatus detail={detailAt(25, offset)} estimate={risk} now={now} threshold={30} />);
  expect(screen.getByText("May run out in about 5 min")).toBeTruthy();
  expect(quotaStatus(detailAt(25, offset + 1000), risk, now, 30)).toBe("low");
  expect(quotaStatus(detailAt(25, offset), risk, reset, 30)).toBeNull();
});

it("keeps quiet for a continuously idle window above the threshold", () => {
  const idle = { ...stationary(78), rate_pph: 5, stationary: true };
  expect(quotaStatus(detailAt(78), idle, now, 20)).toBeNull();
  expect(quotaStatus(detailAt(78), idle, now, 80)).toBe("low");
  const { container } = render(<MonthlyCard monthly={{
    total_pct: 75, kimi_pct: 10, code_pct: 65, reset_time: detailAt(25).reset_time,
  }} now={now} threshold={30} />);
  expect(container.querySelector(".monthly-card.low .quota-status-low")).not.toBeNull();
});

it.each([
  [20, 80.1, "low", true],
  [20, 80, null, false],
  [20, 79.9, null, false],
  [30, 70.1, "low", true],
  [30, 70, null, false],
  [30, 69.9, null, false],
  [1, 99.1, "low", true],
  [1, 99, null, false],
  [99, 1.1, "low", true],
  [99, 1, null, false],
  [1, 100, "depleted", true],
])("shows the monthly quota at a %i%% threshold with %s%% used", (threshold, used, status, low) => {
  const { container } = render(<MonthlyCard threshold={threshold} now={now}
    estimate={{ ...stationary(100 - used), kind: "monthly" }}
    monthly={{ total_pct: used, kimi_pct: used, code_pct: 0, reset_time: detailAt(100 - used).reset_time }} />);
  expect(container.querySelector(".monthly-card")?.classList.contains("low")).toBe(low);
  if (status === null) expect(container.querySelector(".monthly-card .quota-status")).toBeNull();
  else expect(container.querySelector(`.monthly-card .quota-status-${status}`)).not.toBeNull();
});

it("ignores legacy monthly ETAs and preserves absolute low and depleted states", () => {
  const monthly = { total_pct: 75, kimi_pct: 75, code_pct: 0, reset_time: detailAt(25).reset_time };
  const estimate = { ...risk, kind: "monthly" as const };
  const { container, rerender } = render(<MonthlyCard monthly={monthly} threshold={30} now={now} estimate={estimate} />);
  expect(container.querySelector(".monthly-card.low .quota-status-low")).not.toBeNull();
  expect(container.querySelector(".quota-status-minutes")).toBeNull();
  rerender(<MonthlyCard monthly={{ ...monthly, total_pct: 100 }} threshold={30} now={now} estimate={estimate} />);
  expect(container.querySelector(".monthly-card.low .quota-status-depleted")).not.toBeNull();
});
