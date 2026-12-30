import { act, cleanup, render } from "@testing-library/react";
import type { ReactElement } from "react";
import { afterAll, afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { localScanFixture, panelStateFixture } from "./test/fixtures";
import { fakeEvents, tauriMocks } from "./test/tauri";

// Mount the actual StrictMode entry and exercise the IPC binding through
// the same mocked IPC layer as the original panel tests. No browser or HWND.
const event = "panel-visibility";
const marker = "data-panel-hidden";
const paused = () => document.documentElement.hasAttribute(marker);
const flush = () => act(async () => {});
let entry: ReactElement;
let style: HTMLStyleElement;

beforeAll(async () => {
  vi.doMock("react-dom/client", () => ({ createRoot: () => ({ render: (e: ReactElement) => { entry = e; } }) }));
  await import("./panel");
  // The repository's Vitest CSS plugin disables styles.css?raw imports.
  const fs = await vi.importActual<{ readFileSync(path: string, encoding: string): string }>("node:fs");
  style = document.createElement("style");
  style.textContent = fs.readFileSync("src/styles.css", "utf8");
  document.head.append(style);
});
afterAll(() => {
  style.remove();
  vi.doUnmock("react-dom/client");
});
beforeEach(() => {
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.stubGlobal("requestIdleCallback", () => 0);
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  document.documentElement.removeAttribute(marker);
});

function pending<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}

function setup(read: () => unknown) {
  const bus = fakeEvents();
  const { invoke } = tauriMocks();
  const accounts = ["a", "b"].map(id => ({
    ...panelStateFixture.accounts[0], credential: false,
    account: { ...panelStateFixture.accounts[0].account, id, name: id },
  }));
  const state = { loading: false, revision: 1, usage_revision: 1, accounts };
  invoke.mockImplementation(async (cmd) => {
    if (cmd === "plugin:window|is_visible") return read();
    if (cmd === "get_panel_state" || cmd === "refresh_now") return state;
    if (cmd === "get_settings") return { language: "zh", refresh_interval_min: 3, minimal_mode: false };
    if (cmd === "get_local_usage") return localScanFixture.coverage_ok.active_today;
    if (cmd === "get_usage_history") return [];
    return {};
  });
  return { ...bus, state, signal: () => act(async () => bus.emit(event)),
    calls: (name: string) => invoke.mock.calls.filter(([cmd]) => cmd === name) };
}

it("pauses exactly the three footer eye elements on a hidden cold start and resumes on show", async () => {
  let visible = false;
  const b = setup(() => visible);
  const { container, unmount } = render(entry);
  expect(tauriMocks().listen).toHaveBeenCalledWith(event, expect.any(Function), {
    target: { kind: "Window", label: "main" },
  });
  await flush();
  const eyes = Array.from(container.querySelectorAll(".footer .mascot :is(.tuanzi-eye,.tuanzi-eyes)"));
  const frozen = () => Array.from(container.querySelectorAll("*")).filter(
    el => getComputedStyle(el).animationPlayState === "paused");
  expect(eyes).toHaveLength(3);
  expect(frozen()).toEqual(eyes);
  expect(b.listenerCount(event)).toBe(1);
  expect(b.calls("plugin:window|is_visible")).toEqual([["plugin:window|is_visible", { label: "main" }]]);
  visible = true;
  await b.signal();
  expect(frozen()).toEqual([]);
  expect(container.querySelector(".footer .mascot .tuanzi-eyes")).toBe(eyes[0]);
  visible = false;
  await b.signal();
  expect(frozen()).toEqual(eyes);
  unmount();
  expect(b.listenerCount(event)).toBe(0);
  expect(paused()).toBe(false);
});

it("uses actual visibility for a visible reload, blur, repeated signals and 100 toggles", async () => {
  let visible = true;
  const b = setup(() => visible);
  const first = render(entry);
  await flush();
  window.dispatchEvent(new Event("blur"));
  expect(paused()).toBe(false);
  expect(b.listenerCount(event)).toBe(1);
  for (let i = 0; i < 100; i++) {
    visible = i % 2 !== 0;
    await act(async () => b.emit(event, !visible));
    expect(paused()).toBe(!visible);
  }
  visible = false;
  await b.signal();
  first.unmount();
  expect(paused()).toBe(false);
  visible = true;
  const second = render(entry);
  await flush();
  expect(paused()).toBe(false);
  expect(b.listenerCount(event)).toBe(1);
  second.unmount();
  expect(b.listenerCount(event)).toBe(0);
});

it("discards old reads after another transition, a focus event or unmount", async () => {
  const old = pending<boolean>(), focused = pending<boolean>(), disposed = pending<boolean>();
  const replies: unknown[] = [old.promise, true, false, focused.promise, disposed.promise];
  const b = setup(() => replies.shift());
  const view = render(entry);
  await flush();
  await b.signal();
  await act(async () => old.resolve(false));
  expect(paused()).toBe(false);
  await b.signal();
  expect(paused()).toBe(true);
  await b.signal();
  window.dispatchEvent(new Event("focus"));
  await act(async () => focused.resolve(false));
  expect(paused()).toBe(false);
  await b.signal();
  view.unmount();
  await act(async () => disposed.resolve(false));
  expect(paused()).toBe(false);
  expect(replies).toHaveLength(0);
});

it("restores motion on focus, malformed or failed queries without suspending other work", async () => {
  const values: unknown[] = [false, false, "denied", false, null];
  const b = setup(() => {
    const value = values.shift();
    if (value === "denied") throw Error("read denied");
    return value;
  });
  render(entry);
  await flush();
  expect(paused()).toBe(true);
  window.dispatchEvent(new Event("focus"));
  expect(paused()).toBe(false);
  for (const expected of [true, false, true, false]) {
    await b.signal();
    expect(paused()).toBe(expected);
  }
});

it("registers before sampling and releases even a listener that arrives after unmount", async () => {
  const gate = pending<void>();
  const off = vi.fn();
  const b = setup(() => false);
  const { listen } = tauriMocks();
  const normal = listen.getMockImplementation()!;
  listen.mockImplementation(async (name, fn) => {
    if (name !== event) return normal(name, fn);
    await gate.promise;
    return off;
  });
  const view = render(entry);
  await flush();
  expect(b.calls("plugin:window|is_visible")).toHaveLength(0);
  view.unmount();
  await act(async () => gate.resolve());
  expect(off).toHaveBeenCalledTimes(2);
  expect(b.calls("plugin:window|is_visible")).toHaveLength(0);
  expect(paused()).toBe(false);
});

it("preserves the first hidden preheat, partial refresh, spinner and final read counts", async () => {
  const idle: (() => void)[] = [], frames: (() => void)[] = [];
  vi.stubGlobal("requestIdleCallback", (cb: () => void) => idle.push(cb));
  vi.stubGlobal("requestAnimationFrame", (cb: () => void) => frames.push(cb));
  const b = setup(() => false);
  const { container } = render(entry);
  await flush();
  for (const page of [1, 2]) {
    expect(idle).toHaveLength(1);
    idle.shift()!();
    const account = container.querySelectorAll(".page")[page];
    expect(account.classList.contains("preheat")).toBe(true);
    frames.splice(0).forEach(fn => fn());
    expect(account.classList.contains("preheat")).toBe(false);
  }
  expect(idle).toHaveLength(0);
  expect(b.calls("get_usage_history")).toHaveLength(2);
  await act(async () => b.emit("quota-updated", { ...b.state, loading: true, revision: 2 }));
  const spinner = container.querySelector(".footer .spin")!;
  expect(spinner).not.toBeNull();
  expect(getComputedStyle(spinner).animationPlayState).not.toBe("paused");
  expect(b.calls("get_usage_history")).toHaveLength(2);
  await act(async () => b.emit("quota-updated", { ...b.state, revision: 3, usage_revision: 3 }));
  expect(container.querySelector(".footer .spin")).toBeNull();
  expect(b.calls("get_usage_history")).toHaveLength(4);
  expect(b.calls("get_local_usage")).toHaveLength(4);
  expect(b.calls("plugin:window|is_visible")).toHaveLength(1);
  expect(paused()).toBe(true);
});

it("keeps the visibility IPC compatible with the installed Tauri window API", async () => {
  const invoke = vi.fn<(...args: unknown[]) => Promise<boolean>>(async () => false);
  vi.stubGlobal("__TAURI_INTERNALS__", { metadata: { currentWindow: { label: "main" } }, invoke });
  const { getCurrentWindow } = await import("@tauri-apps/api/window");
  expect(await getCurrentWindow().isVisible()).toBe(false);
  expect(invoke).toHaveBeenCalledExactlyOnceWith("plugin:window|is_visible", { label: "main" }, undefined);
});
