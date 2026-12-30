import { act, fireEvent, render, waitFor } from "@testing-library/react";
import { StrictMode, type ReactElement } from "react";
import { afterAll, beforeAll, expect, it, vi } from "vitest";
import { fakeEvents, tauriMocks } from "./test/tauri";

let entry: ReactElement;
const settings = { language: "zh", theme: "system", refresh_interval_min: 1, widget_opacity: 1,
  widget_enabled: true, deepseek_warn_threshold: 5, warn_threshold_pct: 20, autostart: false };
const users = (n: number) => Array.from({ length: n }, (_, i) => ({ id: "a" + i, provider: "kimi", name: "Name " + i }));

beforeAll(async () => {
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.doMock("react-dom/client", () => ({ createRoot: () => ({
    render: (v: ReactElement) => { entry = v.type === StrictMode ? v.props.children : v; },
  }) }));
  vi.doMock("@tauri-apps/api/app", () => ({ getVersion: async () => "1.14.0" }));
  await import("./settings");
});
afterAll(() => {
  vi.doUnmock("react-dom/client");
  vi.doUnmock("@tauri-apps/api/app");
  vi.unstubAllGlobals();
});

async function init(n: number) {
  const events = fakeEvents();
  const { invoke } = tauriMocks();
  const backend = { read: async () => users(n) };
  invoke.mockImplementation(async cmd => {
    if (cmd === "get_settings") return settings;
    if (cmd === "list_accounts") return backend.read();
    if (cmd === "get_zcode_status") return { available: true, pending_channels: ["demo"] };
    if (cmd === "get_credential_status") return { api_key_configured: true };
    throw new Error(cmd);
  });
  const view = render(entry);
  await waitFor(() => expect(view.container.querySelector(".association-dot")).not.toBeNull());
  const calls = (name: string) => invoke.mock.calls.filter(([cmd]) => cmd === name).length;
  return { ...view, events, backend, calls };
}

it.each([0, 1, 4, 10])("shares the %i-account first load and still queries every credential badge", async count => {
  const { container, calls } = await init(count);
  expect(calls("get_credential_status")).toBe(count);
  expect(calls("get_zcode_status")).toBe(1);
  expect(calls("list_accounts")).toBe(1);
  if (count === 0) expect(container.querySelector("#account-add")).not.toBeNull();
});

it("an old account list cannot reappear after a newer settings update", async () => {
  const view = await init(4);
  const open = view.container.querySelector<HTMLButtonElement>(".scard .collapse-head")!;
  fireEvent.click(open);
  act(() => view.events.emit("settings-navigate", "widget"));
  const input = view.container.querySelector<HTMLInputElement>("#account-add input")!;
  fireEvent.change(input, { target: { value: "draft" } });
  let release!: () => void;
  view.backend.read = () => new Promise(done => { release = () => done(users(6)); });
  await act(async () => view.events.emit("settings-changed", settings));
  view.backend.read = async () => [{ ...users(1)[0], name: "current" }];
  await act(async () => view.events.emit("settings-changed", settings));
  await act(async () => release());
  expect(Array.from(view.container.querySelectorAll(".account-name"), x => x.textContent)).toEqual(["current"]);
  expect(view.container.querySelector("#widget-account")?.textContent).toContain("current");
  expect(view.container.querySelector("#widget-account")?.textContent).not.toContain("Name 1");
  expect(input.value).toBe("draft");
  expect(view.calls("get_credential_status")).toBe(5);
});
