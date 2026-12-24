import { act, render, waitFor } from "@testing-library/react";
import type { ReactElement } from "react";
import { expect, it, vi } from "vitest";
import { localScanFixture, panelStateFixture } from "./test/fixtures";
import { fakeEvents, tauriMocks } from "./test/tauri";
import type { LocalUsageStats } from "./types";

it("启动时线上刷新不重复排队，迟到的账本预览只填尚未扫完的账号", async () => {
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.stubGlobal("requestIdleCallback", () => 0);
  // Capture the entry point so Testing Library owns the root and its cleanup.
  let panel!: ReactElement;
  vi.doMock("react-dom/client", () => ({ createRoot: () => ({ render: (element: ReactElement) => { panel = element; } }) }));
  const events = fakeEvents();
  const accounts = ["a", "b"].map((id) => ({
    ...panelStateFixture.accounts[0], credential: true,
    account: { ...panelStateFixture.accounts[0].account, id, name: id },
  }));
  const state = { loading: false, accounts };
  const fresh = localScanFixture.coverage_ok.active_today;
  const saved = { ...localScanFixture.coverage_ok.quiet_today, last_scan_at: null, measured: false };
  let deliverPreview!: () => void;
  let finishScan!: () => void;
  const preview = new Promise((resolve) => { deliverPreview = () => resolve({ a: saved, b: saved }); });
  const scan = new Promise<LocalUsageStats>((resolve) => { finishScan = () => resolve(fresh); });
  const invoke = tauriMocks().invoke;
  invoke.mockImplementation(async (cmd, args) => {
    if (cmd === "get_panel_state" || cmd === "refresh_now") return state;
    if (cmd === "get_local_usage_preview") return preview;
    if (cmd === "get_local_usage") return args?.accountId === "a" ? fresh : scan;
    if (cmd === "get_usage_history") return [];
    if (cmd === "get_settings") return { language: "zh", refresh_interval_min: 3, minimal_mode: false };
    return {};
  });
  try {
    await import("./panel");
    const { container } = render(panel);
    const amounts = () => Array.from(container.querySelectorAll(".local-usage-card"), (card) =>
      card.querySelector(".local-tokens")?.textContent ?? "pending");
    await waitFor(() => expect(amounts()).toEqual(["450", "pending"]));
    await act(async () => {
      events.emit("quota-updated", state);
      deliverPreview();
    });
    expect(amounts()).toEqual(["450", "—"]);
    expect(invoke.mock.calls.filter(([cmd, args]) => cmd === "get_local_usage" && args?.accountId === "b")).toHaveLength(1);
    await act(async () => finishScan());
    expect(amounts()).toEqual(["450", "450"]);
    expect(container.querySelector(".local-usage-card[aria-busy=true]")).toBeNull();
  } finally {
    vi.doUnmock("react-dom/client");
    vi.unstubAllGlobals();
  }
});
