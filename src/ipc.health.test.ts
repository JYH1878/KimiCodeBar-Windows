// IPC 封装层：真实 src/ipc.ts 走 Tauri 分支（invoke / listen），只换最底层的 @tauri-apps 模块。
// 断言命令名、参数名与载荷：Rust 样本必须原样到达调用方（缺字段就是没有这个键）。
import { describe, expect, it } from "vitest";
import { getDataHealth, getLocalUsage, getPanelState, onLocalUsageUpdated } from "./ipc";
import { dataHealthFixture, localScanFixture, panelStateFixture } from "./test/fixtures";
import { fakeEvents, routeInvoke, tauriMocks } from "./test/tauri";

describe("IPC 命令名与载荷", () => {
  it("getDataHealth → get_data_health，样本原样到达", async () => {
    routeInvoke({ get_data_health: () => dataHealthFixture.covered });
    const health = await getDataHealth();
    expect(tauriMocks().invoke).toHaveBeenNthCalledWith(1, "get_data_health");
    expect(health).toEqual(dataHealthFixture.covered);

    // 可空字段：键在、值是 null——不是 undefined，也不是被抹掉
    const monthly = health.accounts[1].monthly;
    expect(monthly).not.toBeNull();
    expect(Object.prototype.hasOwnProperty.call(monthly ?? {}, "last_success_at")).toBe(true);
    expect(monthly?.last_success_at).toBeNull();
    expect(monthly?.age_secs).toBeNull();
    // 没有月度来源的提供商：monthly 是 null
    expect(Object.prototype.hasOwnProperty.call(health.accounts[2], "monthly")).toBe(true);
    expect(health.accounts[2].monthly).toBeNull();
  });

  it("getLocalUsage → get_local_usage（参数 accountId），实测标记原样到达", async () => {
    routeInvoke({ get_local_usage: () => localScanFixture.coverage_ok.quiet_today });
    const stats = await getLocalUsage("acc-1");
    expect(tauriMocks().invoke).toHaveBeenNthCalledWith(1, "get_local_usage", {
      accountId: "acc-1",
    });
    expect(stats).toEqual(localScanFixture.coverage_ok.quiet_today);
    expect(stats.measured).toBe(true);
    expect(stats.today_tokens).toBe(0);
    // 没有输入的日子：命中率是 null（不知道），不是 0
    expect(stats.daily[0].cache_hit_rate).toBeNull();
    expect(stats.daily[6].cache_hit_rate).toBeNull();
  });

  it("getPanelState → get_panel_state，只在有值时才下发的键确实缺", async () => {
    routeInvoke({ get_panel_state: () => panelStateFixture });
    const panel = await getPanelState();
    expect(tauriMocks().invoke).toHaveBeenNthCalledWith(1, "get_panel_state");
    expect(panel).toEqual(panelStateFixture);
    const glm = panel.accounts.find((a) => a.account.name === "GLM 团队");
    expect(Object.prototype.hasOwnProperty.call(glm ?? {}, "monthly")).toBe(false);
    expect(glm?.monthly).toBeUndefined();
  });

  it("没登记的命令不会被悄悄吞掉", async () => {
    routeInvoke({});
    await expect(getDataHealth()).rejects.toThrow("测试没有准备命令 get_data_health");
  });
});

describe("IPC 事件", () => {
  it("onLocalUsageUpdated 监听 local-usage-updated；反注册后不再触发", async () => {
    const events = fakeEvents();
    const calls: unknown[][] = [];
    const unlisten = onLocalUsageUpdated((...args) => calls.push(args));
    await Promise.resolve();
    expect(tauriMocks().listen).toHaveBeenCalledWith(
      "local-usage-updated",
      expect.any(Function),
    );
    expect(events.listenerCount("local-usage-updated")).toBe(1);

    // 事件没有 payload：回调不带参数（不带 undefined 占位）
    events.emit("local-usage-updated", undefined);
    events.emit("local-usage-updated", { 意外: "载荷" });
    expect(calls).toEqual([[], []]);

    unlisten();
    expect(events.listenerCount("local-usage-updated")).toBe(0);
    events.emit("local-usage-updated");
    expect(calls.length).toBe(2);
  });
});
