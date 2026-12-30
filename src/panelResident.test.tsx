import { act, renderHook } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { usePanelUsage } from "./panelUsage";
import { localScanFixture, panelStateFixture } from "./test/fixtures";
import { fakeEvents, tauriMocks } from "./test/tauri";
import type { AccountPanel } from "./types";

afterEach(() => vi.restoreAllMocks());

it("a later local reply advances the displayed second even if the map itself is unchanged", async () => {
  const clock = vi.spyOn(Date, "now").mockReturnValue(1_800_000_000_000);
  const events = fakeEvents();
  tauriMocks().invoke.mockImplementation(async cmd =>
    cmd === "get_local_usage" ? copy(localScanFixture.coverage_ok.active_today) : {});
  const { result } = renderHook(usePanelUsage);
  await act(async () => { result.current.accept(msg(makeAccounts().slice(0, 1), 1), true); });
  await act(async () => events.emit("local-usage-updated"));
  const before = result.current;
  clock.mockReturnValue(1_800_000_002_000);
  await act(async () => events.emit("local-usage-updated"));
  expect(result.current).not.toBe(before);
  expect(result.current.localUsageMap).toBe(before.localUsageMap);
});

const makeAccounts = () => Array.from({ length: 10 }, (_, i) => ({
  ...panelStateFixture.accounts[0], credential: true,
  account: { ...panelStateFixture.accounts[0].account, id: "r" + i },
}));
const copy = <T,>(x: T): T => JSON.parse(JSON.stringify(x));
const msg = (accounts: AccountPanel[], revision: number, loading = false, usage_revision = 1) =>
  ({ accounts, revision, loading, usage_revision });

it("shares unchanged details during progress while accepting each revision and nested update", async () => {
  const accounts = makeAccounts();
  const { invoke } = tauriMocks();
  fakeEvents();
  invoke.mockResolvedValue({});
  const { result } = renderHook(usePanelUsage);
  await act(async () => { result.current.accept(msg(accounts, 1), true); });
  const previous = result.current.state!.accounts;
  const changed = copy(accounts);
  changed[0].account.name = "edited";
  changed[1].monthly_error = "offline";
  changed[2].low_warning = !changed[2].low_warning;
  changed[3].account.glm_team = true;
  changed[4].estimates = [{ kind: "monthly", remaining_pct: 70, reset: 42, sampled_at: 2,
    sample_count: 1, span_seconds: 0, rate_pph: null, daily_budget_pct: 15,
    exhaust_at: null, before_reset: false }];
  await act(async () => { result.current.accept(msg(changed, 2, true), false); });
  expect(result.current.state).toEqual(msg(changed, 2, true));
  expect(result.current.state!.accounts[0]).not.toBe(previous[0]);
  expect(result.current.state!.accounts.filter((a, i) => a === previous[i])).toHaveLength(5);
  const saved = result.current.state!.accounts;
  for (let rev = 3; rev < 13; rev++) {
    await act(async () => { result.current.accept(msg(copy(changed), rev, true), false); });
    expect(result.current.state!.revision).toBe(rev);
    expect(result.current.state!.accounts).toBe(saved);
  }
  const next = copy(changed);
  delete next[4].estimates![0].daily_budget_pct;
  next.reverse();
  await act(async () => { result.current.accept(msg(next, 13), false); });
  expect(result.current.state!.accounts).toEqual(next);
  expect(result.current.state!.accounts[5]).not.toBe(saved[4]);
  expect(invoke.mock.calls.map(([cmd]) => cmd)).toEqual(["get_local_usage_preview"]);
});

it("shares equivalent curve storage, accepts interior edits and distinguishes missing values from zero", async () => {
  const accounts = makeAccounts().slice(0, 1);
  const { invoke } = tauriMocks();
  const events = fakeEvents();
  const stats = copy(localScanFixture.coverage_ok.active_today);
  const data = new Float64Array([1, 4, NaN, 8, 2, 3, NaN, 6, 3, 1, 2, 3]);
  invoke.mockImplementation(async cmd => {
    if (cmd === "get_usage_history") return data.slice().buffer;
    if (cmd === "get_local_usage") return copy(stats);
    if (cmd === "get_local_usage_preview") return {};
    throw new Error(cmd);
  });
  const { result } = renderHook(usePanelUsage);
  const accept = (n: number) => act(async () => { result.current.accept(msg(accounts, n, false, n), n === 1); });
  await accept(1);
  await accept(2);
  const { historyMap, localUsageMap } = result.current;
  await accept(3);
  expect(result.current.historyMap).toBe(historyMap);
  expect(result.current.localUsageMap).toBe(localUsageMap);
  data[6] = 0;
  await accept(4);
  expect(result.current.historyMap.r0).not.toBe(historyMap.r0);
  expect(result.current.historyMap.r0).toEqual(data);
  stats.daily[0].tokens++;
  await act(async () => events.emit("local-usage-updated"));
  expect(result.current.localUsageMap.r0).toEqual(stats);
  expect(result.current.localUsageMap.r0).not.toBe(localUsageMap.r0);
  expect(invoke.mock.calls.filter(([cmd]) => cmd === "get_usage_history")).toHaveLength(3);
  expect(invoke.mock.calls.filter(([cmd]) => cmd === "get_local_usage")).toHaveLength(4);
});
