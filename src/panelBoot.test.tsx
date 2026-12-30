import { fireEvent, render, waitFor } from "@testing-library/react";
import { type ReactElement, StrictMode } from "react";
import { afterAll, afterEach, beforeAll, expect, it, vi } from "vitest";
import { panelStateFixture } from "./test/fixtures";
import { fakeEvents, tauriMocks } from "./test/tauri";

let entry: ReactElement;
beforeAll(async () => {
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.doMock("react-dom/client", () => ({ createRoot: () => ({
    render: (node: ReactElement) => { entry = node.type === StrictMode ? node.props.children : node; },
  }) }));
  await import("./panel");
});
afterEach(() => { vi.clearAllMocks(); });
afterAll(() => {
  vi.doUnmock("react-dom/client");
  vi.unstubAllGlobals();
});

it.each([
  [true, 0, 7],
  [false, 0, undefined],
  [true, 5, undefined],
  [true, undefined, undefined],
] as const)("only an in-flight first poll may serve the initial refresh (%s, %s)", async (loading, usage, join) => {
  fakeEvents();
  const invoke = tauriMocks().invoke;
  const accounts = [{ ...panelStateFixture.accounts[0], credential: true }];
  let reads = 0;
  invoke.mockImplementation(async (name) => {
    switch (name) {
      case "get_panel_state": return { accounts, loading, revision: 7, usage_revision: usage };
      case "refresh_now":
        reads++;
        return { accounts, loading: false, revision: 8 + reads, usage_revision: 7 + reads };
      case "get_settings": return { language: "zh", refresh_interval_min: 1 };
      case "get_usage_history": return [];
      case "get_local_usage_preview":
      case "check_update":
      case "set_panel_content_height": return {};
      case "get_local_usage": return null;
      default: throw Error(name);
    }
  });
  const view = render(entry);
  const refreshes = () => invoke.mock.calls.filter(([name]) => name === "refresh_now");
  const button = () => Array.from(view.container.querySelectorAll<HTMLButtonElement>(".footer-actions button"))
    .find((b) => b.textContent?.includes("⟳"))!;
  await waitFor(() => expect(button()?.disabled).toBe(false));
  expect(refreshes()).toEqual([join ? ["refresh_now", { startupRevision: join }] : ["refresh_now"]]);
  // The event need never arrive. The command reply alone publishes the new data.
  expect(invoke.mock.calls.filter(([name]) => name === "get_usage_history")).toHaveLength(2);
  fireEvent.click(button());
  await waitFor(() => expect(refreshes()).toHaveLength(2));
  expect(refreshes()[1]).toEqual(["refresh_now"]);
  view.unmount();
});

it.each([[0, 9], [2, undefined]] as const)(
  "only an explicitly reserved first cache read can join a poll started after it (usage %s)",
  async (usage, expected) => {
    fakeEvents();
    const invoke = tauriMocks().invoke;
    const accounts = [{ ...panelStateFixture.accounts[0], credential: true }];
    invoke.mockImplementation(async (name) => {
      switch (name) {
        case "get_panel_state":
          return { accounts, loading: false, startup_pending: true, revision: 9, usage_revision: usage };
        case "refresh_now": return { accounts, loading: false, revision: 12, usage_revision: 11 };
        case "get_settings": return { language: "zh", refresh_interval_min: 1 };
        case "get_usage_history": return [];
        case "get_local_usage_preview":
        case "set_panel_content_height":
        case "check_update": return {};
        case "get_local_usage": return null;
        default: throw Error(name);
      }
    });
    const view = render(entry);
    const refreshes = () => invoke.mock.calls.filter(([name]) => name === "refresh_now");
    const button = () => Array.from(view.container.querySelectorAll<HTMLButtonElement>(".footer-actions button"))
      .find((b) => b.textContent?.includes("⟳"))!;
    try {
      await waitFor(() => expect(button()?.disabled).toBe(false));
      expect(refreshes()).toEqual([expected ? ["refresh_now", { startupRevision: expected }] : ["refresh_now"]]);
      fireEvent.click(button());
      await waitFor(() => expect(refreshes()).toHaveLength(2));
      expect(refreshes()[1]).toEqual(["refresh_now"]);
    } finally {
      view.unmount();
    }
  },
);
