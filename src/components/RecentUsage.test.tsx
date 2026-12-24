import { fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import i18n from "../i18n";
import { routeInvoke, tauriMocks } from "../test/tauri";
import { pageDesiredHeight } from "../panelHeight";
import { RecentUsage } from "./RecentUsage";

it("shows the same today total by account and tool without configured accounts", async () => {
  await i18n.changeLanguage("en");
  routeInvoke({ get_recent_usage: () => ({ measured: true, rows: [
    { source: "zcode", account: "unassigned", model: "glm-5", today: 100, yesterday: 20, week: 300 },
    { source: "kimi", account: "unassigned", model: "kimi-for-coding", today: 450, yesterday: 50, week: 900 },
  ] }) });
  const props = { accounts: [], day: "Sat Dec 19 2026", onOpen: () => {} };
  const { rerender } = render(<RecentUsage mode="tools" {...props} />);
  expect(await screen.findByText("Today · 550 tokens")).toBeTruthy();
  expect(pageDesiredHeight(document.body)).not.toBeNull();
  expect(screen.getAllByRole("button").map(({ textContent }) => textContent)).toEqual(["Kimi Code", "ZCode"]);
  fireEvent.click(screen.getByRole("button", { name: "Kimi Code" }));
  expect(screen.getByText("K2.8 Preview")).toBeTruthy();
  expect(screen.getByText("Unassigned")).toBeTruthy();
  rerender(<RecentUsage mode="burn" {...props} />);
  expect(screen.getByText("Today · 550 tokens")).toBeTruthy();
  expect(screen.getByText("Unassigned")).toBeTruthy();
  expect(tauriMocks().invoke).toHaveBeenCalledTimes(1);
});

it("clears the previous day's totals while loading after midnight", async () => {
  await i18n.changeLanguage("en");
  routeInvoke({ get_recent_usage: () => ({ measured: true, rows: [
    { source: "zcode", account: "unassigned", model: "glm-5", today: 50, yesterday: 0, week: 50 },
  ] }) });
  const props = { mode: "tools" as const, accounts: [], onOpen: () => {} };
  const { rerender } = render(<RecentUsage {...props} day="Sat Dec 19 2026" />);
  expect(await screen.findByText("Today · 50 tokens")).toBeTruthy();

  routeInvoke({ get_recent_usage: () => ({ measured: false, rows: [
    { source: "zcode", account: "unassigned", model: "glm-5", today: 0, yesterday: 50, week: 50 },
  ] }) });
  rerender(<RecentUsage {...props} day="Sun Dec 20 2026" />);
  expect(screen.queryByText("Today · 50 tokens")).toBeNull();
  expect(pageDesiredHeight(document.body)).toBeNull();
  expect(await screen.findByText("Today · — tokens")).toBeTruthy();
});

it("marks only the transient read as pending for panel measurement", async () => {
  routeInvoke({ get_recent_usage: () => ({ measured: true, rows: [] }) });
  const { container } = render(<RecentUsage mode="burn" accounts={[]} day="2026-12-20" onOpen={() => {}} />);
  expect(container.querySelector('[aria-busy="true"]')).not.toBeNull();
  expect(pageDesiredHeight(container)).toBeNull();
  await screen.findByText(i18n.t("overview.noUsage"));
  expect(pageDesiredHeight(container)).not.toBeNull();
  expect(container.querySelector('[aria-busy="true"]')).toBeNull();
});

it("waits for the loaded rows before measuring the target height", async () => {
  let resolveRead!: (value: unknown) => void;
  tauriMocks().invoke.mockImplementationOnce(() => new Promise((resolve) => { resolveRead = resolve; }));
  const { container } = render(<RecentUsage mode="tools" accounts={[]} day="2026-12-20" onOpen={() => {}} />);
  const rect = vi.spyOn(container, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 336, 65));
  expect(pageDesiredHeight(container)).toBeNull();
  expect(rect).not.toHaveBeenCalled();
  resolveRead({ measured: true, rows: [
    { source: "zcode", account: "unassigned", model: "glm-5", today: 50, yesterday: 10, week: 80 },
  ] });
  await screen.findByRole("button", { name: "ZCode" });
  rect.mockReturnValue(new DOMRect(0, 0, 336, 410.4));
  expect(pageDesiredHeight(container)).toBe(452);
});
