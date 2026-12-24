import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { AccountsCard } from "./components/AccountsCard";
import i18n from "./i18n";
import * as ipc from "./ipc";

vi.mock("./ipc", () => ({
  addAccount: vi.fn(),
  listAccounts: vi.fn(),
  getCredentialStatus: vi.fn(),
  getZcodeStatus: vi.fn(),
  onLocalUsageUpdated: vi.fn(),
  onSettingsChanged: vi.fn(),
  setAccountLoginMethod: vi.fn(),
  setApiKey: vi.fn(),
  setZcodeBinding: vi.fn(),
  previewZcodeBackfill: vi.fn(),
  applyZcodeBackfill: vi.fn(),
}));
vi.mock("./components/ApiKeySection", () => ({ ApiKeySection: () => null }));
vi.mock("./components/DeviceLoginSection", () => ({ DeviceLoginSection: () => null }));
vi.mock("./components/WebTokenSection", () => ({ WebTokenSection: () => null }));

const coding = "account:bigmodel-individual-coding-plan";
const start = "account:bigmodel-start-plan";
const account = { id: "stable-glm-id", name: "GLM", provider: "glm" } as const;
const button = (name: string) => screen.getByRole("button", { name });

beforeEach(async () => {
  await i18n.changeLanguage("en");
  vi.mocked(ipc.listAccounts).mockResolvedValue([]);
  vi.mocked(ipc.getZcodeStatus).mockResolvedValue({
    available: true, bindings: [], assigned_calls: 0, assigned_tokens: 0,
    unassigned_calls: 0, unassigned_tokens: 0, undo: null,
  });
  vi.mocked(ipc.addAccount).mockImplementation(async () => {
    vi.mocked(ipc.listAccounts).mockResolvedValue([account]);
    return account;
  });
  vi.mocked(ipc.setApiKey).mockResolvedValue(undefined);
  vi.mocked(ipc.setZcodeBinding).mockResolvedValue(undefined);
});

async function fill() {
  render(<AccountsCard open onToggle={() => {}} addFocusTick={0} />);
  fireEvent.click(screen.getByRole("radio", { name: "GLM" }));
  fireEvent.change(screen.getByPlaceholderText("GLM API Key (id.secret form)"), { target: { value: "synthetic.key" } });
  return screen.findByRole("checkbox", { name: "Link this account to ZCode" });
}

it("binds the explicit plan once, after saving credentials, using the returned account ID", async () => {
  fireEvent.click(await fill());
  expect(screen.queryByRole("region", { name: "ZCode account attribution" })).toBeNull();
  expect((button("Create") as HTMLButtonElement).disabled).toBe(true);
  fireEvent.change(screen.getByLabelText("ZCode membership plan"), { target: { value: start } });
  fireEvent.click(button("Create"));
  await waitFor(() => expect(ipc.setZcodeBinding).toHaveBeenCalledExactlyOnceWith(start, account.id, true));
  expect(ipc.setApiKey).toHaveBeenCalledExactlyOnceWith(account.id, "synthetic.key");
  expect(ipc.setApiKey).toHaveBeenCalledBefore(vi.mocked(ipc.setZcodeBinding));
  expect(ipc.previewZcodeBackfill).not.toHaveBeenCalled();
  expect(ipc.applyZcodeBackfill).not.toHaveBeenCalled();
});

it("does not bind when the user cancels the choice or credential storage fails", async () => {
  const checkbox = await fill();
  fireEvent.click(checkbox);
  fireEvent.change(screen.getByLabelText("ZCode membership plan"), { target: { value: coding } });
  fireEvent.click(checkbox);
  fireEvent.click(button("Create"));
  await waitFor(() => expect(ipc.setApiKey).toHaveBeenCalledTimes(1));
  expect(ipc.setZcodeBinding).not.toHaveBeenCalled();
  vi.mocked(ipc.setApiKey).mockRejectedValueOnce("storage failed");
  fireEvent.change(screen.getByPlaceholderText("GLM API Key (id.secret form)"), { target: { value: "synthetic.key" } });
  fireEvent.click(checkbox);
  fireEvent.change(screen.getByLabelText("ZCode membership plan"), { target: { value: coding } });
  fireEvent.click(button("Create"));
  await screen.findByText(/storage failed/);
  expect(ipc.setZcodeBinding).not.toHaveBeenCalled();
});

it("keeps the created account and retries without replacing a binding or adding another account", async () => {
  vi.mocked(ipc.setZcodeBinding).mockRejectedValueOnce("zcode_binding_conflict");
  fireEvent.click(await fill());
  fireEvent.change(screen.getByLabelText("ZCode membership plan"), { target: { value: coding } });
  fireEvent.click(button("Create"));
  const retry = await screen.findByRole("button", { name: "Retry linking" });
  expect(screen.getByText(/already linked to another account/)).toBeTruthy();
  expect(ipc.listAccounts).toHaveBeenCalledTimes(2);
  fireEvent.click(retry);
  await waitFor(() => expect(ipc.setZcodeBinding).toHaveBeenCalledTimes(2));
  expect(vi.mocked(ipc.setZcodeBinding).mock.calls).toEqual([[coding, account.id, true], [coding, account.id, true]]);
  expect(ipc.addAccount).toHaveBeenCalledTimes(1);
  expect(ipc.setApiKey).toHaveBeenCalledTimes(1);
});

it("puts ZCode management before the separate add-account form", async () => {
  const { container } = render(<AccountsCard open onToggle={() => {}} addFocusTick={0} />);
  const manage = await screen.findByRole("button", { name: "ZCode account attribution" });
  const add = container.querySelector("#account-add")!;
  expect(manage.compareDocumentPosition(add) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  fireEvent.click(manage);
  expect(screen.getByRole("region", { name: "ZCode account attribution" }).compareDocumentPosition(add)
    & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
});
