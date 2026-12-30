import { act, render } from "@testing-library/react";
import type { ReactElement } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { fakeEvents, tauriMocks } from "./test/tauri";

let widget: ReactElement;
beforeEach(async () => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-12-18T01:00:00Z"));
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.doMock("react-dom/client", () => ({ createRoot: () => ({ render: (node: ReactElement) => { widget = node; } }) }));
  await import("./widget");
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.doUnmock("react-dom/client");
  vi.unstubAllGlobals();
});

it.each(["ball", "bar", "strip"])("uses at most one format of each kind per update in %s mode", async mode => {
  const events = fakeEvents();
  const now = Date.now() / 1000;
  const snapshot = { has_data: true, account_kind: "quota", account_name: "demo", multiple_accounts: true,
    freshness: "live", center_metric: "five_hour", center_pct: 50, warn_threshold_pct: 20,
    five_hour_pct: 50, weekly_pct: 44.75, monthly_pct: 2.13, updated_at: now,
    five_hour_reset_at: now + 10, weekly_reset_at: now + 20, monthly_reset_at: now + 30 };
  tauriMocks().invoke.mockImplementation(async cmd => {
    if (cmd === "get_widget_state") return snapshot;
    if (cmd === "get_widget_layout") return mode === "strip" ?
      { revision: 1, phase: "strip", edge: "right", strip: [0, 0], mode: "ball" } :
      { revision: 1, phase: "compact", mode, edge: null, strip: null };
    if (cmd === "get_settings") return { language: "en", widget_opacity: 1 };
    throw new Error(cmd);
  });
  const view = render(widget);
  await act(async () => {});
  const root = view.container.querySelector<HTMLElement>(".widget")!;
  const before = root.title;
  expect(before).toContain("44.75");
  const originalDate = Intl.DateTimeFormat, originalNumber = Intl.NumberFormat;
  const dates = vi.spyOn(Intl, "DateTimeFormat").mockImplementation(function (lang, options) {
    return new originalDate(lang, options);
  });
  const numbers = vi.spyOn(Intl, "NumberFormat").mockImplementation(function (lang, options) {
    return new originalNumber(lang, options);
  });
  const count = 12;
  for (let i = 0; i < count; i++) {
    await act(async () => events.emit("widget-updated", { ...snapshot, weekly_pct: 46 + i }));
    expect(root.title).toContain(String(46 + i));
  }
  console.info(mode, "updates", count, "date", dates.mock.calls.length, "number", numbers.mock.calls.length);
  expect(dates.mock.calls.length).toBeLessThanOrEqual(count * (mode === "bar" ? 2 : 1));
  expect(numbers.mock.calls.length).toBeLessThanOrEqual(count);
  await act(async () => events.emit("widget-updated", snapshot));
  expect(root.title).toBe(before);
  await act(async () => { await vi.advanceTimersByTimeAsync(30_001); });
  expect(root.title).not.toBe(before);
  await act(async () => events.emit("settings-changed", { language: "zh", widget_opacity: 0.5 }));
  expect(root.title).toMatch(/[\u4e00-\u9fa5]/);
  expect(root.style.opacity).toBe("0.5");
  view.unmount();
  expect(events.listenerCount("widget-updated")).toBe(0);
  expect(events.listenerCount("widget-layout")).toBe(0);
});
