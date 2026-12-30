import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ReactElement } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { fakeEvents, tauriMocks } from "../test/tauri";
import { dataHealthFixture, localScanFixture, panelStateFixture } from "../test/fixtures";
import fixture from "../__fixtures__/statistics.json";

const invoke = tauriMocks().invoke;

beforeEach(() => {
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.stubGlobal("requestIdleCallback", () => 0);
  const state = { ...panelStateFixture, accounts: panelStateFixture.accounts.map((a) => ({ ...a, credential: false })) };
  invoke.mockImplementation(async (name) => {
    switch (name) {
      case "get_settings": return { language: "zh", refresh_interval_min: 3, widget_opacity: 0.8, widget_mode: "ball" };
      case "list_accounts": return state.accounts.map((a) => a.account);
      case "get_panel_state": case "refresh_now": return state;
      case "get_usage_history": return [];
      case "get_local_usage": return localScanFixture.coverage_ok.active_today;
      case "get_local_usage_preview": return {};
      case "get_data_health": return dataHealthFixture;
      case "get_widget_layout": return { revision: 1, phase: "compact", mode: "ball", edge: null, strip: null };
      case "get_widget_state": return { has_data: false, account_name: "", account_kind: "quota", freshness: "empty" };
      case "statistics_overview": return fixture.overview;
      case "open_statistics": case "set_panel_content_height": case "set_panel_glass": return undefined;
      default: throw new Error(name);
    }
  });
});

afterEach(() => {
  vi.doUnmock("react-dom/client");
  vi.unstubAllGlobals();
});

it("panel, settings and widget mount and receive updates without running a statistics query", async () => {
  const events = fakeEvents();
  const entries: ReactElement[] = [];
  // Capture only the host root. Testing Library mounts the real entry trees.
  vi.doMock("react-dom/client", () => ({ createRoot: () => ({ render: (node: ReactElement) => entries.push(node) }) }));
  await import("../panel");
  await import("../settings");
  await import("../widget");
  expect(entries).toHaveLength(3);
  const views = entries.map((node) => render(node));
  const launchers = await screen.findAllByRole("button", { name: "用量统计" });
  await waitFor(() => expect(screen.getAllByRole("button", { name: "用量统计" })).toHaveLength(2));
  expect(views[2].container.querySelector(".widget")).toBeTruthy();
  await act(async () => {
    events.emit("local-usage-updated");
    events.emit("settings-changed", { language: "zh", widget_opacity: 0.8 });
  });
  expect(invoke.mock.calls.some(([cmd]) => cmd.includes("statistics"))).toBe(false);
  expect(document.querySelector(".statistics")).toBeNull();
  expect(launchers.length).toBeGreaterThan(0);
  for (const action of screen.getAllByRole("button", { name: "用量统计" })) {
    await act(async () => { fireEvent.click(action); });
  }
  expect(invoke.mock.calls.filter(([cmd]) => cmd.includes("statistics"))).toEqual([
    ["open_statistics"], ["open_statistics"],
  ]);
  views.forEach((v) => v.unmount());
});

it("the statistics entry mounts once and pagehide releases its event subscriptions and React tree", async () => {
  const events = fakeEvents();
  const host = document.createElement("div");
  host.id = "root";
  document.body.append(host);
  try {
    await act(async () => { await import("../statistics"); });
    await screen.findByRole("table");
    expect(invoke.mock.calls.filter(([name]) => name === "statistics_overview")).toHaveLength(1);
    expect(events.listenerCount("local-usage-updated")).toBe(1);
    await act(async () => { window.dispatchEvent(new Event("pagehide")); });
    expect(host.childElementCount).toBe(0);
    expect(events.listenerCount("settings-changed")).toBe(0);
    expect(events.listenerCount("local-usage-updated")).toBe(0);
    events.emit("local-usage-updated");
    expect(invoke.mock.calls.filter(([name]) => name === "statistics_overview")).toHaveLength(1);
  } finally {
    host.remove();
  }
});

it("a committed cleanup invalidates an open legacy session view while routine scans preserve it", async () => {
  const events = fakeEvents();
  const { DataHealthCard } = await import("../components/DataHealthCard");
  const { default: i18n } = await import("../i18n");
  await i18n.changeLanguage("zh");
  let removed = false;
  invoke.mockImplementation(async (name, args) => {
    if (name === "get_data_health") return dataHealthFixture.covered;
    if (name === "query_local_token_history") {
      if (removed) return { calls: [], sessions: [], more: false };
      const details = (args?.filter as { session?: string }).session;
      const row = { session: "abcdefghijklm", account: "unassigned", source: "kimi", parent: null, workflow: null, tokens: 1200, latest: 1800000000000, calls: 1 };
      return details
        ? { sessions: [], calls: [{ time: row.latest, model: "legacy-model", input: 1190, output: 10, cache: null, tokens: row.tokens }], more: false }
        : { sessions: [row], calls: [], more: false };
    }
    throw new Error(name);
  });
  render(<DataHealthCard open onToggle={() => {}} />);
  fireEvent.click(await screen.findByRole("button", { name: "消耗明细" }));
  fireEvent.click(await screen.findByRole("button", { name: /abcdefghij/ }));
  await screen.findByText("legacy-model");
  await act(async () => events.emit("local-usage-updated"));
  expect(screen.getByText("legacy-model")).toBeTruthy();
  removed = true;
  await act(async () => events.emit("local-usage-updated", "history-cleared"));
  await screen.findByText("没有符合条件的消耗记录。");
  expect(screen.queryByText("legacy-model")).toBeNull();
  expect(invoke.mock.calls.some(([cmd]) => cmd.startsWith("statistics_"))).toBe(false);
});
