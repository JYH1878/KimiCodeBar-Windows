import { act, render } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { onDeviceLoginUpdated, onSettingsNavigate } from "../ipc";
import { tauriMocks } from "../test/tauri";
import { DeviceLoginSection } from "./DeviceLoginSection";
import "../i18n";

const close = vi.hoisted(() => vi.fn<(_handler: () => void) => Promise<() => void>>(async () => () => {}));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ onCloseRequested: close }),
}));
afterEach(() => vi.restoreAllMocks());

it.each(["settings-navigate", "device-login-updated"])("ignores late %s deliveries before an async unlisten resolves", async event => {
  const { listen } = tauriMocks();
  let finish!: () => void;
  const released = vi.fn();
  listen.mockImplementationOnce(() => new Promise(resolve => { finish = () => resolve(released); }));
  const callback = vi.fn();
  const stop = event === "settings-navigate" ? onSettingsNavigate(callback) : onDeviceLoginUpdated(callback);
  const [registered, send] = listen.mock.calls[0];
  expect(registered).toBe(event);
  const payload = event === "settings-navigate" ? "widget" : { status: "success" };
  send({ payload });
  expect(callback).toHaveBeenCalledWith(payload);
  stop();
  send({ payload });
  finish();
  await Promise.resolve();
  expect(released).toHaveBeenCalledTimes(1);
  expect(callback).toHaveBeenCalledTimes(1);
});

it("keeps the active device listener through account-card rerenders and invokes only the current owner", async () => {
  const { listen, invoke } = tauriMocks();
  const stopped = vi.fn();
  listen.mockImplementation(async () => stopped);
  const old = vi.fn(), latest = vi.fn();
  const form = (onChanged: () => void) =>
    <DeviceLoginSection accountId="mock" oauthConfigured={false} onChanged={onChanged} />;
  const view = render(form(old));
  for (let i = 0; i < 30; i++) view.rerender(form(() => latest()));
  await act(async () => {});
  const registrations = listen.mock.calls.filter(([name]) => name === "device-login-updated");
  expect(registrations).toHaveLength(1);
  await act(async () => registrations[0][1]({ payload: { status: "success" } }));
  expect(old).not.toHaveBeenCalled();
  expect(latest).toHaveBeenCalledTimes(1);
  view.unmount();
  expect(stopped).toHaveBeenCalledTimes(1);
  expect(invoke).not.toHaveBeenCalled();
});

it.each([false, true])("a disposed login ignores a late native close (registration ready=%s)", async ready => {
  let release!: () => void;
  const stopped = vi.fn();
  close.mockImplementationOnce(() => new Promise(done => { release = () => done(stopped); }));
  const { listen, invoke } = tauriMocks();
  invoke.mockImplementation(async cmd => {
    if (cmd !== "cancel_device_login") throw new Error(cmd);
  });
  const view = render(<DeviceLoginSection accountId="demo" oauthConfigured={false} onChanged={() => {}} />);
  const send = listen.mock.calls.find(([event]) => event === "device-login-updated")![1];
  const onClose = close.mock.calls[0][0];
  if (ready) await act(async () => release());
  await act(async () => {
    send({ payload: { status: "waiting", user_code: "demo", verification_uri: null,
      verification_uri_complete: null, expires_in: 30, error: null } });
  });
  expect(view.container.querySelector(".user-code")).not.toBeNull();
  view.unmount();
  expect(invoke).toHaveBeenCalledExactlyOnceWith("cancel_device_login");
  onClose();
  if (!ready) await act(async () => release());
  expect(stopped).toHaveBeenCalledTimes(1);
  expect(invoke).toHaveBeenCalledTimes(1);
});
