import { fireEvent, render, screen } from "@testing-library/react";
import { beforeAll, expect, it, vi } from "vitest";
import i18n from "./i18n";
import { MonthlyCard } from "./components/MonthlyCard";
import { HeroPair } from "./components/HeroPair";
import { WidgetVisuals } from "./components/WidgetVisuals";
import { TrendCard } from "./components/TrendCard";
import { ApiKeySection } from "./components/ApiKeySection";
import { MembershipCard } from "./components/MembershipCard";
import { todayWeeklyQuotaPct } from "./components/LocalUsageCard";
import type { QuotaEstimate, WidgetState } from "./types";

const recordLink = vi.hoisted(() => vi.fn());
vi.mock("./ipc", () => ({ openExternalUrl: recordLink }));
beforeAll(async () => { await i18n.changeLanguage("zh"); });

const now = 1797908828;
const reset = 1800420997;
const time = (at: number) => new Date(at * 1000).toISOString();
const month = { total_pct: 1.49, kimi_pct: 0, code_pct: 1.49, reset_time: time(reset) };
const budget: QuotaEstimate = {
  kind: "monthly", sampled_at: now, reset, remaining_pct: 98.51, sample_count: 1,
  span_seconds: 0, daily_budget_pct: 3.388014, rate_pph: null, exhaust_at: null, before_reset: false,
};

it("uses one monthly reading for a daily budget, never a short-run ETA", () => {
  const view = (estimate: QuotaEstimate, clock = now) =>
    <MonthlyCard monthly={month} threshold={20} now={clock} estimate={estimate} />;
  const { container, rerender } = render(view(budget));
  expect(screen.getByText("日均可用约 3.39%").getAttribute("title")).toContain("24");
  expect(container.querySelector<HTMLElement>(".quota-status-budget")?.tabIndex).toBe(0);
  rerender(view({ ...budget, sample_count: 22, daily_budget_pct: undefined,
    rate_pph: 1.87, before_reset: true, exhaust_at: now + 189632 }));
  expect(container.querySelector(".quota-status")).toBeNull();
  rerender(view(budget, reset - 86399));
  expect(container.querySelector(".quota-status")).toBeNull();
  rerender(view({ ...budget, reset: reset + 1 }));
  expect(container.querySelector(".quota-status")).toBeNull();
});

it("handles a real weekly allowance and hides synthetic counts for ratio readings", () => {
  const detail = { limit: 100, used: 2, remaining: 98, percent_remaining: 98, ratio_only: true,
    reset_time: time(now + 5 * 86400) };
  const { container } = render(<HeroPair weekly={detail} threshold={20} now={now} estimates={[{
    ...budget, kind: "weekly", reset: now + 5 * 86400, remaining_pct: 98, daily_budget_pct: 19.6,
  }]} />);
  expect(container.textContent).toContain("日均可用约 19.60%");
  expect(container.textContent).not.toContain("98/100");
});

it("uses a relative time across midnight and suppresses a disputed forecast", () => {
  const t = new Date(2026, 11, 22, 23, 35).getTime() / 1000;
  const detail = { limit: 100, used: 60, remaining: 40, percent_remaining: 40, reset_time: time(t + 6500) };
  const risk: QuotaEstimate = { kind: "five_hour", sampled_at: t, reset: t + 6500, remaining_pct: 40,
    sample_count: 5, span_seconds: 1200, rate_pph: 60, before_reset: true, exhaust_at: t + 2400 };
  const view = (conflicting: boolean) =>
    <HeroPair fiveHour={{ ...detail, conflicting }} now={t} threshold={20} estimates={[risk]} />;
  const { container, rerender } = render(view(false));
  expect(container.textContent).toContain("40 分钟");
  expect(container.textContent).not.toContain("00:15");
  rerender(view(true));
  expect(container.querySelector(".quota-status")).toBeNull();
});

const single: WidgetState = {
  has_data:true, account_kind:"quota", account_name:"Test", multiple_accounts:false,
  freshness:"live", updated_at:now, five_hour_pct:91, five_hour_reset_at:null,
  weekly_pct:null, weekly_reset_at:null, center_metric:"five_hour", center_pct:91,
  warn_threshold_pct:20, balance:null, balance_currency:null, balance_status:null,
};
it("does not render a missing 7d track and reports an independently low monthly balance", () => {
  const view = (state: WidgetState, kind: "dock" | "rail" | "orbit") =>
    <WidgetVisuals state={state} view={kind} now={now*1000} />;
  const {container,rerender} = render(view(single, "dock"));
  expect(container.querySelectorAll(".dock-gauge")).toHaveLength(1);
  rerender(view(single, "rail"));
  expect(container.querySelectorAll(".rail-row")).toHaveLength(1);
  const pair: WidgetState = {...single, monthly_pct: 1, monthly_reset_at: reset, center_metric: "monthly", center_pct: 1};
  rerender(view(pair,"rail"));
  expect(container.querySelectorAll(".rail-row")).toHaveLength(2);
  expect(container.textContent).toContain("月");
  expect(container.textContent).not.toContain("7d");
  rerender(view(pair,"orbit"));
  expect(container.textContent).toContain("月");
  expect(container.querySelector(".orbit-mark")).toBeTruthy();
  rerender(view({...pair,monthly_reset_at:now},"orbit"));
  expect(container.querySelector(".orbit-mark")).toBeNull();
});

it("only labels the 24h trend for applicable readings", () => {
  const t = Math.floor(Date.now()/1000);
  const {container} = render(<TrendCard points={[
    {t:t-90,weekly:4,five_hour:9,monthly:1.44},{t:t-10,five_hour:9,monthly:1.49}
  ]} weekly={false} monthly />);
  expect(container.querySelector(".trend-legend")?.textContent).not.toContain("7天");
  expect(container.querySelector(".trend-legend")?.textContent).toContain("月");
});

it("cannot carry a discontinued weekly reading into the local token card", () => {
  const clock = new Date(2026, 11, 24, 15);
  const t = clock.getTime()/1000;
  const old = [{t:t-86400,weekly:10},{t:t-3600,weekly:17}];
  expect(todayWeeklyQuotaPct(old,clock)).toBe(7);
  expect(todayWeeklyQuotaPct([{t,five_hour:12},...old],clock)).toBeNull();
  const view = render(<TrendCard points={[]} weekly={false} />);
  expect(view.container.querySelector(".trend-card")).toBeNull();
});

it("does not assign an unreported monthly split to Code or Kimi", () => {
  const { container } = render(<MonthlyCard threshold={20} now={now} monthly={{
    ...month,breakdown_unavailable:true,code_pct:0,kimi_pct:1.49
  }} />);
  expect(container.querySelector(".usage-foot")?.textContent).not.toMatch(/Kimi|Code/);
  expect(container.querySelector<HTMLElement>(".monthly-progress .seg-code")?.style.width).toBe("1.49%");
});

it.each([false,true])("routes a GLM team=%s key request to the selected subscription", (team) => {
  render(<ApiKeySection accountId="a" provider="glm" onChanged={()=>{}} status={null}
    account={{id:"a",name:"A",provider:"glm",glm_team:team}} />);
  fireEvent.click(screen.getByRole("button",{name:i18n.t("apiKey.glmGetKey")}));
  expect(recordLink).toHaveBeenCalledWith(team ? "https://bigmodel.cn/coding-plan?z_plan=team"
    : "https://bigmodel.cn/coding-plan/personal/overview");
});

it("keeps a legacy name, an official title, and an unknown membership distinct", () => {
  const {rerender} = render(<MembershipCard level="LEVEL_INTERMEDIATE" />);
  expect(screen.getByText("Allegretto")).toBeTruthy();
  rerender(<MembershipCard level="Pro" />);
  expect(screen.getByText("Pro")).toBeTruthy();
  rerender(<MembershipCard level="LEVEL_UNKNOWN" />);
  expect(screen.getByText(i18n.t("membership.unknown"))).toBeTruthy();
});
