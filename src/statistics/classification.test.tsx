import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import fixture from "../__fixtures__/statistics.json";
import i18n from "../i18n";
import { fakeEvents, routeInvoke } from "../test/tauri";
import type { StatisticsOverview } from "../types";
import { StatisticsApp } from "./StatisticsApp";

vi.hoisted(() => {
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
});

const entry = (value: string, name: string | null = null) => ({ value, name, calls: 1, tokens: 20 });
const project = (suffix: string) => "a".repeat(63) + suffix;
const report = () => structuredClone(fixture.overview) as StatisticsOverview;
const options = (label: string) => within(screen.getByRole("combobox", { name: label })).getAllByRole("option");
const labels = (label: string) => options(label).map((o) => o.textContent);
const lastFilter = (calls: [string, Record<string, unknown>?][]) =>
  calls.filter(([command]) => command === "statistics_overview").slice(-1)[0]?.[1]?.filter;

async function mount(data: StatisticsOverview, language = "zh") {
  const { invoke } = routeInvoke({
    get_settings: () => ({ language, theme: "light" }),
    list_accounts: () => [{ id: "fixture-owner", name: "未归属", provider: "kimi" }],
    statistics_overview: () => data,
    statistics_choices: () => ({ entries: [entry(project("2"), "demo")], more: false }),
    statistics_policy: () => ({ days: null, today: "2027-01-15" }),
    statistics_export: () => { throw new Error("private/legacy-model"); },
  });
  fakeEvents();
  render(<StatisticsApp />);
  await screen.findByRole("table");
  return invoke;
}

beforeEach(async () => { await i18n.changeLanguage("zh"); });

it("keeps a Kimi secondary role separate from an unknown model in options, ranks and calls", async () => {
  const data = report();
  data.facets.model.entries = [entry("unknown"), entry("__secondary__")];
  data.page.calls[0].model = "__secondary__";
  const invoke = await mount(data);
  const names = labels("模型");
  expect(names.filter((s) => s === "未知")).toHaveLength(1);
  expect(names[2]).toContain("副模型");
  const button = within(screen.getByRole("table")).getByRole("button", { name: /副模型/ });
  expect(button.textContent).toEqual(names[2]);
  fireEvent.click(screen.getByRole("button", { name: /^按模型筛选 .*副模型/ }));
  await screen.findByRole("table");
  expect(lastFilter(invoke.mock.calls)).toMatchObject({ model: "__secondary__" });
  fireEvent.click(screen.getByRole("button", { name: "按模型筛选 未知" }));
  await screen.findByRole("table");
  expect(lastFilter(invoke.mock.calls)).toMatchObject({ model: "unknown" });
});

it("keeps legal model names Unknown and All distinct from localized controls", async () => {
  await i18n.changeLanguage("en");
  const data = report();
  data.facets.model.entries = ["unknown", "Unknown", "All", "vendor/Unknown"].map((value) => entry(value));
  const invoke = await mount(data, "en");
  const names = labels("Model");
  expect(new Set(names).size).toBe(5);
  expect(names[4]).toBe("vendor/Unknown");
  fireEvent.change(screen.getByRole("combobox", { name: "Model" }), { target: { value: "Unknown" } });
  await screen.findByRole("table");
  expect(lastFilter(invoke.mock.calls)).toMatchObject({ model: "Unknown" });
});

it("disambiguates same-named projects on later option pages without changing their keys", async () => {
  const data = report();
  data.facets.project = { entries: [entry(project("1"), "demo")], more: true };
  data.page.calls[0].project = project("1");
  data.page.calls[0].project_name = "demo";
  const invoke = await mount(data);
  fireEvent.click(screen.getByRole("button", { name: "载入更多" }));
  await waitFor(() => expect(options("项目")).toHaveLength(3));
  const names = labels("项目");
  expect(names[1]).not.toBe(names[2]);
  expect(names[2]).toContain("demo");
  expect(document.querySelector(".rank-card button")?.getAttribute("title")).toBe(names[1]);
  expect(document.querySelector(".call-card td button")?.textContent).toBe(names[1]);
  fireEvent.change(screen.getByRole("combobox", { name: "项目" }), { target: { value: project("2") } });
  await screen.findByRole("table");
  expect(lastFilter(invoke.mock.calls)).toMatchObject({ project: project("2") });
});

it("shows a distinguishing part of a masked account even if it is the only one", async () => {
  const data = report();
  const id = "account:0123abcd" + "f".repeat(56);
  data.facets.account.entries = [entry(id)];
  const invoke = await mount(data);
  expect(labels("账号")[1]).toContain("0123abcd");
  fireEvent.change(screen.getByRole("combobox", { name: "账号" }), { target: { value: id } });
  await screen.findByRole("table");
  expect(lastFilter(invoke.mock.calls)).toMatchObject({ account: id });
});

it("preserves a literal agent name that resembles a translated role or generated alias", async () => {
  await i18n.changeLanguage("en");
  const data = report();
  data.facets.agent.entries = ["unknown", "Unknown", "agent-Unknown", "Subagent", "subagent"].map((id) => entry(id));
  await mount(data, "en");
  expect(new Set(labels("Agent")).size).toBe(6);
});

it("distinguishes colliding project and agent prefixes in the ranked and detail controls", async () => {
  const data = report();
  data.facets.project.entries = ["1", "2"].map((s) => entry(project(s), "demo"));
  data.facets.agent.entries = ["1", "2"].map((s) => entry("agent-aaaaaaaa0000000" + s));
  for (const i of [0, 1]) {
    data.page.calls[i].project = data.facets.project.entries[i].value;
    data.page.calls[i].project_name = "demo";
    data.page.calls[i].agent = data.facets.agent.entries[i].value;
  }
  await mount(data);
  const projects = labels("项目").slice(1);
  const agents = labels("Agent").slice(1);
  expect(new Set(projects).size).toBe(2);
  expect(new Set(agents).size).toBe(2);
  const rows = within(screen.getByRole("table")).getAllByRole("row").slice(1, 3);
  for (const i of [0, 1]) {
    const buttons = within(rows[i]).getAllByRole("button");
    expect(buttons[0].textContent).toBe(projects[i]);
    expect(buttons[1].textContent).toBe(agents[i]);
    expect(screen.getByRole("button", { name: "按项目筛选 " + projects[i] })).toBeTruthy();
  }
});

it("keeps a named owner distinct from the unassigned cleanup scope", async () => {
  const data = report();
  data.facets.account.entries = [entry("fixture-owner"), entry("unassigned")];
  await mount(data);
  await waitFor(() => expect(labels("账号")[1]).toContain("未归属"));
  expect(new Set(labels("账号")).size).toBe(3);
  fireEvent.click(screen.getByRole("button", { name: "历史管理" }));
  await screen.findByRole("combobox", { name: "自动保留周期" });
  const manager = within(screen.getByRole("region", { name: "历史管理" }));
  const choices = within(manager.getByRole("combobox", { name: "账号" })).getAllByRole("option");
  expect(choices[1].textContent).not.toBe(choices[2].textContent);
});

it("never echoes an unexpected data-bearing backend error", async () => {
  await mount(report());
  fireEvent.click(screen.getByRole("button", { name: "导出 CSV" }));
  const message = await screen.findByRole("alert");
  expect(message.textContent).toContain("导出失败");
  expect(document.body.textContent).not.toContain("private/legacy-model");
});
