import { act, fireEvent, render, waitFor } from "@testing-library/react";
import type { ReactElement } from "react";
import { expect, it, vi } from "vitest";
import { fakeEvents, tauriMocks } from "./test/tauri";

it("快捷菜单与设置窗同步，保存时保留其他修改和后端专属位置", async () => {
  const original = {
    refresh_interval_min: 5, adaptive_refresh: true, low_warn_enabled: true, warn_threshold_pct: 20,
    deepseek_warn_threshold: 5, autostart: false, minimal_mode: false, language: "zh", theme: "system",
    widget_enabled: true, widget_mode: "ball", widget_auto_hide: true, widget_opacity: 1,
    widget_dock_edge: "right", widget_x: 123, widget_y: 456,
    background_preset: "night", background_image: null,
  };
  const bus = fakeEvents();
  const { invoke } = tauriMocks();
  invoke.mockImplementation(async command => {
    if (command === "get_settings") return original;
    if (command === "list_accounts") return [{ id: "demo", name: "Demo", provider: "kimi" }];
    if (command === "save_settings") return;
    throw new Error(command);
  });
  let settings!: ReactElement;
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("requestAnimationFrame", (fn: () => void) => { fn(); return 1; });
  vi.doMock("@tauri-apps/api/app", () => ({ getVersion: async () => "1.13.0" }));
  vi.doMock("react-dom/client", () => ({
    createRoot: () => ({ render: (node: ReactElement) => { settings = node; } }),
  }));
  try {
    await import("./settings");
    const { container } = render(settings);
    await waitFor(() => expect(container.querySelector(".widget-settings")).not.toBeNull());
    const row = container.querySelector<HTMLElement>(".widget-settings")!;
    row.scrollIntoView = vi.fn();
    act(() => bus.emit("settings-navigate", "widget"));
    const input = (name: string) => row.querySelector<HTMLInputElement>("#widget-" + name)!;
    expect(input("auto-dock").checked).toBe(true);
    expect(input("always-on-top").checked).toBe(true);
    fireEvent.click(input("always-on-top"));
    fireEvent.change(input("opacity"), { target: { value: "75" } });
    act(() => bus.emit("settings-changed", {
      ...original, widget_auto_dock: false, widget_always_on_top: true,
    }));
    expect(input("auto-dock").checked).toBe(false);
    expect(input("always-on-top").checked).toBe(false);
    expect(input("auto-hide").checked).toBe(true);
    expect(input("opacity").value).toBe("75");
    await act(async () => { fireEvent.click(row.querySelector(".row-end button")!); });
    const payload = invoke.mock.calls.find(([cmd]) => cmd === "save_settings")?.[1]?.settings;
    expect(payload).toMatchObject({
      widget_auto_dock: false, widget_always_on_top: false, widget_auto_hide: true, widget_opacity: 0.75,
    });
    for (const key of ["widget_x", "widget_y", "widget_monitor", "widget_dock_edge",
      "background_image", "background_preset"]) {
      expect(payload).not.toHaveProperty(key);
    }
    expect(row.scrollIntoView).toHaveBeenCalled();
  } finally {
    vi.doUnmock("@tauri-apps/api/app");
    vi.doUnmock("react-dom/client");
    vi.unstubAllGlobals();
  }
});
