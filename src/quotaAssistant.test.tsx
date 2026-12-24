import { useState } from "react";
import { defaultQuotaPreferences, QuotaSettings } from "./components/QuotaSettings";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeAll, expect, it, vi } from "vitest";
import i18n from "./i18n";
import type { AccountPanel, QuotaPreferences } from "./types";
import { validEstimates } from "./quotaAdvice";
import { QuotaOverview } from "./components/QuotaAssistant";

const now = 1700000000;

function account(id: string, left: number, fetched = now): AccountPanel {
  return {
    account: { id, name: id, provider: "kimi", login_method: "api_key" },
    credential: true, fetched_at: fetched, error: null, low_warning: left < 20,
    quota: { five_hour: { used: 100 - left, remaining: left, limit: 100, percent_remaining: left,
      reset_time: new Date((now + 3600) * 1000).toISOString() } },
  };
}

beforeAll(async () => { await i18n.changeLanguage("en"); });

it("keeps manual order regardless of status and opens details by id after reordering", async () => {
  const onOpen = vi.fn();
  const onOrder = vi.fn(async () => {});
  const items = [account("empty", 0), account("glm", 70), account("spare", 50)];
  items[1].account.provider = "glm";
  const renderAccount = (panel: AccountPanel, open: () => void) => <button onClick={open}>{panel.account.name}</button>;
  const view = (accounts: AccountPanel[]) => <QuotaOverview accounts={accounts} sortable
    onOpen={onOpen} onOrder={onOrder} renderAccount={renderAccount} />;
  const { rerender } = render(view(items));
  const list = screen.getByRole("list");
  const names = () => within(list).getAllByRole("listitem").map((item) => within(item).getAllByRole("button")[0].textContent);
  expect(names()).toEqual(["empty", "glm", "spare"]);
  expect(screen.queryByRole("button", { name: "Sort by status" })).toBeNull();
  expect(screen.queryByText(/Consider .* for your next task/)).toBeNull();
  fireEvent.keyDown(screen.getByRole("button", { name: /^Move glm/ }), { key: "ArrowUp", altKey: true });
  expect(onOrder).toHaveBeenCalledWith(["empty", "glm", "spare"], ["glm", "empty", "spare"]);
  await waitFor(() => expect(onOrder).toHaveBeenCalledTimes(1));
  rerender(view([items[1], items[0], items[2]]));
  expect(names()).toEqual(["glm", "empty", "spare"]);
  fireEvent.click(within(list).getByRole("button", { name: "glm" }));
  expect(onOpen).toHaveBeenLastCalledWith("glm");
});

it("cancels a drag and leaves ordering intact when a single long-distance save fails", async () => {
  const onOrder = vi.fn(async () => { throw new Error("write denied"); });
  const items = [account("a", 10), account("b", 50), account("c", 80)];
  render(<QuotaOverview accounts={items} sortable onOrder={onOrder} onOpen={vi.fn()}
    renderAccount={(panel, open) => <button onClick={open}>{panel.account.name}</button>} />);
  const [first, , last] = screen.getAllByRole("listitem");
  const handle = within(first).getByRole("button", { name: /^Move a/ });
  const point = (clientY: number) => ({ pointerId: 1, button: 0, pointerType: "mouse", clientX: 100, clientY });
  screen.getAllByRole("listitem").forEach((row, i) => {
    vi.spyOn(row, "getBoundingClientRect").mockReturnValue(new DOMRect(0, i * 80, 300, 75));
  });
  fireEvent.pointerDown(handle, point(20));
  fireEvent.pointerMove(handle, point(216));
  expect(last.classList.contains("drop-target")).toBe(true);
  fireEvent.pointerCancel(handle, point(216));
  expect(last.classList.contains("drop-target")).toBe(false);
  expect(onOrder).not.toHaveBeenCalled();

  fireEvent.pointerDown(handle, point(20));
  fireEvent.pointerMove(handle, point(216));
  fireEvent.pointerUp(handle, point(216));
  expect((await screen.findByRole("alert")).textContent).toBe("Could not save account order");
  expect(onOrder).toHaveBeenCalledTimes(1);
  expect(onOrder).toHaveBeenCalledWith(["a", "b", "c"], ["b", "c", "a"]);
  expect(within(first).getByRole("button", { name: "a" })).toBeTruthy();
});

it("drops stale and unverified samples independently of other windows", () => {
  const panel = account("work", 5);
  panel.account.provider = "glm";
  panel.quota!.weekly = { ...panel.quota!.five_hour! };
  const estimate = { kind: "five_hour" as const, reset: now + 3600, sampled_at: now,
    remaining_pct: 5, sample_count: 3, span_seconds: 600, rate_pph: 10,
    exhaust_at: now + 1800, before_reset: true };
  panel.estimates = [estimate, { ...estimate, kind: "weekly" }];
  expect(validEstimates(panel, now, 360)).toHaveLength(2);
  expect(validEstimates(panel, now + 361, 360)).toEqual([]);
  panel.glm_window_trust = [true, false];
  expect(validEstimates(panel, now, 360)).toEqual([estimate]);
});

it("edits account overrides, quiet hours, and display flags independently", () => {
  const saved = vi.fn();
  function Form() {
    const [value, setValue] = useState<QuotaPreferences>(defaultQuotaPreferences);
    return <QuotaSettings value={value} accounts={[account("work", 50).account]}
      legacy onChange={(next) => { setValue(next); saved(next); }} />;
  }
  render(<Form />);
  fireEvent.click(screen.getByLabelText("Quota analysis"));
  fireEvent.change(screen.getByLabelText("Predicted depletion"), { target: { value: "on" } });
  fireEvent.change(screen.getByLabelText("Notification policy for"), { target: { value: "work" } });
  fireEvent.change(screen.getByLabelText("Low quota or balance"), { target: { value: "off" } });
  fireEvent.click(screen.getByLabelText("Quiet hours"));
  fireEvent.change(screen.getByLabelText("End (local time)"), { target: { value: "06:30" } });
  expect(saved).toHaveBeenLastCalledWith({
    analysis: false, defaults: { risk: true },
    accounts: { work: { low: false } }, quiet: { start: 1320, end: 390 },
  });
  expect((screen.getByLabelText("Predicted depletion") as HTMLSelectElement).value).toBe("inherit");
});

it("reorders by dragging the card body without opening the account or stealing horizontal paging", () => {
  const onOrder = vi.fn(async () => {});
  const onOpen = vi.fn();
  const swipe = vi.fn();
  const released = vi.fn();
  render(<div onPointerMove={swipe} onPointerUp={released}><QuotaOverview accounts={[account("a", 30), account("b", 40)]}
    sortable onOrder={onOrder} onOpen={onOpen}
    renderAccount={(panel, open) => <button onClick={open}>{panel.account.name}</button>} /></div>);
  const cards = screen.getAllByRole("listitem");
  cards.forEach((row, i) => {
    vi.spyOn(row, "getBoundingClientRect").mockReturnValue(new DOMRect(0, i * 90, 320, 80));
  });
  const card = screen.getByRole("button", { name: "a" });
  const point = (x: number, y: number) => ({ pointerType: "mouse", pointerId: 1, button: 0, clientX: x, clientY: y });
  fireEvent.pointerDown(card, point(100, 30));
  fireEvent.pointerMove(card, point(130, 32));
  fireEvent.pointerUp(card, point(130, 32));
  expect(swipe).toHaveBeenCalledOnce();
  expect(onOrder).not.toHaveBeenCalled();
  fireEvent.pointerDown(card, point(100, 30));
  fireEvent.pointerMove(card, point(112, 160));
  fireEvent.pointerUp(card, point(112, 160));
  fireEvent.click(card, { detail: 1 });
  expect(swipe).toHaveBeenCalledOnce();
  expect(released).toHaveBeenCalledTimes(2);
  expect(onOpen).not.toHaveBeenCalled();
  expect(onOrder).toHaveBeenCalledExactlyOnceWith(["a","b"], ["b","a"]);
});
