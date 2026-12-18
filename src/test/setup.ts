import { afterEach, vi } from "vitest";
import { cleanup } from "@testing-library/react";
import { setTauriMocks } from "./tauri";

// src/ipc.ts 用 window.__TAURI_INTERNALS__ 探测运行环境。测试走真实的 Tauri 分支
// （invoke / listen 的命令名与返回值原样经过），只把最底层的 @tauri-apps 模块换成可观察的假实现
Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {}, configurable: true });

const mocks = vi.hoisted(() => ({
  // 默认实现：没登记的命令一律拒绝（每个测试结束后 restoreMocks 回到这里）。
  // 不能放行成 undefined——那不是任何命令的真实返回形态
  invoke: vi.fn<(cmd: string, args?: Record<string, unknown>) => Promise<unknown>>(
    async (cmd) => {
      throw new Error(`测试没有准备命令 ${cmd}`);
    },
  ),
  listen: vi.fn<
    (event: string, handler: (event: { payload: unknown }) => void) => Promise<() => void>
  >(async () => () => {}),
}));
setTauriMocks(mocks);

vi.mock("@tauri-apps/api/core", () => ({
  invoke: mocks.invoke,
  convertFileSrc: vi.fn((path: string) => path),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: mocks.listen,
  emit: vi.fn(async () => {}),
}));
vi.mock("@tauri-apps/plugin-opener", () => ({
  openUrl: vi.fn(async () => {}),
}));

// 不开测试全局变量：testing-library 的自动卸载依赖全局 afterEach，这里手动注册
afterEach(() => {
  cleanup();
});
