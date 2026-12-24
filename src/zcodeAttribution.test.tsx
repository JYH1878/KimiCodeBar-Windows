import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useState } from "react";
import { beforeAll, beforeEach, expect, it, vi } from "vitest";
import { ZcodeAttribution } from "./components/ZcodeAttribution";
import i18n from "./i18n";
import type { Account, ZcodeAttributionStatus } from "./types";
import * as ipc from "./ipc";

vi.mock("./ipc", () => ({
  setZcodeBinding: vi.fn(),
  previewZcodeBackfill: vi.fn(),
  applyZcodeBackfill: vi.fn(),
  undoZcodeBackfill: vi.fn(),
}));

const coding = "account:bigmodel-individual-coding-plan";
const accounts: Account[] = [
  { id: "a", name: "Local GLM", provider: "glm" },
  { id: "b", name: "Team", provider: "glm", glm_team: true },
  { id: "c", name: "Kimi", provider: "kimi" },
];
let status: ZcodeAttributionStatus;
const button = (name: string) => screen.getByRole("button", { name });

function Harness() {
  const [current, setCurrent] = useState(status);
  return <ZcodeAttribution accounts={accounts} status={current} refresh={async () => setCurrent(status)} />;
}

beforeAll(async () => { await i18n.changeLanguage("en"); });
beforeEach(() => {
  vi.resetAllMocks();
  status = {
    available: true, bindings: [], assigned_calls: 3, assigned_tokens: 20,
    unassigned_calls: 12, unassigned_tokens: 480, undo: null,
  };
});

it("binds, switches the source view, and unbinds a personal account", async () => {
  vi.mocked(ipc.setZcodeBinding).mockImplementation(async (channel, account) => {
    status = { ...status, bindings: account ? [{ channel, account, since_ms: 100, active: true }] : [] };
  });
  render(<Harness />);
  expect(screen.queryByText("Assigned: 3 calls · 20 tokens")).toBeNull();
  expect(screen.queryByLabelText("Account for new calls")).toBeNull();
  expect(screen.queryByLabelText("Account for past calls")).toBeNull();
  fireEvent.click(await screen.findByRole("button", { name: "Link account" }));
  const target = await screen.findByLabelText("Account for new calls");
  expect(screen.queryByRole("option", { name: "Team" })).toBeNull();
  expect(screen.queryByRole("option", { name: "Kimi" })).toBeNull();
  fireEvent.change(target, { target: { value: "a" } });
  fireEvent.click(button("Save binding"));
  await screen.findByText(/Local GLM · active since/);
  expect(ipc.setZcodeBinding).toHaveBeenCalledWith(coding, "a");
  const channel = screen.getByLabelText("Membership source");
  fireEvent.change(channel, { target: { value: "account:bigmodel-start-plan" } });
  expect(screen.queryByRole("button", { name: "Unbind" })).toBeNull();
  fireEvent.change(channel, { target: { value: coding } });
  fireEvent.click(button("Change link"));
  fireEvent.click(button("Unbind"));
  await screen.findByText("No account bound to this source.");
  expect(ipc.setZcodeBinding).toHaveBeenLastCalledWith(coding, null);
});

it("cancels a preview without writing, then confirms and refreshes", async () => {
  vi.mocked(ipc.previewZcodeBackfill).mockResolvedValue({
    token: "approved-scope", calls: 12, tokens: 480, workflow_calls: 7, unmatched_calls: 2,
  });
  vi.mocked(ipc.applyZcodeBackfill).mockImplementation(async () => {
    status = { ...status, assigned_calls: 15, assigned_tokens: 500,
      unassigned_calls: 0, unassigned_tokens: 0, undo: "approved-scope" };
    return 12;
  });
  vi.mocked(ipc.undoZcodeBackfill).mockResolvedValue(12);
  render(<Harness />);
  fireEvent.click(await screen.findByRole("button", { name: "Assign past calls" }));
  fireEvent.change(await screen.findByLabelText("Account for past calls"), { target: { value: "a" } });
  fireEvent.change(screen.getByLabelText("Date range"), { target: { value: "custom" } });
  fireEvent.change(screen.getByLabelText("Local date"), { target: { value: "2026-12-19" } });
  fireEvent.change(screen.getByLabelText("End date"), { target: { value: "2026-12-20" } });
  fireEvent.click(screen.getByText("Advanced options"));
  fireEvent.change(screen.getByLabelText("Call scope"), { target: { value: "workflow" } });
  fireEvent.click(button("Preview assignment"));
  await screen.findByText(/12 calls \(7 workflow\)/);
  fireEvent.click(button("Cancel"));
  expect(screen.queryByRole("button", { name: "Confirm assignment" })).toBeNull();
  expect(ipc.applyZcodeBackfill).not.toHaveBeenCalled();

  fireEvent.click(button("Preview assignment"));
  fireEvent.click(await screen.findByRole("button", { name: "Confirm assignment" }));
  expect(await screen.findByText("Updated 12 calls")).toBeTruthy();
  expect(ipc.applyZcodeBackfill).toHaveBeenCalledWith(
    expect.objectContaining({ channel: coding, account: "a", workflow: "workflow",
      from_ms: new Date("2026-12-19T00:00:00").getTime(), through_ms: new Date("2026-12-20T23:59:59.999").getTime() }), "approved-scope",
  );
  fireEvent.click(button("Undo latest assignment"));
  fireEvent.click(button("Confirm undo"));
  await waitFor(() => expect(ipc.undoZcodeBackfill).toHaveBeenCalledWith("approved-scope"));
});
