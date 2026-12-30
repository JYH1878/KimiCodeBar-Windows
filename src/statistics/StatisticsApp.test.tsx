import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "../i18n";
import fixtureJson from "../__fixtures__/statistics.json";
import { fakeEvents, tauriMocks } from "../test/tauri";
import type { StatisticsFilter, StatisticsOverview } from "../types";
import { StatisticsApp } from "./StatisticsApp";
import { initialFilter } from "./display";

const media = vi.hoisted(() => {
  const query = { matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() };
  vi.stubGlobal("matchMedia", () => query);
  return query;
});

const data = JSON.parse(JSON.stringify(fixtureJson)) as {
  overview: StatisticsOverview; selected: StatisticsOverview; empty: StatisticsOverview; filter: StatisticsFilter;
};

const invoke = tauriMocks().invoke;
const settings = { language: "zh", theme: "light" };
const account = { id: "fixture-owner", name: "Sample", provider: "kimi" };
const route = (extra: Record<string, (args: Record<string, unknown>) => unknown> = {}) => {
  const handlers: typeof extra = {
    get_settings: () => settings,
    list_accounts: () => [account],
    statistics_overview: () => data.overview,
    statistics_policy: () => ({ days: null, today: "2027-01-15" }),
    statistics_preview_cleanup: () => ({ calls: 2, tokens: 40, accounts: 1, token: "preview-token" }),
    statistics_apply_cleanup: () => 2,
    statistics_set_policy: ({ days }) => ({ days, today: "2027-01-15" }),
    ...extra,
  };
  invoke.mockImplementation(async (cmd, args) => {
    if (!handlers[cmd]) throw new Error("Unexpected IPC " + cmd);
    return JSON.parse(JSON.stringify(await handlers[cmd](args ?? {})));
  });
  return fakeEvents();
};
const calls = (cmd: string) => invoke.mock.calls.filter(([name]) => name === cmd).map(([, args]) => args);
const button = (name: string | RegExp) => screen.getByRole("button", { name });
const click = (name: string | RegExp) => fireEvent.click(button(name));
const choose = (label: string, value: string) => fireEvent.change(screen.getByRole("combobox", { name: label }), { target: { value } });
const table = () => screen.findByRole("table");
const ready = async () => { const result = render(<StatisticsApp />); await table(); return result; };
const text = (selector: string) => document.querySelector(selector)?.textContent;

beforeEach(async () => { await i18n.changeLanguage("zh"); });
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("statistics window", () => {
  it("loads only the initial report and renders the backend totals, same-name projects and cache rules", async () => {
    route();
    render(<StatisticsApp />);
    expect(screen.getByRole("status").textContent).toContain("本地账本");
    await table();
    expect(calls("statistics_overview")).toEqual([{ filter: initialFilter }]);
    expect(calls("statistics_policy")).toHaveLength(0);
    expect(text(".big-number")).toBe("120");
    expect(text(".counter-grid")).toContain("5 / 6 次有记录");
    expect(screen.getAllByRole("row")).toHaveLength(7);
    const projects = within(screen.getByRole("combobox", { name: "项目" }));
    expect(projects.getAllByRole("option", { name: /^demo ·/ })).toHaveLength(2);
    expect(screen.getAllByText("已含缓存")).toHaveLength(2);
    click("统计口径");
    expect(screen.getByText(/输入已含缓存读取/)).toBeTruthy();
    expect(screen.getByText(/数据库、rollout 和 SDK/)).toBeTruthy();
    expect(document.documentElement.dataset.theme).toBe("light");
  });

  it("combines five real controls, uses the returned snapshot in both exports and resets", async () => {
    route({
      statistics_overview: ({ filter }) => (filter as StatisticsFilter).source ? data.selected : data.overview,
      statistics_export: ({ format }) => ({ calls: 2, file: "local." + format }),
    });
    await ready();
    const fields = [["项目", "project"], ["Agent", "agent"], ["模型", "model"], ["账号", "account"], ["数据源", "source"]] as const;
    const expected = { ...initialFilter };
    for (const [label, key] of fields) {
      const value = data.filter[key]!;
      choose(label, value);
      Object.assign(expected, { [key]: value });
      await table();
      expect(calls("statistics_overview").slice(-1)).toEqual([{ filter: expected }]);
    }
    expect(text(".big-number")).toBe("40");
    expect(screen.getAllByRole("row")).toHaveLength(3);
    for (const format of ["csv", "json"]) {
      click("导出 " + format.toUpperCase());
      await screen.findByText(new RegExp("local\\." + format));
      expect(calls("statistics_export").slice(-1)).toEqual([{ filter: data.filter, snapshot: data.selected.snapshot, format }]);
    }
    click("重置筛选");
    await table();
    expect(calls("statistics_overview").slice(-1)).toEqual([{ filter: initialFilter }]);
    expect(text(".big-number")).toBe("120");
  });

  it("drills down from both ranks and a day, and returns to the full period", async () => {
    route();
    await ready();
    click(/^按项目筛选 demo · 521b/);
    await table();
    click("按模型筛选 kimi-code/k3");
    await table();
    const trend = within(screen.getByRole("group", { name: "每日趋势" }));
    const day = trend.getByRole("button", { name: /^2027-01-13/ });
    fireEvent.keyDown(day, { key: "ArrowRight" });
    expect(text(".inspect-day")).toContain("2027-01-14");
    fireEvent.click(day);
    await table();
    expect(calls("statistics_overview").slice(-1)[0]).toEqual({
      filter: { ...initialFilter, project: data.filter.project, model: data.filter.model, day: "2027-01-13" },
    });
    click(/仅看 2027-01-13/);
    await table();
    expect(calls("statistics_overview").slice(-1)[0]?.filter).toMatchObject({ day: null, model: data.filter.model });
    fireEvent.click(within(screen.getByRole("group", { name: "使用热力图" })).getAllByRole("button")[6]);
    await table();
    expect(calls("statistics_overview").slice(-1)[0]?.filter).toMatchObject({ day: "2027-01-15" });
  });

  it("discards delayed results after switching between all periods and retries errors", async () => {
    let resolve!: (data: StatisticsOverview) => void;
    let attempts = 0;
    const slow = new Promise<StatisticsOverview>((done) => { resolve = done; });
    route({ statistics_overview: ({ filter }) => {
      const days = (filter as StatisticsFilter).days;
      if (days === 30) return slow;
      if (days === 90 && attempts++ === 0) throw "unavailable";
      return days === 90 ? data.selected : data.overview;
    } });
    await ready();
    click("今日");
    await table();
    click("近 30 天");
    await waitFor(() => expect(calls("statistics_overview")).toHaveLength(3));
    click("近 90 天");
    await screen.findByRole("alert");
    click("重试");
    await table();
    await act(async () => { resolve(data.overview); });
    expect(text(".big-number")).toBe("40");
    expect(calls("statistics_overview").map((args) => (args?.filter as StatisticsFilter).days)).toEqual([7, 1, 30, 90, 90]);
    expect(screen.getByRole("button", { name: "近 90 天" }).getAttribute("aria-pressed")).toBe("true");
  });

  it("separates missing, partial and confirmed zero in both charts and comparisons", async () => {
    const report = structuredClone(data.empty);
    Object.assign(report.days[1], { coverage: "zero", tokens: 0 });
    Object.assign(report.previous, { coverage: "zero", tokens: 0, covered_days: 7 });
    route({ statistics_overview: () => report });
    render(<StatisticsApp />);
    await screen.findByText("当前条件下没有调用明细");
    expect(text(".big-number")).toBe("—");
    expect(text(".summary-main")).toContain("0 确认零消耗");
    expect(screen.getByText(/覆盖不足/)).toBeTruthy();
    for (const chart of ["每日趋势", "使用热力图"]) {
      const buttons = within(screen.getByRole("group", { name: chart })).getAllByRole("button");
      expect(buttons[0].getAttribute("aria-label")).toContain("未知，未记录");
      expect(buttons[1].getAttribute("aria-label")).toContain("0 Token，确认零消耗");
      expect(buttons[6].getAttribute("aria-label")).toContain("覆盖不完整");
    }
  });

  it("paginates without repeating the overview and offers a refresh on a stale export", async () => {
    const report = structuredClone(data.overview);
    report.page = { calls: data.overview.page.calls.slice(0, 3), more: true, offset: 0 };
    route({
      statistics_overview: () => report,
      statistics_page: ({ offset }) => offset === 0 ? report.page : { calls: data.overview.page.calls.slice(3), more: false, offset },
      statistics_export: () => { throw "stale"; },
    });
    await ready();
    click("下一页");
    await screen.findByText("第 4–6 条，共 6 条");
    expect(calls("statistics_page")[0]).toEqual({ offset: 3, filter: initialFilter, snapshot: report.snapshot });
    expect(button("下一页").hasAttribute("disabled")).toBe(true);
    click("上一页");
    await screen.findByText("第 1–3 条，共 6 条");
    expect(calls("statistics_overview")).toHaveLength(1);
    click("导出 CSV");
    const failure = await screen.findByRole("alert");
    expect(failure.textContent).toContain("账本或日期已变化");
    fireEvent.click(within(failure).getByRole("button"));
    await table();
    expect(calls("statistics_overview")).toHaveLength(2);
  });

  it("switches languages and releases subscriptions, the media listener and midnight timer on close", async () => {
    const events = route();
    const view = await ready();
    expect(events.listenerCount("settings-changed")).toBe(2);
    expect(events.listenerCount("local-usage-updated")).toBe(1);
    await act(async () => events.emit("settings-changed", { language: "en", theme: "dark" }));
    await screen.findByText("Usage statistics");
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(document.documentElement.lang).toBe("en");
    await act(async () => events.emit("local-usage-updated"));
    await table();
    expect(calls("statistics_overview")).toHaveLength(2);
    view.unmount();
    expect(events.listenerCount("settings-changed")).toBe(0);
    expect(events.listenerCount("local-usage-updated")).toBe(0);
    expect(media.removeEventListener.mock.calls[0]).toEqual(media.addEventListener.mock.calls[0]);
    vi.useFakeTimers();
    const before = vi.getTimerCount();
    const second = render(<StatisticsApp />);
    await act(async () => { await Promise.resolve(); });
    expect(vi.getTimerCount()).toBeGreaterThan(before);
    second.unmount();
    expect(vi.getTimerCount()).toBe(before);
    const n = calls("statistics_overview").length;
    events.emit("local-usage-updated");
    vi.advanceTimersByTime(26 * 3600_000);
    expect(calls("statistics_overview")).toHaveLength(n);
  });
});

describe("history safety", () => {
  async function openHistory() {
    await ready();
    click("历史管理");
    await screen.findByRole("combobox", { name: "自动保留周期" });
  }
  function scopeForm() {
    const manager = within(screen.getByRole("region", { name: "历史管理" }));
    fireEvent.change(manager.getByRole("combobox", { name: "账号" }), { target: { value: "fixture-owner" } });
    fireEvent.change(manager.getByLabelText("截止日（含）"), { target: { value: "2027-01-12" } });
    return manager;
  }

  it("does not enable automatic cleanup until explicitly saved", async () => {
    route();
    await openHistory();
    expect(calls("statistics_set_policy")).toHaveLength(0);
    choose("自动保留周期", "30");
    expect(calls("statistics_set_policy")).toHaveLength(0);
    click("启用自动清理");
    await screen.findByText("保留策略已保存。");
    choose("自动保留周期", "");
    click("改为永久保留");
    await waitFor(() => expect(calls("statistics_set_policy")).toEqual([{ days: 30 }, { days: null }]));
  });

  it("requires a scope, a preview and a second confirmation, and cancel does not delete", async () => {
    route();
    await openHistory();
    expect(button("预览清理范围").hasAttribute("disabled")).toBe(true);
    const manager = scopeForm();
    click("预览清理范围");
    await screen.findByText(/涉及 1 个账号分组/);
    expect(button("确认清理").hasAttribute("disabled")).toBe(true);
    click("取消");
    expect(calls("statistics_apply_cleanup")).toHaveLength(0);
    click("预览清理范围");
    await screen.findByRole("checkbox");
    fireEvent.change(manager.getByLabelText("起始日（可留空）"), { target: { value: "2027-01-10" } });
    expect(screen.queryByRole("checkbox")).toBeNull();
    expect(calls("statistics_apply_cleanup")).toHaveLength(0);
    click("预览清理范围");
    fireEvent.click(await screen.findByRole("checkbox"));
    click("确认清理");
    await screen.findByText("已清理 2 次调用。");
    const scope = { from: "2027-01-10", through: "2027-01-12", account: "fixture-owner", all_accounts: false };
    expect(calls("statistics_apply_cleanup")).toEqual([{ scope, token: "preview-token" }]);
    expect(calls("statistics_overview")).toHaveLength(2);
  });

  it("invalidates stale deletion authorizations and rejects reversed dates", async () => {
    route({ statistics_apply_cleanup: () => { throw "stale"; } });
    await openHistory();
    const manager = scopeForm();
    fireEvent.change(manager.getByLabelText("起始日（可留空）"), { target: { value: "2027-01-13" } });
    expect(button("预览清理范围").hasAttribute("disabled")).toBe(true);
    fireEvent.change(manager.getByLabelText("起始日（可留空）"), { target: { value: "" } });
    click("预览清理范围");
    fireEvent.click(await screen.findByRole("checkbox"));
    click("确认清理");
    expect((await screen.findByRole("alert")).textContent).toContain("重新预览");
    expect(screen.queryByRole("checkbox")).toBeNull();
    expect(calls("statistics_apply_cleanup")).toHaveLength(1);
  });
});

it("a renamed owner updates labels without re-reading usage, removal drops stale rows", async () => {
  let deleted = false;
  const events = route({ statistics_overview: () => deleted ? data.empty : data.overview });
  const view = await ready();
  expect(text(".call-card")).toContain("Sample");
  await act(async () => events.emit("quota-updated", {
    loading: false, accounts: [{ account: { ...account, name: "New name" } }],
  }));
  expect(text(".call-card")).toContain("New name");
  expect(calls("statistics_overview")).toHaveLength(1);
  deleted = true;
  await act(async () => events.emit("quota-updated", { loading: false, accounts: [] }));
  await screen.findByText("当前条件下没有调用明细");
  expect(screen.queryByRole("table")).toBeNull();
  expect(calls("statistics_overview")).toHaveLength(2);
  view.unmount();
  expect(events.listenerCount("quota-updated")).toBe(0);
});

it("refreshes at local midnight without retaining an expired one-day drilldown", async () => {
  route();
  vi.useFakeTimers();
  vi.setSystemTime(new Date(2027, 0, 15, 23, 59, 59, 800));
  const view = render(<StatisticsApp />);
  await act(async () => { await Promise.resolve(); });
  await act(async () => { click("今日"); });
  const trend = within(screen.getByRole("group", { name: "每日趋势" }));
  await act(async () => { fireEvent.click(trend.getAllByRole("button")[6]); });
  expect(calls("statistics_overview").slice(-1)[0]?.filter).toMatchObject({ days: 1, day: "2027-01-15" });
  await act(async () => { await vi.advanceTimersByTimeAsync(400); });
  expect(calls("statistics_overview").slice(-1)[0]?.filter).toMatchObject({ days: 1, day: null });
  view.unmount();
});

it("uses the bounded choices endpoint and supports an initially unloaded project", async () => {
  const report = structuredClone(data.overview);
  report.facets.project.more = true;
  route({
    statistics_overview: () => report,
    statistics_choices: () => ({ more: false, entries: [{ value: "more-project", name: "More", calls: 1, tokens: 10 }] }),
  });
  await ready();
  click("载入更多");
  await screen.findByRole("option", { name: /More ·/ });
  expect(calls("statistics_choices")).toEqual([{
    filter: initialFilter, dimension: "project", offset: 3, snapshot: report.snapshot,
  }]);
  choose("项目", "more-project");
  await table();
  expect(calls("statistics_overview").slice(-1)[0]?.filter).toMatchObject({ project: "more-project" });
});

it("retries a failed export without changing its format, snapshot or filter", async () => {
  let attempts = 0;
  route({ statistics_export: () => {
    if (attempts++ === 0) throw "export_failed";
    return { file: "saved.json", calls: 6 };
  } });
  await ready();
  click("导出 JSON");
  expect((await screen.findByRole("alert")).textContent).toContain("导出失败");
  click("重试");
  await screen.findByText(/saved\.json/);
  const exports = calls("statistics_export");
  expect(exports).toHaveLength(2);
  expect(exports[1]).toEqual(exports[0]);
  expect(exports[1]).toMatchObject({ format: "json", snapshot: data.overview.snapshot });
});

it("distinguishes identically named owners in filters and the destructive preview", async () => {
  route({ list_accounts: () => [account, { ...account, id: "fixture-other" }] });
  await ready();
  click("历史管理");
  await screen.findByRole("combobox", { name: "自动保留周期" });
  const manager = within(screen.getByRole("region", { name: "历史管理" }));
  const owners = manager.getByRole("combobox", { name: "账号" });
  const names = within(owners).getAllByRole("option", { name: /^Sample · fixture-/ });
  expect(names).toHaveLength(2);
  expect(names[0].textContent).not.toEqual(names[1].textContent);
  fireEvent.change(owners, { target: { value: "fixture-other" } });
  fireEvent.change(manager.getByLabelText("截止日（含）"), { target: { value: "2027-01-10" } });
  click("预览清理范围");
  const preview = await screen.findByRole("group", { name: "核对清理范围" });
  expect(preview.textContent).toContain(names[1].textContent);
  expect(calls("statistics_preview_cleanup")[0]?.scope).toMatchObject({ all_accounts: false, account: "fixture-other" });
});

it("handles a 90-day calendar with keyboard access to the first and final dates", async () => {
  const long = structuredClone(data.overview);
  long.days = Array.from({ length: 90 }, (_, i) => ({
    ...data.overview.days[0], day: new Date(Date.UTC(2026, 9, 18 + i)).toISOString().slice(0, 10),
  }));
  long.current.from = long.days[0].day;
  long.current.through = long.days[89].day;
  long.snapshot.key = "long-period";
  route({ statistics_overview: ({ filter }) => (filter as StatisticsFilter).days === 90 ? long : data.overview });
  await ready();
  click("近 90 天");
  await table();
  const heat = within(screen.getByRole("group", { name: "使用热力图" })).getAllByRole("button");
  expect(heat).toHaveLength(90);
  expect(document.querySelectorAll(".week-starts span").length).toBeGreaterThanOrEqual(13);
  fireEvent.keyDown(heat[89], { key: "Home" });
  expect(text(".inspect-day")).toContain(long.days[0].day);
  fireEvent.keyDown(heat[0], { key: "ArrowDown" });
  expect(text(".inspect-day")).toContain(long.days[7].day);
  fireEvent.keyDown(heat[7], { key: "End" });
  expect(text(".inspect-day")).toContain(long.days[89].day);
});
