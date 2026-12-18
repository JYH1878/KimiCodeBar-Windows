import { act, fireEvent, render, screen } from "@testing-library/react";
import { expect, it } from "vitest";
import i18n from "../i18n";
import { tauriMocks } from "../test/tauri";
import type { UsageHistoryPage, UsageHistorySession } from "../types";
import { UsageHistory } from "./UsageHistory";

const session: UsageHistorySession = {
  session: "1234567890".repeat(6) + "abcd",
  source: "codex",
  account: "second",
  parent: "a".repeat(64),
  workflow: null,
  latest: 1_800_000_000_000,
  tokens: 123_456_789,
  calls: 1,
};
const accounts = [{ id: "first", name: "First account" }, { id: "second", name: "Second account" }];

it("passes complete IDs to the real IPC wrapper and displays large totals, unknown fields, and parent navigation", async () => {
  await i18n.changeLanguage("en");
  const { invoke } = tauriMocks();
  invoke.mockImplementation(async (_command, args) => {
    const filter = args?.filter as { session?: string; related_session?: string };
    if (filter.session !== undefined) {
      return {
        sessions: [],
        calls: [{ time: session.latest, model: "test-model", input: null, output: 5, cache: null, tokens: session.tokens }],
        more: false,
      };
    }
    return { sessions: filter.related_session ? [] : [session], calls: [], more: false };
  });

  render(<UsageHistory accounts={accounts} />);
  const row = await screen.findByRole("button", { name: /123,456,789.*Second account/ });
  expect(row.textContent).toContain("1234567890");
  expect(row.textContent).not.toContain(session.session);
  fireEvent.click(row);
  expect(await screen.findByText("test-model")).toBeTruthy();
  expect(screen.getByText(/Input Unknown.*Output 5.*Cache read Unknown/)).toBeTruthy();
  expect(invoke).toHaveBeenLastCalledWith("query_local_token_history", {
    filter: expect.objectContaining({ account: session.account, source: session.source, session: session.session }),
  });

  fireEvent.click(screen.getByRole("button", { name: /Parent session/ }));
  expect(await screen.findByText("No matching usage.")).toBeTruthy();
  expect(invoke).toHaveBeenLastCalledWith("query_local_token_history", {
    filter: expect.objectContaining({ account: session.account, source: session.source, related_session: session.parent }),
  });
});

it("keeps the newest account filter when an older Chinese-layout request completes later", async () => {
  await i18n.changeLanguage("zh");
  let resolveOriginal: (page: UsageHistoryPage) => void = () => { throw new Error("initial request missing"); };
  const { invoke } = tauriMocks();
  invoke.mockImplementation(async (_command, args) => {
    const filter = args?.filter as { account?: string };
    if (filter.account !== undefined) return { sessions: [], calls: [], more: false };
    return new Promise<UsageHistoryPage>((resolve) => { resolveOriginal = resolve; });
  });
  render(<UsageHistory accounts={accounts} />);
  fireEvent.change(screen.getByRole("combobox", { name: "账号" }), { target: { value: "second" } });
  expect(await screen.findByText("没有符合条件的消耗记录。")).toBeTruthy();
  await act(async () => resolveOriginal({ sessions: [session], calls: [], more: false }));
  expect(screen.queryByRole("button", { name: /123,456,789/ })).toBeNull();
});
