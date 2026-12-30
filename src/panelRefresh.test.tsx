import { act, fireEvent, render, waitFor } from "@testing-library/react";
import { type ReactElement, StrictMode } from "react";
import { afterAll, afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { localScanFixture, panelStateFixture } from "./test/fixtures";
import { fakeEvents, tauriMocks } from "./test/tauri";
import type { AccountPanel, HistoryPoint, LocalUsageStats, PanelState } from "./types";

let entry: ReactElement;
beforeEach(() => {
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.stubGlobal("requestIdleCallback", () => 0);
});
afterEach(() => { vi.unstubAllGlobals(); });
beforeAll(async () => {
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.doMock("react-dom/client", () => ({ createRoot: () => ({
    render: (node: ReactElement) => { entry = node.type === StrictMode ? node.props.children : node; },
  }) }));
  await import("./panel");
});
afterAll(() => {
  vi.doUnmock("react-dom/client");
  vi.unstubAllGlobals();
});

function pending<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: string) => void;
  const promise = new Promise<T>((ok, fail) => { resolve = ok; reject = fail; });
  return { promise, resolve, reject };
}

const original = panelStateFixture.accounts[0];
const make = (id: string, credential = true): AccountPanel => ({
  ...original, credential, account: { ...original.account, id, name: "Name " + id },
});
const update = (revision: number, accounts: AccountPanel[], loading = false, usage_revision = revision) =>
  ({ revision, usage_revision, loading, accounts });
const stats = (today_tokens: number) => ({ ...localScanFixture.coverage_ok.active_today, today_tokens });
const history = (five_hour: number) => [120, 60].map((s) => ({ t: Math.floor(Date.now() / 1000) - s, five_hour }));

async function mount(n = 1, initial?: Promise<PanelState>) {
  const accounts = Array.from({ length: n }, (_, i) => make("k" + i));
  const manual = pending<PanelState>();
  const preview = pending<Record<string, LocalUsageStats>>();
  const events = fakeEvents();
  const invoke = tauriMocks().invoke;
  const responses: {
    usage: (id: string) => Promise<LocalUsageStats>;
    history: (id: string) => Promise<HistoryPoint[]>;
  } = {
    usage: async () => stats(450),
    history: async () => history(10),
  };
  invoke.mockImplementation(async (cmd, args) => {
    if (cmd === "get_panel_state") return initial ?? update(1, accounts.map((a) => make(a.account.id, false)));
    if (cmd === "refresh_now") return manual.promise;
    if (cmd === "get_local_usage_preview") return preview.promise;
    if (cmd === "get_local_usage") return responses.usage(String(args?.accountId));
    if (cmd === "get_usage_history") return responses.history(String(args?.accountId));
    if (cmd === "get_settings") return { language: "zh", refresh_interval_min: 3, minimal_mode: false };
    if (cmd === "check_update" || cmd === "set_panel_content_height") return {};
    throw Error("Unexpected command " + cmd);
  });
  const view = render(entry);
  const emit = async (s: PanelState) => { await act(async () => events.emit("quota-updated", s)); };
  const calls = (cmd: string) => invoke.mock.calls.filter(([name]) => name === cmd).map(([, args]) => args?.accountId);
  const read = () => [calls("get_usage_history"), calls("get_local_usage")];
  const button = () => Array.from(view.container.querySelectorAll<HTMLButtonElement>(".footer-actions button"))
    .find((b) => b.textContent?.includes("⟳"))!;
  const click = () => fireEvent.click(button());
  const totals = () => Array.from(view.container.querySelectorAll(".local-usage-card"), c => c.querySelector(".local-tokens")?.textContent);
  const clear = () => invoke.mockClear();
  if (!initial) {
    await waitFor(() => expect(view.container.querySelectorAll(".page")).toHaveLength(n + 1));
    expect(read()).toEqual([accounts.map(a => a.account.id), accounts.map(a => a.account.id)]);
    await emit(update(2, accounts));
    expect(totals()).toEqual(accounts.map(() => "450"));
    clear();
  }
  return { ...view, manual, preview, accounts, events, emit, read, calls, click, button, totals, responses, clear };
}

it.each(["broadcast first", "return first", "missing broadcast"])("ten accounts, one read per final result, %s", async (order) => {
  const p = await mount(10);
  p.click();
  const final = update(4, p.accounts);
  await p.emit(update(3, p.accounts.map((a,i) => i ? a : { ...a, error: "partial-refresh" }), true, 2));
  expect(p.container.textContent).toContain("partial-refresh");
  expect(p.read()).toEqual([[], []]);
  if (order === "broadcast first") await p.emit(final);
  await act(async () => p.manual.resolve(structuredClone(final)));
  if (order === "return first") await p.emit(final);
  const ids = p.accounts.map(a => a.account.id);
  expect(p.read()).toEqual([ids, ids]);
  expect(p.button().disabled).toBe(false);
  p.clear();
  await p.emit(update(5, p.accounts, false, 4));
  expect(p.read()).toEqual([[], []]);
  await p.emit(update(6, p.accounts));
  expect(p.read()).toEqual([ids, ids]);
});

it("a delayed manual reply cannot replace the newer poll, progress, account order or removal", async () => {
  const p = await mount(3);
  p.click();
  await p.emit(update(3, p.accounts));
  const reordered = [p.accounts[2], p.accounts[0]];
  await p.emit(update(4, reordered));
  await p.emit(update(5, reordered, true, 4));
  p.clear();
  await act(async () => p.manual.resolve(update(3, p.accounts)));
  await p.emit(update(3, p.accounts));
  expect(p.container.textContent).not.toContain("Name k1");
  expect(p.button().disabled).toBe(true);
  expect(p.read()).toEqual([[], []]);
  await p.emit(update(6, reordered));
  expect(p.read()).toEqual([["k2","k0"], ["k2","k0"]]);
  expect(p.button().disabled).toBe(false);
});

it("an independent scan and cleanup supersede stale local reads without rereading history", async () => {
  const p = await mount();
  const first = pending<LocalUsageStats>();
  const other = pending<LocalUsageStats>();
  p.responses.usage = () => first.promise;
  await p.emit(update(3, p.accounts));
  p.responses.usage = () => other.promise;
  await act(async () => p.events.emit("local-usage-updated"));
  p.responses.usage = async () => stats(45);
  await act(async () => p.events.emit("local-usage-updated", "history-cleared"));
  await act(async () => { first.resolve(stats(611)); other.resolve(stats(622)); });
  expect(p.read()).toEqual([["k0"], ["k0","k0","k0"]]);
  expect(p.totals()).toEqual(["45"]);
});

it("old requests, previews and a deleted account never reappear across a change of credentials", async () => {
  const p = await mount(2);
  const old = pending<LocalUsageStats>();
  const curve = pending<HistoryPoint[]>();
  p.responses.usage = () => old.promise;
  p.responses.history = () => curve.promise;
  await p.emit(update(3, p.accounts));
  const only = [{ ...p.accounts[0], account: { ...p.accounts[0].account, login_method: "api_key" as const } }];
  p.responses.usage = async () => stats(120);
  p.responses.history = async () => history(29);
  await p.emit(update(4, only));
  await act(async () => {
    old.resolve(stats(777));
    curve.resolve(history(96));
    p.preview.resolve({ k0: stats(778), k1: stats(779) });
  });
  expect(p.totals()).toEqual(["120"]);
  expect(p.container.textContent).not.toContain("Name k1");
  expect(p.container.querySelector(".trend-inspector")?.getAttribute("aria-valuetext")).toContain("29%");
  const wait = pending<LocalUsageStats>();
  p.responses.usage = () => wait.promise;
  await p.emit(update(5, [...only, p.accounts[1]]));
  expect(p.totals()[1]).toBeUndefined();
  await act(async () => wait.resolve(stats(32)));
  expect(p.totals()).toEqual(["32","32"]);
});

it("a failed account preserves its last successful values and a later round retries", async () => {
  const p = await mount(2);
  p.responses.usage = async (id) => { if (id === "k0") throw Error("offline"); return stats(232); };
  p.responses.history = async () => { throw Error("offline"); };
  await p.emit(update(3, p.accounts));
  expect(p.totals()).toEqual(["450","232"]);
  expect(p.container.querySelector(".trend-inspector")?.getAttribute("aria-valuetext")).toContain("10%");
  p.responses.usage = async () => stats(612);
  await p.emit(update(4, p.accounts));
  expect(p.totals()).toEqual(["612","612"]);
});

it("a late initial read cannot regress the active panel or trigger another automatic refresh", async () => {
  const first = pending<PanelState>();
  const p = await mount(1, first.promise);
  await p.emit(update(3,[make("new")]));
  await act(async () => first.resolve(update(1,[make("old")])));
  expect(p.container.textContent).toContain("Name new");
  expect(p.container.textContent).not.toContain("Name old");
  expect(p.read()).toEqual([["new"],["new"]]);
  expect(p.calls("refresh_now")).toEqual([]);
});

it("unmount invalidates a delayed return, its subscriptions and pending scan", async () => {
  const p = await mount();
  p.click();
  p.unmount();
  await act(async () => {
    p.manual.resolve(update(3, p.accounts));
    p.events.emit("quota-updated",update(4,p.accounts));
    p.events.emit("local-usage-updated");
  });
  expect(p.events.listenerCount("quota-updated")).toBe(0);
  expect(p.events.listenerCount("local-usage-updated")).toBe(0);
  expect(p.read()).toEqual([[], []]);
});

it("the next poll's progress carries a missed final without replaying its panel", async () => {
  const p = await mount();
  p.click();
  await p.emit(update(4, [{ ...p.accounts[0], error: "next-poll" }], true, 3));
  await act(async () => p.manual.resolve(update(3, p.accounts)));
  expect(p.container.textContent).toContain("next-poll");
  expect(p.button().disabled).toBe(true);
  expect(p.read()).toEqual([["k0"], ["k0"]]);
  await p.emit(update(5, p.accounts, true, 3));
  expect(p.read()).toEqual([["k0"], ["k0"]]);
  await p.emit(update(6, p.accounts));
  expect(p.read()).toEqual([["k0","k0"], ["k0","k0"]]);
});

it("theme and panel use one initial settings read without retaining it for a retry", async () => {
  const first = pending<PanelState>();
  const p = await mount(1, first.promise);
  expect(p.calls("get_settings")).toHaveLength(1);
  const { getSettings } = await import("./ipc");
  await getSettings();
  expect(p.calls("get_settings")).toHaveLength(2);
  await act(async () => first.resolve(update(1, [])));
});

it("a manual result can supply the first snapshot if startup and broadcast both fail", async () => {
  const error = vi.spyOn(console, "error").mockImplementation(() => {});
  const first = pending<PanelState>();
  const p = await mount(2, first.promise);
  await act(async () => first.reject("no startup reply"));
  expect(error).toHaveBeenCalledWith("get_panel_state failed:", "no startup reply");
  error.mockRestore();
  p.click();
  await act(async () => p.manual.resolve(update(2, p.accounts)));
  expect(p.read()).toEqual([["k0","k1"], ["k0","k1"]]);
  expect(p.totals()).toEqual(["450", "450"]);
  expect(p.calls("get_local_usage_preview")).toHaveLength(1);
  expect(p.calls("refresh_now")).toHaveLength(1);
});

it("a stamped startup refresh joins its pending first scan, then accepts independent completion", async () => {
  const first = pending<PanelState>();
  const scan = pending<LocalUsageStats>();
  const p = await mount(2, first.promise);
  p.responses.usage = id => id === "k1" ? scan.promise : Promise.resolve(stats(111));
  await act(async () => first.resolve(update(1, p.accounts, false, 0)));
  expect(p.calls("refresh_now")).toHaveLength(1);
  const final = update(3, p.accounts);
  await p.emit(final);
  await act(async () => p.manual.resolve(final));
  expect(p.calls("get_local_usage")).toEqual(["k0","k1","k0"]);
  p.responses.usage = async () => stats(222);
  await act(async () => p.events.emit("local-usage-updated"));
  await act(async () => scan.resolve(stats(123)));
  expect(p.totals()).toEqual(["222","222"]);
  expect(p.calls("get_local_usage")).toEqual(["k0","k1","k0","k0","k1"]);
});

it.each([false, true])("preheat finishes with a selected detail page and cancels outstanding work (unmount=%s)", async (early) => {
  const callbacks = new Map<number, () => void>();
  let handle = 0;
  const queue = (cb: () => void) => { callbacks.set(++handle, cb); return handle; };
  const cancel = (id: number) => callbacks.delete(id);
  vi.stubGlobal("matchMedia", (name: string) => ({ matches: name.includes("reduced-motion"), addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("requestIdleCallback", queue);
  vi.stubGlobal("cancelIdleCallback", cancel);
  vi.stubGlobal("requestAnimationFrame", queue);
  vi.stubGlobal("cancelAnimationFrame", cancel);
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  const p = await mount(3);
  try {
    expect(callbacks.size).toBeGreaterThan(0);
    if (early) {
      p.unmount();
      expect(callbacks.size).toBe(0);
      return;
    }
    fireEvent.click(p.container.querySelectorAll(".pager-dots button")[1]);
    const pages = [...p.container.querySelectorAll(".page")];
    expect(pages[1].classList.contains("active")).toBe(true);
    const warmed = new Set<number>();
    for (let i = 0; i < 25 && callbacks.size; i++) {
      const [id, cb] = callbacks.entries().next().value!;
      callbacks.delete(id);
      cb();
      pages.forEach((page, n) => { if (page.classList.contains("preheat")) warmed.add(n); });
    }
    expect(warmed).toEqual(new Set([2, 3]));
    expect(callbacks.size).toBe(0);
    expect(p.container.querySelector(".preheat")).toBeNull();
    expect(p.read()).toEqual([[], []]);
  } finally {
    p.unmount();
  }
});
