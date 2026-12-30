import { act, fireEvent, render, waitFor } from "@testing-library/react";
import { type ReactElement, StrictMode } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";
import { afterAll, afterEach, beforeAll, expect, it, vi } from "vitest";
import { fakeEvents, tauriMocks } from "./test/tauri";

const entries: ReactElement[] = [];
const initial = { language: "zh", autostart: false, refresh_interval_min: 5, low_warn_enabled: true,
  widget_opacity: 1, deepseek_warn_threshold: 5, warn_threshold_pct: 20,
  background_image: "background.png", background_preset: null };

beforeAll(async () => {
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.stubGlobal("requestIdleCallback", () => 1);
  vi.doMock("react-dom/client", () => ({ createRoot: () => ({ render: (v: ReactElement) =>
    entries.push(v.type === StrictMode ? v.props.children : v) }) }));
  vi.doMock("@tauri-apps/api/app", () => ({ getVersion: async () => "1.14.0" }));
  await import("./panel");
  await import("./settings");
});
afterEach(() => { vi.restoreAllMocks(); });
afterAll(() => {
  vi.doUnmock("react-dom/client");
  vi.doUnmock("@tauri-apps/api/app");
  vi.unstubAllGlobals();
});

async function mount(index: number, settings: unknown = initial) {
  const bus = fakeEvents();
  tauriMocks().invoke.mockImplementation(async cmd => {
    if (cmd === "get_settings") return settings;
    if (cmd === "list_accounts") return [{ id: "demo", provider: "kimi", name: "demo" }];
    if (cmd === "get_panel_state") return { accounts: [], loading: false };
    if (cmd === "get_local_usage_preview" || cmd === "check_update") return {};
    throw new Error("Unprepared: " + cmd);
  });
  vi.mocked(convertFileSrc).mockImplementation(path => "http://kimibg.localhost/" + path);
  const view = render(entries[index]);
  await act(async () => {});
  const url = () => view.container.firstElementChild?.getAttribute("style") ?? "";
  const broadcast = (data: object) => act(async () => bus.emit("settings-changed", { ...initial, ...data }));
  return { ...view, bus, url, broadcast };
}

it.each([0, 1])("entry %i discards a replaced image, and unrelated updates do not recreate its URL", async index => {
  vi.spyOn(Date, "now").mockReturnValue(1_800_000_000_000);
  const view = await mount(index);
  await waitFor(() => expect(view.url()).toContain("kimibg.localhost"));
  const before = view.url();
  const calls = vi.mocked(convertFileSrc).mock.calls.length;
  for (let i = 0; i < 5; i++) await view.broadcast({ warn_threshold_pct: 21 + i });
  expect(view.url()).toBe(before);
  expect(convertFileSrc).toHaveBeenCalledTimes(calls);
  await view.broadcast({ background_replaced: true });
  expect(view.url()).toContain("kimibg.localhost");
  expect(view.url()).not.toBe(before);
  const first = view.url();
  await view.broadcast({ background_replaced: true });
  expect(view.url()).not.toBe(first);
  expect(convertFileSrc).toHaveBeenCalledTimes(calls + 2);
  await view.broadcast({ background_preset: "night" });
  await view.broadcast({ background_preset: "aurora" });
  expect(view.url()).not.toContain("kimibg.localhost");
  expect(convertFileSrc).toHaveBeenCalledTimes(calls + 2);
  await view.broadcast({ background_preset: null });
  expect(view.url()).toContain("kimibg.localhost");
  await view.broadcast({ background_image: null });
  expect(view.url()).not.toContain("kimibg.localhost");
  view.unmount();
  expect(view.bus.listenerCount("settings-changed")).toBe(0);
});

it("an out-of-order initial read cannot reinstall an image removed during setup", async () => {
  let release!: (data: typeof initial) => void;
  const deferred = new Promise<typeof initial>(resolve => { release = resolve; });
  const view = await mount(1, deferred);
  await view.broadcast({ background_image: null });
  await act(async () => release(initial));
  await waitFor(() => expect(view.container.querySelector(".settings-heading")).not.toBeNull());
  expect(view.url()).not.toContain("kimibg.localhost");
  expect(convertFileSrc).not.toHaveBeenCalled();
});

it.each(["background.png", "background.webp"])("the settings preview and CSS share a single resource for %s", async name => {
  const view = await mount(1, { ...initial, background_image: name });
  fireEvent.click(await view.findByText("通用设置"));
  const thumbnail = view.container.querySelector<HTMLImageElement>(".bg-swatch img")!;
  expect(thumbnail.src).toContain("kimibg.localhost");
  expect(view.url()).toContain(`url("${thumbnail.src}")`);
  const prior = thumbnail.src;
  await view.broadcast({ background_image: name, background_replaced: true });
  expect(thumbnail.src).not.toBe(prior);
  expect(view.url()).toContain(`url("${thumbnail.src}")`);
  await view.broadcast({ background_image: name, background_preset: "night" });
  expect(view.url()).not.toContain("kimibg");
  expect(thumbnail.isConnected).toBe(true);
  await view.broadcast({ background_image: null });
  expect(thumbnail.isConnected).toBe(false);
});
