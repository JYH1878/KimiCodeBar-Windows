import type { Mock } from "vitest";

/** 假 Tauri IPC 层（setup.ts 把它装到 @tauri-apps/api/core 与 /event 上） */
export interface TauriMocks {
  invoke: Mock<(cmd: string, args?: Record<string, unknown>) => Promise<unknown>>;
  listen: Mock<
    (event: string, handler: (event: { payload: unknown }) => void) => Promise<() => void>
  >;
}

let mocks: TauriMocks;

export function setTauriMocks(next: TauriMocks): void {
  mocks = next;
}

export function tauriMocks(): TauriMocks {
  return mocks;
}

/**
 * 按命令名路由的 invoke 假实现。没登记的命令直接抛错——测试不该打到没准备的命令。
 * 返回值过一遍 JSON：与真实 IPC 的序列化边界一致（缺字段就是没有这个键，不会是 undefined）
 */
export function routeInvoke(routes: Record<string, () => unknown>): TauriMocks {
  const mock = tauriMocks();
  mock.invoke.mockImplementation(async (cmd) => {
    const route = Object.prototype.hasOwnProperty.call(routes, cmd) ? routes[cmd] : undefined;
    if (route === undefined) throw new Error(`测试没有准备命令 ${cmd}`);
    // 与 Tauri 一致：后端返回 Err 时 invoke 以字符串拒绝（不是 Error 对象）
    try {
      return JSON.parse(JSON.stringify(route())) as unknown;
    } catch (error) {
      throw error instanceof Error ? error : String(error);
    }
  });
  return mock;
}

/** 假事件总线的测试侧句柄 */
export interface FakeEvents {
  /** 触发某事件（payload 与真实事件同形） */
  emit(event: string, payload?: unknown): void;
  /** 某事件当前登记着的监听数 */
  listenerCount(event: string): number;
}

/** 把 listen 接到一条假事件总线上：按事件名保存监听，反注册即移除 */
export function fakeEvents(): FakeEvents {
  type Handler = (event: { payload: unknown }) => void;
  const handlers = new Map<string, Set<Handler>>();
  tauriMocks().listen.mockImplementation(async (event, handler) => {
    const registered = handlers.get(event) ?? new Set<Handler>();
    registered.add(handler);
    handlers.set(event, registered);
    return () => {
      registered.delete(handler);
    };
  });
  return {
    emit(event, payload) {
      for (const handler of handlers.get(event) ?? []) handler({ payload });
    },
    listenerCount(event) {
      return handlers.get(event)?.size ?? 0;
    },
  };
}
