import { act, render, waitFor } from "@testing-library/react";
import type { ReactElement } from "react";
import { expect, it, vi } from "vitest";
import type { AccountPanel, PanelState } from "./types";
import { fakeEvents, tauriMocks } from "./test/tauri";
import { localScanFixture, panelStateFixture } from "./test/fixtures";

// Exercise the actual panel entry point, including the overview and settings broadcasts.
it("keeps the monthly card usable with no 5h, no applicable weekly and no extra notice", async () => {
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.stubGlobal("requestIdleCallback", () => 0);
  let panel!: ReactElement;
  vi.doMock("react-dom/client", () => ({ createRoot: () => ({ render: (node: ReactElement) => { panel = node; } }) }));
  const bus = fakeEvents();
  const now = Math.floor(Date.now() / 1000);
  const reset = now + 2512169;
  const reset_time = new Date(reset * 1000).toISOString();
  const reading: AccountPanel = {
    ...panelStateFixture.accounts[0], credential: true, quota: null, error: null, fetched_at: now,
    monthly: { total_pct: 1.49, kimi_pct: 0, code_pct: 1.49, reset_time },
    monthly_live: true, monthly_sampled_at: now, monthly_from_quota: true, low_warning: false,
    estimates: [{ kind: "monthly", sampled_at: now, reset, remaining_pct: 98.51,
      sample_count: 1, span_seconds: 0, rate_pph: null, daily_budget_pct: 3.388, exhaust_at: null, before_reset: false }],
  };
  const settings = { language:"zh",refresh_interval_min:3,minimal_mode:false,warn_threshold_pct:20,quota_assistant:{analysis:true} };
  const state: PanelState = { loading: false, accounts: [reading] };
  tauriMocks().invoke.mockImplementation(async (cmd) => {
    if (cmd === "get_panel_state" || cmd === "refresh_now") return state;
    if (cmd === "get_settings") return settings;
    if (cmd === "get_local_usage") return localScanFixture.coverage_ok.active_today;
    if (cmd === "get_usage_history") return [{t:now-120,weekly:0,monthly:0.77},{t:now-60,weekly:2,monthly:1.49}];
    return {};
  });
  try {
    await import("./panel");
    const { container } = render(panel);
    const month = () => container.querySelector(".monthly-card");
    const send = async (p: AccountPanel) => {
      state.accounts = [p];
      await act(async () => bus.emit("quota-updated", { ...state }));
    };
    await waitFor(() => expect(month()?.textContent).toContain("3.39%"));
    expect(container.querySelector(".page-loading")).toBeNull();
    expect(container.querySelectorAll(".monthly-card")).toHaveLength(1);
    expect(container.querySelector(".ov-windows")?.textContent).toContain("月度");
    expect(container.querySelector(".ov-windows")?.textContent).not.toContain("7天");
    expect(container.querySelector(".local-usage-card")?.textContent).not.toContain("占用周额度");

    const five = { used:9, remaining:91, limit:100, percent_remaining:91 };
    await send({...reading, quota:{five_hour:five, weekly:{...five,percent_remaining:0}}});
    expect(container.querySelectorAll(".hero-card")).toHaveLength(1);
    expect(container.querySelector(".ov-windows")?.textContent).toContain("91%");
    expect(container.querySelector(".ov-windows")?.textContent).not.toContain("7天");
    await act(async () => bus.emit("settings-changed", {...settings,minimal_mode:true,quota_assistant:{analysis:false}}));
    await waitFor(() => expect(container.querySelector(".ov-mini-nums")?.textContent).toContain("月度"));
    expect(month()?.textContent).not.toContain("日均");
    await send({...reading,monthly:{...reading.monthly!,total_pct:99,code_pct:99},low_warning:true});
    expect(month()?.textContent).toContain("额度偏低");
    await send({...reading,monthly_live:false,monthly_error:"expired",monthly:{...reading.monthly!,total_pct:99}});
    expect(month()?.classList.contains("low")).toBe(false);
    expect(month()?.textContent).toContain("上次读数");
    await send({...reading,monthly:null,monthly_live:false,estimates:[]});
    expect(container.querySelector(".page-loading")).toBeNull();
    expect(container.textContent).toContain("暂无有效额度");
  } finally {
    vi.doUnmock("react-dom/client");
    vi.unstubAllGlobals();
  }
});
