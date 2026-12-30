import { act, cleanup, fireEvent, render, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import fixture from "../__fixtures__/statistics.json";
import i18n from "../i18n";
import type { Account, StatisticsDay, StatisticsOverview } from "../types";
import { Charts } from "./Charts";
import { useDisplay } from "./display";

const accounts: Account[] = [];
const ids = new Set<string>();
const days: StatisticsDay[] = Array.from({ length: 90 }, (_, i) => ({
  day: new Date(Date.UTC(2026, 8, i + 1)).toISOString().slice(0, 10),
  tokens: i === 20 ? null : 800 + i,
  calls: i === 20 ? 0 : i + 1,
  coverage: i === 20 ? "missing" : "recorded",
  last_scan_ms: null,
}));
const report: StatisticsOverview = { ...fixture.overview as StatisticsOverview, days };

function Calendar({ value }: { value: StatisticsOverview }) {
  const display = useDisplay(accounts, ids);
  return <Charts report={value} display={display} change={() => {}} />;
}

beforeEach(async () => { await i18n.changeLanguage("en"); });
afterEach(() => { cleanup(); vi.restoreAllMocks(); });

it("formats each of 90 days once for bars and calendar, and keeps both in sync on hover", async () => {
  const translate = vi.spyOn(i18n, "t");
  const labels = () => translate.mock.calls.filter(([key]) => key === "dayLabel").length;
  const view = render(<Calendar value={report} />);
  const bars = view.container.querySelectorAll<HTMLButtonElement>(".bar-hit");
  const heat = view.container.querySelectorAll<HTMLButtonElement>(".heat-grid button");
  const active = () => view.container.querySelector(".inspect-day")!.textContent;
  expect(bars).toHaveLength(90);
  expect(heat).toHaveLength(90);
  const initial = labels();
  for (const i of [0, 20, 45, 89, 70]) {
    fireEvent.mouseOver(heat[i]);
    expect(bars[i].getAttribute("aria-label")).toBe(heat[i].title);
    expect(active()).toBe(bars[i].title);
    expect(heat[i].tabIndex).toBe(0);
    expect(bars[i].tabIndex).toBe(0);
  }
  const hovered = labels();
  console.info("day label translations at mount / after five movements", initial, hovered);
  const old = active();
  view.rerender(<Calendar value={{ ...report, days: days.map((d,i) => i === 70 ? { ...d, tokens: 3 } : d) }} />);
  expect(active()).not.toBe(old);
  const english = active();
  await act(async () => { await i18n.changeLanguage("zh"); });
  expect(active()).not.toBe(english);
  expect(initial).toBe(90);
  expect(hovered).toBe(initial);
});

it("keeps locale-only formatters while recomputing collisions on a newly loaded page", async () => {
  const first = "01234567abcde1234";
  const second = "01234567fffee1234";
  const view = renderHook((keys: Set<string>) => useDisplay(accounts, keys), {
    initialProps: new Set([first]),
  });
  const before = view.result.current;
  expect(before.name("project", first)).not.toContain(first);
  view.rerender(new Set([first,second]));
  const next = view.result.current;
  expect(next.name("project", first)).toContain(first);
  expect(next.name("project", second)).toContain(second);
  expect(next.number(null)).toBe("—");
  expect(next.number(0)).toBe("0");
  expect(next.number).toBe(before.number);
  expect(next.weekdays).toBe(before.weekdays);
  await act(async () => { await i18n.changeLanguage("zh"); });
  expect(view.result.current.weekdays).not.toEqual(before.weekdays);
  expect(view.result.current.name("project", second)).toContain(second);
});
