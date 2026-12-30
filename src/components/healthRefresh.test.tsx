import { act, fireEvent, render, waitFor } from "@testing-library/react";
import { expect, it } from "vitest";
import "../i18n";
import { fakeEvents, tauriMocks } from "../test/tauri";
import { dataHealthFixture, panelStateFixture } from "../test/fixtures";
import { DataHealthCard } from "./DataHealthCard";
import type { PanelState } from "../types";

async function mounted() {
  const bus = fakeEvents();
  let reads = 0;
  const invoke = tauriMocks().invoke;
  let finish!: (s: PanelState) => void;
  invoke.mockImplementation(async cmd => {
    if (cmd === "get_data_health") { reads++; return dataHealthFixture.covered; }
    if (cmd === "refresh_now") return new Promise<PanelState>(resolve => { finish = resolve; });
    throw Error(cmd);
  });
  const props = { onToggle: () => {} };
  const view = render(<DataHealthCard {...props} open />);
  await waitFor(() => expect(reads).toBe(1));
  const press = () => fireEvent.click(view.container.querySelector<HTMLButtonElement>(".row-end button")!);
  const send = (revision: number, loading = false) =>
    bus.emit("quota-updated", { ...panelStateFixture, revision, loading });
  const settle = async (revision: number) => {
    const result = { ...panelStateFixture, revision };
    await act(async () => finish(result));
  };
  return { ...view, send, press, settle, bus, props, count: () => reads };
}

it("health receives distinct progress, coalesces the superseded burst and honors cleanup", async () => {
  const p = await mounted();
  await act(async () => p.send(1, true));
  expect(p.count()).toBe(2);
  await act(async () => {
    for (let i = 2; i <= 10; i++) p.send(i, true);
    p.send(11);
    p.bus.emit("local-usage-updated", "history-cleared");
  });
  expect(p.count()).toBe(4);
  await act(async () => { p.send(7, true); p.send(11); });
  expect(p.count()).toBe(4);
});

it("health manual reply and event share a read in both orders", async () => {
  const p = await mounted();
  p.press();
  await act(async () => p.send(1));
  await p.settle(1);
  expect(p.count()).toBe(2);
  p.press();
  await p.settle(2);
  await act(async () => p.send(2));
  expect(p.count()).toBe(3);
});

it("a manual refresh finishing after collapse cannot restart health reads", async () => {
  const p = await mounted();
  p.press();
  p.rerender(<DataHealthCard {...p.props} open={false} />);
  await p.settle(3);
  expect(p.count()).toBe(1);
  expect(p.bus.listenerCount("quota-updated")).toBe(0);
});
