import { expect, it } from "vitest";
import sample from "../__fixtures__/statistics.json";
import type {
  StatisticsCall, StatisticsChoices, StatisticsDay, StatisticsEntry, StatisticsFilter,
  StatisticsOverview, StatisticsPage, StatisticsPart, StatisticsPeriod, StatisticsSnapshot,
} from "../types";
import zh from "./zh.json";
import en from "./en.json";

function check<T extends object>(input: object, keys: Record<keyof T, true>) {
  expect(Object.keys(input).sort()).toEqual(Object.keys(keys).sort());
}

it("the statistics filter, overview, facets and call pages match real Rust serialization", () => {
  check<StatisticsFilter>(sample.filter, { account: true, agent: true, day: true, days: true, model: true, project: true, source: true });
  for (const data of [sample.overview, sample.selected, sample.empty]) {
    check<StatisticsOverview>(data, { snapshot: true, current: true, previous: true, days: true, facets: true, page: true });
    check<StatisticsSnapshot>(data.snapshot, { at_ms: true, key: true });
    check<StatisticsPage>(data.page, { offset: true, more: true, calls: true });
    for (const period of [data.current, data.previous]) {
      check<StatisticsPeriod>(period, {
        calls: true, coverage: true, covered_days: true, tokens: true, parts: true, from: true, through: true, ongoing: true,
      });
      check<StatisticsPeriod["parts"]>(period.parts, { input: true, output: true, cache_read: true, cache_write: true, reasoning: true });
      Object.values(period.parts).forEach((part) => check<StatisticsPart>(part, { tokens: true, known: true }));
    }
    for (const day of data.days) {
      check<StatisticsDay>(day, { day: true, calls: true, tokens: true, coverage: true, last_scan_ms: true });
      expect(["missing", "partial", "zero", "recorded"]).toContain(day.coverage);
    }
    check<StatisticsOverview["facets"]>(data.facets, { project: true, agent: true, account: true, model: true, source: true });
    for (const options of Object.values(data.facets)) {
      check<StatisticsChoices>(options, { entries: true, more: true });
      for (const entry of options.entries) check<StatisticsEntry>(entry, { value: true, name: true, calls: true, tokens: true });
    }
    for (const call of data.page.calls) {
      check<StatisticsCall>(call, {
        time: true, source: true, project: true, project_name: true, agent: true, model: true, account: true,
        input: true, output: true, cache_read: true, cache_write: true, reasoning: true, tokens: true,
        cache_in_input: true, complete: true,
      });
      expect(call.cache_in_input).toBe(["zcode", "codex"].includes(call.source));
    }
  }
  expect(sample.selected.page.calls.every((call) => call.account === sample.filter.account
    && call.agent === sample.filter.agent && call.model === sample.filter.model
    && call.project === sample.filter.project && call.source === sample.filter.source)).toBe(true);
  expect(sample.overview.page.calls.find((c) => c.source === "codex")?.cache_write).toBeNull();
});

it("every statistics translation preserves all formatting arguments in both languages", () => {
  expect(Object.keys(en).sort()).toEqual(Object.keys(zh).sort());
  const slots = (text: string) => [...text.matchAll(/{{([^}]+)}}/g)].map((m) => m[1]).sort();
  for (const key of Object.keys(zh) as (keyof typeof zh)[]) {
    expect(zh[key].trim()).not.toBe("");
    expect(en[key].trim()).not.toBe("");
    expect(slots(zh[key])).toEqual(slots(en[key]));
  }
});
