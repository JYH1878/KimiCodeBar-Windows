import { act, fireEvent, render } from "@testing-library/react";
import type { ReactElement } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { fakeEvents, tauriMocks } from "./test/tauri";
import widgetCss from "./widget.css?raw";

const compact = { revision: 1, phase: "compact", mode: "ball", edge: null, strip: null };
const right = { ...compact, revision: 2, phase: "strip", edge: "right", strip: [0, 0] };
const usage = {
  account_name: "Kimi Code", account_kind: "quota", freshness: "live", has_data: true,
  center_pct: 61, center_metric: "five_hour", five_hour_pct: 61, weekly_pct: 75,
  five_hour_reset_at: null, weekly_reset_at: null, warn_threshold_pct: 20, updated_at: null,
};
let element: ReactElement;
beforeEach(async () => {
  vi.useFakeTimers();
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.doMock("react-dom/client", () => ({ createRoot: () => ({ render: (node: ReactElement) => { element = node; } }) }));
  await import("./widget");
});
afterEach(() => {
  vi.useRealTimers();
  vi.doUnmock("react-dom/client");
  vi.unstubAllGlobals();
});

async function mount(initial: unknown = compact) {
  const events = fakeEvents();
  const { invoke } = tauriMocks();
  invoke.mockImplementation(async cmd => {
    if (cmd === "get_widget_layout") return typeof initial === "function" ? initial() : initial;
    if (cmd === "get_widget_state") return usage;
    if (cmd === "get_settings") return { widget_mode: "ball", language: "zh", widget_opacity: 0.8 };
    if (cmd === "widget_start_drag") return { ...compact, revision: 2, phase: "dragging" };
    if (["refresh_now", "open_main_panel", "widget_menu"].includes(cmd)) return {};
    throw new Error(cmd);
  });
  const { container, unmount } = render(element);
  await act(async () => {});
  const root = container.querySelector<HTMLElement>(".widget")!;
  const surface = () => root.querySelector<HTMLElement>(".widget-surface, .widget-strip")!;
  const calls = (command: string) => invoke.mock.calls.filter(([name]) => name === command).length;
  const layout = (value: object) => act(() => events.emit("widget-layout", value));
  return { events, container, root, surface, calls, layout, unmount };
}

const down = (node: HTMLElement, x = 90) => fireEvent.pointerDown(node, { button: 0, buttons: 1, pointerId: 1, screenX: x, screenY: 80 });
const up = (node: HTMLElement, x = 90) => fireEvent.pointerUp(node, { button: 0, buttons: 0, pointerId: 1, screenX: x, screenY: 80 });
function click(node: HTMLElement) { down(node); up(node); }
const wait = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

it("单击延迟 200ms 只刷新一次，双击只打开一次面板", async () => {
  const { surface, calls } = await mount();
  click(surface());
  await wait(199);
  expect(calls("refresh_now")).toBe(0);
  expect(calls("open_main_panel")).toBe(0);
  await wait(1);
  expect(calls("refresh_now")).toBe(1);
  click(surface());
  await wait(140);
  click(surface());
  await wait(500);
  expect(calls("open_main_panel")).toBe(1);
  expect(calls("refresh_now")).toBe(1);
});

it("右键和键盘菜单不刷新，键盘仍然可打开面板", async () => {
  const { root, surface, calls } = await mount();
  expect(fireEvent.contextMenu(surface())).toBe(false);
  fireEvent.keyDown(root, { key: "F10", shiftKey: true });
  fireEvent.keyDown(root, { key: "Enter" });
  await wait(500);
  expect(calls("widget_menu")).toBe(2);
  expect(calls("refresh_now")).toBe(0);
  expect(calls("open_main_panel")).toBe(1);
});

it("拖动只起拖一次，进出吸附范围可预览、撤回，按住不落盘，释放不触发点击", async () => {
  const { root, surface, layout, calls } = await mount();
  down(surface());
  const move = (x: number) => fireEvent.pointerMove(root, { buttons: 1, pointerId: 1, screenX: x, screenY: 80 });
  move(95);
  expect(calls("widget_start_drag")).toBe(0);
  move(96);
  move(108);
  await wait(0);
  expect(calls("widget_start_drag")).toBe(1);
  layout({ ...right, revision: 3, phase: "dragging", strip: [80, 4] });
  expect(root.querySelector(".orbit")).not.toBeNull();
  expect(root.querySelector(".widget-strip")).not.toBeNull();
  layout({ ...compact, phase: "dragging", revision: 4 });
  expect(root.querySelector(".widget-strip")).toBeNull();
  await wait(750);
  expect(calls("widget_drag_ended")).toBe(0);
  up(root, 108);
  layout({ ...right, revision: 5, phase: "docking", strip: [84, 4] });
  expect(root.querySelector(".widget-strip")).not.toBeNull();
  layout({ ...right, revision: 6 });
  await wait(500);
  expect(root.querySelector(".orbit")).toBeNull();
  expect(calls("refresh_now") + calls("open_main_panel")).toBe(0);
});

it("贴边先恢复原始形态，进入主体后再显示详情，旧事件不得覆盖新形态", async () => {
  const { root, layout } = await mount(right);
  expect(root.querySelector(".widget-strip")).not.toBeNull();
  layout({ ...right, phase: "revealing", revision: 3, strip: [84, 4] });
  expect(root.querySelector(".orbit")).not.toBeNull();
  layout({ ...right, phase: "compact", revision: 4, strip: [84, 4] });
  expect(root.querySelector(".dual-rail")).toBeNull();
  expect(root.querySelector(".dock-origin-hit")).not.toBeNull();
  layout({ ...right, phase: "details", revision: 5, strip: [164, 10] });
  layout(right);
  expect(root.querySelector(".dual-rail")).not.toBeNull();
  layout({ ...right, phase: "compact", revision: 6, mode: "bar", strip: [180, 0] });
  expect(root.querySelector(".view-rail, .dual-rail")).not.toBeNull();
  expect(root.querySelector(".orbit")).toBeNull();
});

it("取消和卸载不留待执行的点击或旧订阅", async () => {
  const { surface, root, calls, unmount, events } = await mount();
  down(surface());
  fireEvent.pointerCancel(root);
  up(root);
  await wait(220);
  click(surface());
  unmount();
  await wait(250);
  expect(calls("refresh_now") + calls("open_main_panel")).toBe(0);
  expect(events.listenerCount("widget-layout")).toBe(0);
});

it("首屏布局读失败时重试且不重复注册事件", async () => {
  const read = vi.fn().mockRejectedValueOnce(new Error("busy")).mockResolvedValue(right);
  const { events, container } = await mount(read);
  await wait(1000);
  expect(container.querySelector(".widget-strip")).not.toBeNull();
  expect(read).toHaveBeenCalledTimes(2);
  expect(events.listenerCount("widget-layout")).toBe(1);
});

it("迟到的启动读取和起拖回执不能覆盖已完成的落位", async () => {
  let deliverInitial!: (v: unknown) => void;
  const { container, layout, calls } = await mount(new Promise(resolve => { deliverInitial = resolve; }));
  layout(right);
  await act(async () => deliverInitial(compact));
  expect(container.querySelector(".widget-strip")).not.toBeNull();
  let deliverDrag!: (v: unknown) => void;
  tauriMocks().invoke.mockImplementationOnce(() => new Promise(resolve => { deliverDrag = resolve; }));
  down(container.querySelector(".widget-strip")!);
  fireEvent.pointerMove(container.querySelector(".widget")!, { buttons: 1, pointerId: 1, screenX: 123, screenY: 80 });
  layout({ ...compact, revision: 4 });
  await act(async () => deliverDrag({ ...compact, phase: "dragging", revision: 3 }));
  expect(container.querySelector(".widget")?.getAttribute("data-phase")).toBe("compact");
  click(container.querySelector(".widget-surface")!);
  await wait(210);
  expect(calls("refresh_now")).toBe(1);
});

it("在途刷新不重复排队，失败后仍可点击或用空格刷新", async () => {
  const { root, surface, calls } = await mount();
  let fail!: () => void;
  tauriMocks().invoke.mockImplementationOnce(() => new Promise((_, reject) => { fail = () => reject("offline"); }));
  click(surface());
  await wait(200);
  expect(root.getAttribute("aria-busy")).toBe("true");
  click(surface());
  await wait(250);
  expect(calls("refresh_now")).toBe(1);
  await act(async () => fail());
  expect(root.getAttribute("aria-busy")).toBe("false");
  fireEvent.keyDown(root, { key: " " });
  await wait(0);
  expect(calls("refresh_now")).toBe(2);
});

it("透明角和失去捕获的手势不触发按钮，不影响下一次点击", async () => {
  const { root, surface, calls } = await mount();
  click(root);
  down(surface());
  fireEvent.lostPointerCapture(root, { pointerId: 1 });
  up(root);
  await wait(250);
  expect(calls("refresh_now") + calls("open_main_panel")).toBe(0);
  click(surface());
  await wait(250);
  expect(calls("refresh_now")).toBe(1);
});

it("横条拖到侧边时预览使用完整拖动窗口，松手再切回动画高度", async () => {
  const style = document.createElement("style");
  style.textContent = widgetCss;
  document.head.append(style);
  try {
    const { root, layout } = await mount();
    layout({ ...right, phase: "dragging", mode: "bar", strip: [80, 64] });
    const stage = root.querySelector<HTMLElement>(".widget-stage")!;
    expect(getComputedStyle(stage).height).toBe("100%");
    expect(getComputedStyle(root.querySelector(".widget-body")!).opacity).toBe("0.5");
    expect(root.querySelector<HTMLElement>(".edge-strip")!.style.top).toBe("64px");
    layout({ ...right, revision: 3, phase: "docking", mode: "bar", strip: [180, 0] });
    expect(getComputedStyle(root).getPropertyValue("--stage-height").trim()).toBe("88px");
    expect(root.querySelector<HTMLElement>(".edge-strip")!.style.top).toBe("0px");
  } finally {
    style.remove();
  }
});
