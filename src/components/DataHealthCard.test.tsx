// 「数据来源与健康状态」卡：Rust 样本经真实 getDataHealth()（invoke）进入真实组件后的呈现。
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import i18n from "../i18n";
import type { DataHealth } from "../types";
import { localClock } from "../healthView";
import { DataHealthCard } from "./DataHealthCard";
import { dataHealthFixture, panelStateFixture } from "../test/fixtures";
import { fakeEvents, routeInvoke, tauriMocks } from "../test/tauri";

const NOW = dataHealthFixture.covered.now;
const CLOCK = localClock(NOW - 30);
const t = (key: string, options?: Record<string, unknown>) => i18n.t(key, options);

interface Row {
  label: string;
  badge: string;
  meta: string;
}

const rows = (scope: HTMLElement): Row[] =>
  Array.from(scope.querySelectorAll<HTMLElement>(".health-row")).map((row) => ({
    label: row.querySelector(".health-source")?.textContent ?? "",
    badge: row.querySelector(".health-badge")?.textContent ?? "",
    meta: row.querySelector(".health-row-meta")?.textContent ?? "",
  }));

const accountBlock = (scope: HTMLElement, name: string): HTMLElement => {
  const block = Array.from(scope.querySelectorAll<HTMLElement>(".health-account")).find(
    (item) => item.querySelector(".health-account-name")?.textContent === name,
  );
  if (block === undefined) throw new Error(`没有渲染账号「${name}」`);
  return block;
};

const figures = (scope: HTMLElement) =>
  Array.from(scope.querySelectorAll(".health-figure-value")).map((node) => node.textContent);

const kinds = (scope: HTMLElement) =>
  Array.from(scope.querySelectorAll<HTMLElement>(".health-kinds dt"))
    .map((dt) => [dt.textContent ?? "", dt.nextElementSibling?.textContent ?? ""] as const)
    .filter(([label]) => label !== "");

/** 本地来源行（卡片直属的那组，不含各账号的远端来源行） */
const localRows = (card: HTMLElement) =>
  Array.from(card.querySelectorAll<HTMLElement>(":scope > .health-rows .health-row")).map(
    (row) => ({
      label: row.querySelector(".health-source")?.textContent ?? "",
      badge: row.querySelector(".health-badge")?.textContent ?? "",
      meta: row.querySelector(".health-row-meta")?.textContent ?? "",
    }),
  );

const tauriInvokeCommands = () => tauriMocks().invoke.mock.calls.map((call) => call[0]);

/** 「本地日志」小标题旁的整轮状态徽标 */
const scanBadge = (card: HTMLElement) =>
  card.querySelector(".health-subhead .health-badge")?.textContent ?? "";

/** 展开卡片并等首批健康数据渲染完成 */
async function renderOpen(health: DataHealth) {
  routeInvoke({ get_data_health: () => health, refresh_now: () => panelStateFixture });
  const events = fakeEvents();
  const view = render(<DataHealthCard open onToggle={() => {}} />);
  await screen.findByText(t("dataHealth.remoteTitle"));
  return { ...view, events, card: view.container.querySelector<HTMLElement>(".health-card")! };
}

beforeEach(async () => {
  await i18n.changeLanguage("zh");
});

describe("数据来源与健康状态卡", () => {
  it("shows ZCode attribution counts and diagnostics in data health", async () => {
    await renderOpen({ ...dataHealthFixture.covered, zcode: {
      available: true, bindings: [], assigned_calls: 15, assigned_tokens: 500,
      unassigned_calls: 2, unassigned_tokens: 40, undo: null,
    } });
    expect(screen.getByText(t("zcode.assigned", { calls: "15", tokens: "500" }))).toBeTruthy();
    expect(screen.getByText(t("zcode.unassigned", { calls: "2", tokens: "40" }))).toBeTruthy();
    expect(screen.getByText(t("zcode.reason"))).toBeTruthy();
  });
  it("折叠时不读取；展开后经 get_data_health 取数并订阅三类事件；收起时退订", async () => {
    routeInvoke({ get_data_health: () => dataHealthFixture.covered });
    const events = fakeEvents();
    const view = render(<DataHealthCard open={false} onToggle={() => {}} />);
    expect(tauriInvokeCommands()).toEqual([]);
    expect(screen.getByRole("button", { expanded: false })).toBeTruthy();

    view.rerender(<DataHealthCard open onToggle={() => {}} />);
    await screen.findByText(t("dataHealth.remoteTitle"));
    expect(tauriInvokeCommands()).toEqual(["get_data_health"]);
    await Promise.resolve();
    expect(events.listenerCount("quota-updated")).toBe(1);
    expect(events.listenerCount("local-usage-updated")).toBe(1);
    expect(events.listenerCount("settings-changed")).toBe(1);

    view.rerender(<DataHealthCard open={false} onToggle={() => {}} />);
    expect(events.listenerCount("quota-updated")).toBe(0);
    expect(events.listenerCount("local-usage-updated")).toBe(0);
    expect(events.listenerCount("settings-changed")).toBe(0);
  });
  it("逐账号：适用的来源、最近成功时间、状态与备注（失败保留旧值）", async () => {
    const { card } = await renderOpen(dataHealthFixture.covered);
    expect(screen.getByText(t("dataHealth.title"))).toBeTruthy();
    // 样本里有登录态过期与刷新失败：整体徽标是「有来源读不到或刷新失败」
    expect(within(card).getByText(t("dataHealth.overall.degraded"))).toBeTruthy();

    const oauth = accountBlock(card, "工作号");
    expect(within(oauth).getByText("Kimi")).toBeTruthy();
    expect(within(oauth).getByText(t("dataHealth.caps", { caps: "官方额度 · 网页月度总量 · 会员等级" }))).toBeTruthy();
    expect(rows(oauth)).toEqual([
      { label: "官方额度", badge: "新鲜", meta: `30 秒前 · ${CLOCK}` },
      { label: "网页月度总量", badge: "未配置", meta: "" },
    ]);

    // 账号 1：配额刚刷新；月度是旧缓存的已过期数据、登录态失效 → 部分结果
    const kimi = accountBlock(card, "账号 1");
    expect(within(kimi).getByText(t("dataHealth.partialAccount"))).toBeTruthy();
    const [quota, monthly] = rows(kimi);
    expect(quota.badge).toBe("新鲜");
    expect(quota.meta).toContain(`刚刚 · ${localClock(NOW)}`);
    // 时间未知不编造（没有时间文案）；有旧数据所以不说「还没拿到过」，登录态过期与
    // 「来自旧版本缓存」都要说明
    expect(monthly).toEqual({
      label: "网页月度总量",
      badge: "已过期",
      meta: "网页登录态已过期，请更新网页凭证；最近一次刷新失败（凭证无效或已过期），显示的是上次成功的数据；数据时间未知（来自旧版本缓存）",
    });

    // DeepSeek：只有账户余额；GLM 团队号：刷新失败但旧值与旧的成功时间照常显示
    expect(rows(accountBlock(card, "DeepSeek"))).toEqual([
      { label: "账户余额", badge: "新鲜", meta: `30 秒前 · ${CLOCK}` },
    ]);
    const glm = rows(accountBlock(card, "GLM 团队"));
    expect(glm[0].badge).toBe("新鲜");
    expect(glm[0].meta).toBe(
      `30 秒前 · ${CLOCK} · 最近一次刷新失败（网络不可达），显示的是上次成功的数据`,
    );
    // 老账号：缓存已超出刷新周期
    const legacy = rows(accountBlock(card, "老账号"));
    expect(legacy[0].badge).toBe("已过期");
    expect(legacy[0].meta).toContain("7 分钟前");
  });

  it("本地日志齐全：整轮状态、各来源、未归属实测值、行分类", async () => {
    const { card } = await renderOpen(dataHealthFixture.covered);
    expect(within(card).getByText(t("dataHealth.local.scan.ok"))).toBeTruthy();
    expect(
      within(card).getByText(
        `上次扫描 30 秒前 · ${CLOCK} · 统计自 30 秒前 · ${CLOCK} 起`,
        { exact: false },
      ),
    ).toBeTruthy();

    const local = localRows(card);
    const byLabel = (label: string) => local.find((row) => row.label === label);
    // last_event_at 是毫秒：10:30 → 12:00:30 显示「1 小时前」
    expect(byLabel("Kimi CLI")).toMatchObject({
      badge: "正常",
      meta: expect.stringContaining("最近用量 1 小时前"),
    });
    expect(byLabel("Claude Code")?.badge).toBe("正常");
    expect(byLabel("额外目录 1")).toMatchObject({ badge: "未配置", meta: "" });
    expect(byLabel("Codex")?.badge).toBe("未安装");
    expect(byLabel("ZCode")?.badge).toBe("未安装");
    // 来源标签只有种类与序号，不含任何路径
    for (const row of local) expect(row.label).not.toMatch(/[\\/]/);

    // 未归属：覆盖完整 → 实测值，没有不可信提示（1450 的双精度值略小于 1.45 → 1.4K）
    expect(figures(card)).toEqual(["450", "1.4K", "1.4K", "6"]);
    expect(within(card).getByText(t("dataHealth.unassigned.period", { start: "2026-07-25", end: "2026-07-27" }))).toBeTruthy();
    expect(within(card).queryByText(t("dataHealth.local.partialNote"))).toBeNull();
    expect(card.textContent).not.toContain(t("dataHealth.unassigned.untrusted"));

    // 日志行分类：本轮与累计分开
    const listed = kinds(card);
    expect(listed).toEqual([
      [t("dataHealth.lineKinds.usage"), "本轮 4 · 累计 7"],
      [t("dataHealth.lineKinds.nonUsage"), "本轮 1 · 累计 1"],
      [t("dataHealth.lineKinds.unassignedEvents"), "本轮 3"],
      [t("dataHealth.lineKinds.partialTails"), "本轮 1"],
      [t("dataHealth.lineKinds.duplicates"), "本轮 1 · 累计 1"],
      [t("dataHealth.lineKinds.unrecognized"), "本轮 2 · 累计 2"],
    ]);
    expect(
      within(card).getByText(`${t("dataHealth.unrecognized.invalid_json")} 1 · ${t("dataHealth.unrecognized.missing_time")} 1`),
    ).toBeTruthy();
  });

  it("有来源读不到：部分结果、数字是下界、不可信提示、其余来源照常", async () => {
    const { card } = await renderOpen(dataHealthFixture.partial);
    expect(scanBadge(card)).toBe(t("dataHealth.local.scan.partial"));
    expect(within(card).getByText(t("dataHealth.local.partialNote"))).toBeTruthy();
    expect(figures(card)).toEqual(["≥450", "≥1.4K", "≥1.4K", "≥6"]);
    expect(card.textContent).toContain(t("dataHealth.unassigned.untrusted"));

    const unreachable = localRows(card).find((row) => row.badge === "不可达");
    expect(unreachable).toEqual({
      label: "额外目录 1",
      badge: "不可达",
      meta: "本轮没读到，既有进度保留，下次续扫",
    });
    // 读得到的来源照常出数
    expect(localRows(card).find((row) => row.label === "Kimi CLI")?.badge).toBe("正常");
  });

  it("从未扫描：没有每轮数字，未归属显示「—」而不是 0", async () => {
    const never: DataHealth = {
      ...dataHealthFixture.covered,
      local: {
        ...dataHealthFixture.covered.local,
        state: "never",
        last_scan_at: null,
        first_scan_at: null,
        sources: [],
        unassigned: {
          today_tokens: 0,
          week_tokens: 0,
          retained_tokens: 0,
          events: 0,
          period_start_date: null,
          period_end_date: "2026-07-27",
          measured: false,
        },
      },
      local_state: "never",
    };
    const { card } = await renderOpen(never);
    expect(scanBadge(card)).toBe(t("dataHealth.local.scan.never"));
    expect(within(card).getByText(t("dataHealth.local.neverScanned"))).toBeTruthy();
    expect(figures(card)).toEqual(["—", "—", "—", "—"]);
    expect(card.textContent).toContain(t("dataHealth.unassigned.empty"));
    // 每轮数字不显示：只给累计
    const listed = kinds(card);
    expect(listed[0][1]).toBe("累计 7");
    expect(listed[2][1]).toBe(t("dataHealth.lineKinds.seeUnassigned"));
    expect(listed[3][1]).toBe(t("dataHealth.lineKinds.afterScan"));
  });

  it("读取失败给出提示；「立即刷新」走 refresh_now 后重新取数", async () => {
    routeInvoke({
      // 与 Tauri 一致：后端报错时 invoke 以字符串拒绝
      get_data_health: () => {
        throw "凭据管理器不可用";
      },
      refresh_now: () => panelStateFixture,
    });
    render(<DataHealthCard open onToggle={() => {}} />);
    expect(await screen.findByText(t("dataHealth.loadError", { error: "凭据管理器不可用" }))).toBeTruthy();
    expect(screen.queryByText(t("dataHealth.remoteTitle"))).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: t("dataHealth.refresh") }));
    // 读取仍然失败：错误提示保留，但刷新命令与随后的重拉都已发出
    await waitFor(() =>
      expect(tauriInvokeCommands()).toEqual([
        "get_data_health",
        "refresh_now",
        "get_data_health",
      ]),
    );
    expect(screen.getByText(t("dataHealth.loadError", { error: "凭据管理器不可用" }))).toBeTruthy();
  });

  it("任一相关事件到达即重拉健康快照", async () => {
    const { events } = await renderOpen(dataHealthFixture.covered);
    await Promise.resolve();
    expect(tauriInvokeCommands()).toEqual(["get_data_health"]);
    await act(async () => {
      events.emit("local-usage-updated");
    });
    expect(tauriInvokeCommands().length).toBe(2);
    await act(async () => {
      events.emit("quota-updated", panelStateFixture);
      events.emit("settings-changed");
    });
    expect(tauriInvokeCommands().length).toBe(4);
  });

  it("英文界面", async () => {
    await i18n.changeLanguage("en");
    const { card } = await renderOpen(dataHealthFixture.partial);
    expect(screen.getByText("Data sources & health")).toBeTruthy();
    const glm = rows(accountBlock(card, "GLM 团队"));
    expect(glm[0]).toMatchObject({ badge: "Fresh" });
    expect(glm[0].meta).toBe(
      `30s ago · ${CLOCK} · Last refresh failed (Network unreachable); showing the last successful data`,
    );
    const kimi = accountBlock(card, "账号 1");
    expect(within(kimi).getByText("Partial result")).toBeTruthy();
    expect(card.textContent).not.toContain("；");
    expect(figures(card)[0]).toBe("≥450");
  });

  it("乱序成功：第二次请求先显示新值后，第一次旧快照迟到不得覆盖", async () => {
    const first = deferred<DataHealth>();
    const second = deferred<DataHealth>();
    let calls = 0;
    tauriMocks().invoke.mockImplementation((cmd) => {
      if (cmd !== "get_data_health") throw new Error(`未准备命令 ${cmd}`);
      calls += 1;
      return calls === 1 ? first.promise : second.promise;
    });
    const events = fakeEvents();
    const view = render(<DataHealthCard open onToggle={() => {}} />);
    await waitFor(() => expect(calls).toBe(1));

    await act(async () => {
      events.emit("quota-updated", panelStateFixture);
    });
    await waitFor(() => expect(calls).toBe(2));
    const newer = withUnassignedToday(880);
    await act(async () => {
      second.resolve(newer);
    });
    const card = view.container.querySelector<HTMLElement>(".health-card")!;
    expect(figures(card)[0]).toBe("880");

    await act(async () => {
      first.resolve(withUnassignedToday(450));
    });
    expect(figures(card)[0], "迟到的旧快照不得覆盖新值").toBe("880");
  });

  it("乱序失败：旧请求迟到 reject 不盖错误提示；最新请求失败仍正常提示", async () => {
    const first = deferred<DataHealth>();
    const second = deferred<DataHealth>();
    const third = deferred<DataHealth>();
    let calls = 0;
    tauriMocks().invoke.mockImplementation((cmd) => {
      if (cmd !== "get_data_health") throw new Error(`未准备命令 ${cmd}`);
      calls += 1;
      return calls === 1 ? first.promise : calls === 2 ? second.promise : third.promise;
    });
    const events = fakeEvents();
    const view = render(<DataHealthCard open onToggle={() => {}} />);
    await waitFor(() => expect(calls).toBe(1));

    await act(async () => {
      events.emit("local-usage-updated");
    });
    await waitFor(() => expect(calls).toBe(2));
    await act(async () => {
      second.resolve(withUnassignedToday(880));
    });
    const card = view.container.querySelector<HTMLElement>(".health-card")!;
    expect(figures(card)[0]).toBe("880");

    await act(async () => {
      first.reject("旧请求超时");
    });
    expect(screen.queryByText(t("dataHealth.loadError", { error: "旧请求超时" }))).toBeNull();
    expect(figures(card)[0]).toBe("880");

    await act(async () => {
      events.emit("settings-changed");
    });
    await waitFor(() => expect(calls).toBe(3));
    await act(async () => {
      third.reject("最新请求失败");
    });
    expect(screen.getByText(t("dataHealth.loadError", { error: "最新请求失败" }))).toBeTruthy();
  });

  it("关闭再打开后，关闭前发出的旧请求才返回不得覆盖新快照", async () => {
    const beforeClose = deferred<DataHealth>();
    const afterReopen = deferred<DataHealth>();
    let calls = 0;
    tauriMocks().invoke.mockImplementation((cmd) => {
      if (cmd !== "get_data_health") throw new Error(`未准备命令 ${cmd}`);
      calls += 1;
      return calls === 1 ? beforeClose.promise : afterReopen.promise;
    });
    const view = render(<DataHealthCard open onToggle={() => {}} />);
    await waitFor(() => expect(calls).toBe(1));
    view.rerender(<DataHealthCard open={false} onToggle={() => {}} />);
    view.rerender(<DataHealthCard open onToggle={() => {}} />);
    await waitFor(() => expect(calls).toBe(2));

    await act(async () => {
      afterReopen.resolve(withUnassignedToday(990));
    });
    const card = view.container.querySelector<HTMLElement>(".health-card")!;
    expect(figures(card)[0]).toBe("990");

    await act(async () => {
      beforeClose.resolve(withUnassignedToday(120));
    });
    expect(figures(card)[0], "重开后旧请求返回不得回写").toBe("990");
  });
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function withUnassignedToday(todayTokens: number): DataHealth {
  const base = dataHealthFixture.covered;
  return {
    ...base,
    local: {
      ...base.local,
      unassigned: { ...base.local.unassigned, today_tokens: todayTokens },
    },
  };
}
