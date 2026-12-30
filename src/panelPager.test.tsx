import { act, fireEvent, render, waitFor } from "@testing-library/react";
import { type ReactElement, StrictMode } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { localScanFixture, panelStateFixture } from "./test/fixtures";
import { fakeEvents, tauriMocks } from "./test/tauri";
import * as advice from "./quotaAdvice";

afterEach(() => {
  vi.doUnmock("react-dom/client");
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it("switches preheated pages without recomputing unchanged cards, then honors the next second and new data", async () => {
  const clock = vi.spyOn(Date, "now").mockReturnValue(1_800_000_000_000);
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.stubGlobal("requestIdleCallback", () => 1);
  vi.stubGlobal("requestAnimationFrame", () => 1);
  vi.stubGlobal("cancelAnimationFrame", () => {});
  let entry!: ReactElement;
  vi.doMock("react-dom/client", () => ({ createRoot: () => ({
    render: (node: ReactElement) => { entry = node.type === StrictMode ? node.props.children : node; },
  }) }));
  const events = fakeEvents();
  const sample = panelStateFixture.accounts[0];
  const accounts = Array.from({ length: 4 }, (_, i) => ({
    ...sample, credential: true, account: { ...sample.account, provider: "kimi", id: "a"+i, name: "Test "+i },
  }));
  const state = { accounts, loading: false, revision: 1, usage_revision: 1 };
  tauriMocks().invoke.mockImplementation(async (cmd) => {
    if (cmd === "get_panel_state" || cmd === "refresh_now") return state;
    if (cmd === "get_settings") return { language: "zh", refresh_interval_min: 1 };
    if (cmd === "get_local_usage") return localScanFixture.coverage_ok.active_today;
    if (cmd === "get_usage_history") return [];
    if (["check_update","get_local_usage_preview","set_panel_content_height"].includes(cmd)) return {};
    throw Error(cmd);
  });
  const detail = vi.spyOn(advice, "accountWindows");
  const overview = vi.spyOn(advice, "overviewWindows");
  await import("./panel");
  const view = render(entry);
  await waitFor(() => expect(view.container.querySelectorAll(".page")).toHaveLength(5));
  expect(detail).toHaveBeenCalled();
  expect(overview).toHaveBeenCalled();
  detail.mockClear();
  overview.mockClear();
  const dots = view.container.querySelectorAll(".pager-dots .dot");
  for (const index of [1, 4, 2, 1, 0]) {
    fireEvent.click(dots[index]);
    expect(dots[index].getAttribute("aria-current")).toBe("page");
    expect(view.container.querySelectorAll(".page")[index].classList.contains("active")).toBe(true);
  }
  expect(detail).not.toHaveBeenCalled();
  expect(overview).not.toHaveBeenCalled();
  clock.mockReturnValue(1_800_000_001_000);
  await act(async () => events.emit("quota-updated", { ...state, revision: 2 }));
  expect(detail).toHaveBeenCalledTimes(4);
  expect(overview).toHaveBeenCalledTimes(4);
  detail.mockClear();
  const changed = structuredClone(accounts);
  changed[2].account.name = "Edited";
  await act(async () => events.emit("quota-updated", { ...state, accounts: changed, revision: 3 }));
  expect(detail).toHaveBeenCalledTimes(1);
  expect(view.container.querySelectorAll(".ov-name")[2]?.textContent).toBe("Edited");
  fireEvent.click(view.container.querySelectorAll(".ov-row")[2]);
  expect(dots[3].getAttribute("aria-current")).toBe("page");
  view.unmount();
});
