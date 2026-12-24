// 「本地 Token 消耗」卡：Rust 真实扫描样本经 getLocalUsage()（invoke）进入真实组件。
// 只有覆盖完整时才显示实测 0，未确认的零值显示「—」。
import { render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import i18n from "../i18n";
import type { LocalUsageStats } from "../types";
import { getLocalUsage, getLocalUsagePreview } from "../ipc";
import { LocalUsageCard, localTokensText } from "./LocalUsageCard";
import { localScanFixture } from "../test/fixtures";
import { routeInvoke, tauriMocks } from "../test/tauri";

const t = (key: string, options?: Record<string, unknown>) => i18n.t(key, options);

beforeEach(async () => {
  await i18n.changeLanguage("zh");
});

describe("localTokensText（实测零规则）", () => {
  it("覆盖完整照常显示；覆盖不完整保留已知值，零用 —；缺省 / null 保持原样", () => {
    expect(localTokensText(0, true)).toBe("0");
    expect(localTokensText(0, false)).toBe("—");
    expect(localTokensText(450, false)).toBe("450");
    // 1.45 的双精度值略小于 1.45，一位小数显示为 1.4（不是五入）
    expect(localTokensText(1_460_000, false)).toBe("1.5M");
    // 旧版本后端 / 还没完成过扫描：没有实测标记，不替它下结论
    expect(localTokensText(0, null)).toBe("0");
    expect(localTokensText(0, undefined)).toBe("0");
    expect(localTokensText(450, null)).toBe("450");
  });
});

describe("本地 Token 消耗卡", () => {
  it("今日没有事件且覆盖完整：显示实测的 0，不提示不完整", async () => {
    routeInvoke({ get_local_usage: () => localScanFixture.coverage_ok.quiet_today });
    const stats = await getLocalUsage("acc-quiet");
    const { container } = render(<LocalUsageCard stats={stats} />);
    expect(tauriMocks().invoke).toHaveBeenNthCalledWith(1, "get_local_usage", {
      accountId: "acc-quiet",
    });
    expect(container.querySelector(".local-tokens")?.textContent).toBe("0");
    expect(container.textContent).toContain(t("localUsage.yesterday", { tokens: "900" }));
    expect(screen.queryByText(t("localUsage.partialHint"))).toBeNull();
  });

  it("覆盖完整且有事件：实测值", async () => {
    routeInvoke({ get_local_usage: () => localScanFixture.coverage_ok.active_today });
    const stats = await getLocalUsage("acc-active");
    const { container } = render(<LocalUsageCard stats={stats} />);
    expect(container.querySelector(".local-tokens")?.textContent).toBe("450");
    expect(screen.queryByText(t("localUsage.partialHint"))).toBeNull();
  });

  it("有来源没读到：保留已知数值，用可访问图标提示", async () => {
    routeInvoke({ get_local_usage: () => localScanFixture.partial.lower_bound });
    const stats = await getLocalUsage("acc-partial");
    const { container } = render(<LocalUsageCard stats={stats} />);
    expect(container.querySelector(".local-tokens")?.textContent).toBe("450");
    expect(container.textContent).toContain(t("localUsage.yesterday", { tokens: "900" }));
    expect(screen.getByRole("img", { name: t("localUsage.partialHint") })).toBeTruthy();
  });

  it("下界为 0：显示「—」而不是 0", () => {
    const stats: LocalUsageStats = {
      ...localScanFixture.partial.lower_bound,
      today_tokens: 0,
      yesterday_tokens: 0,
    };
    const { container } = render(<LocalUsageCard stats={stats} />);
    expect(container.querySelector(".local-tokens")?.textContent).toBe("—");
    expect(container.textContent).toContain(t("localUsage.yesterday", { tokens: "—" }));
  });

  it("没有实测标记的旧载荷（缺 measured 键）：按原样显示，不猜", () => {
    const legacy = { ...localScanFixture.coverage_ok.quiet_today } as Partial<LocalUsageStats>;
    delete legacy.measured;
    const { container } = render(<LocalUsageCard stats={legacy as LocalUsageStats} />);
    expect(container.querySelector(".local-tokens")?.textContent).toBe("0");
    expect(screen.queryByText(t("localUsage.partialHint"))).toBeNull();
  });

  it("首次扫描期间先显示已入账数据，结束后才显示实测 0", async () => {
    const saved = { ...localScanFixture.coverage_ok.quiet_today, last_scan_at: null, measured: false };
    routeInvoke({ get_local_usage_preview: () => ({ a: saved }) });
    const { container, rerender } = render(<LocalUsageCard stats={null} />);
    expect(screen.getByText(t("localUsage.title"))).toBeTruthy();
    expect(screen.getByRole("status").textContent).toBe("统计中…");
    expect(container.querySelector(".local-tokens")).toBeNull();
    const rows = await getLocalUsagePreview(["a"]);
    expect(tauriMocks().invoke).toHaveBeenCalledWith("get_local_usage_preview", { accountIds: ["a"] });
    rerender(<LocalUsageCard stats={{ ...rows.a, preview: true }} />);
    expect(container.querySelector(".local-tokens")?.textContent).toBe("—");
    expect(container.textContent).toContain(t("localUsage.yesterday", { tokens: "900" }));
    expect(screen.getByRole("status").textContent).toBe("统计中…");
    expect(container.querySelector(".local-usage-warning")).toBeNull();
    rerender(<LocalUsageCard stats={localScanFixture.coverage_ok.quiet_today} />);
    expect(screen.queryByRole("status")).toBeNull();
    expect(container.querySelector(".local-tokens")?.textContent).toBe("0");
  });

  it("读取失败或扫描没有有效结果时不隐藏卡片、不报零、不一直加载", () => {
    const { container, rerender } = render(<LocalUsageCard stats={undefined} />);
    expect(screen.getByRole("status").textContent).toBe("暂不可用");
    rerender(<LocalUsageCard stats={{ ...localScanFixture.coverage_ok.active_today, last_scan_at: null }} />);
    expect(screen.getByRole("status").textContent).toBe("暂不可用");
    expect(container.querySelector(".local-tokens")).toBeNull();
  });
});

it("keeps exact counts when changing account cards at billion scale", () => {
  const stats = { ...localScanFixture.coverage_ok.active_today, today_tokens: 1_014_841_036 };
  const { container, rerender } = render(<LocalUsageCard stats={stats} />);
  const amount = () => container.querySelector(".local-tokens");
  expect(amount()?.textContent).toBe("1.01B");
  expect(amount()?.getAttribute("title")).toBe("1014841036");
  rerender(<LocalUsageCard stats={{ ...stats, today_tokens: 152_563_731 }} />);
  expect(amount()?.textContent).toBe("152.6M");
  expect(amount()?.getAttribute("title")).toBe("152563731");
});

it("shows unresolved pairing as an estimate and keeps zero unknown", () => {
  const stats: LocalUsageStats = {
    ...localScanFixture.partial.lower_bound,
    ambiguous_pairing: true,
    yesterday_tokens: 0,
  };
  const { container } = render(<LocalUsageCard stats={stats} />);
  expect(container.querySelector(".local-tokens")?.textContent).toBe("≈450");
  expect(container.textContent).toContain(t("localUsage.yesterday", { tokens: "—" }));
  expect(screen.getByRole("img", { name: t("localUsage.pairingHint") })).toBeTruthy();
});
