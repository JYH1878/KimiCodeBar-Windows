import { act, render, waitFor } from "@testing-library/react";
import { createElement } from "react";
import { expect, it, vi } from "vitest";
import { exportStatistics, getStatistics, getStatisticsChoices, getStatisticsPage } from "../ipc";
import { fakeEvents, routeInvoke, tauriMocks } from "../test/tauri";
import { initialFilter } from "./display";
import type { StatisticsOverview } from "../types";
import fixture from "../__fixtures__/statistics.json";

it("tags the request at dispatch, scopes its pages to that snapshot and leaves exports independent", async () => {
  const invoke = tauriMocks().invoke;
  const first = JSON.parse(JSON.stringify(fixture.overview)) as StatisticsOverview;
  const second = { ...first, snapshot: { ...first.snapshot, key: "second" } };
  let complete!: (report: StatisticsOverview) => void;
  const slow = new Promise<StatisticsOverview>(resolve => { complete = resolve; });
  invoke.mockResolvedValue({}).mockReturnValueOnce(slow).mockResolvedValueOnce(second);
  const old = getStatistics(initialFilter);
  const next = await getStatistics({ ...initialFilter, days: 90 });
  complete(first);
  await old;
  await getStatisticsPage(initialFilter, first.snapshot, 30);
  await getStatisticsChoices({ ...initialFilter, days: 90 }, next.snapshot, "project", 100);
  await exportStatistics(initialFilter, first.snapshot, "json");
  const generations = (invoke.mock.calls as unknown[][]).map((call) =>
    (call[2] as { headers: Record<string, string> } | undefined)?.headers["x-kcb-report"]);
  expect(Number(generations[0])).toBeGreaterThan(0);
  expect(Number(generations[1])).toBeGreaterThan(Number(generations[0]));
  expect(generations[2]).toBe(generations[0]);
  expect(generations[3]).toBe(generations[1]);
  expect(generations[4]).toBeUndefined();
  expect(invoke.mock.calls[4][1]).toEqual({ filter: initialFilter, snapshot: first.snapshot, format: "json" });
});

it("late account broadcasts cannot restore an older label or trigger another report", async () => {
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  const owner = { id: "fixture-owner", provider: "kimi", name: "Original owner" };
  try {
    const bus = fakeEvents();
    const { invoke } = routeInvoke({
      get_settings: () => ({ language: "en", theme: "light" }),
      list_accounts: () => [owner],
      statistics_overview: () => fixture.overview,
    });
    const { StatisticsApp } = await import("./StatisticsApp");
    const page = render(createElement(StatisticsApp));
    const content = () => page.container.querySelector(".call-card")?.textContent;
    await waitFor(() => expect(content()).toContain(owner.name));
    await act(async () => bus.emit("quota-updated", { revision: 4, loading: false, accounts: [
      { account: { ...owner, name: "Current owner" } },
    ] }));
    await act(async () => {
      bus.emit("quota-updated", { revision: 2, loading: false, accounts: [{ account: owner }] });
      bus.emit("quota-updated", { revision: 3, loading: false, accounts: [] });
    });
    expect(content()).toContain("Current owner");
    expect(invoke.mock.calls.filter(([cmd]) => cmd === "statistics_overview")).toHaveLength(1);
    page.unmount();
    expect(bus.listenerCount("quota-updated")).toBe(0);
  } finally {
    vi.unstubAllGlobals();
  }
});
