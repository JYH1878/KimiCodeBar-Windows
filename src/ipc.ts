/// <reference types="vite/client" />

// 前端 ↔ 后端 IPC 封装。
// 命令名为架构方钉死的契约：get_panel_state / refresh_now / open_settings；
// 后端状态变化时广播事件 quota-updated（payload 为 PanelState JSON）。
// 纯浏览器开发（无 window.__TAURI_INTERNALS__）时走内置 mock，便于脱离后端独立开发。

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { decodeHistory, type History } from "./historyBuffer";
import type {
  Account,
  AccountProvider,
  AppSettings,
  GeneralSettings,
  CredentialStatus,
  DailyUsage,
  DataHealth,
  DeepSeekBalance,
  DeviceLoginState,
  HistoryPoint,
  LocalUsageStats,
  MonthlyInfo,
  PanelState,
  UpdateInfo,
  RetentionDays,
  StatisticsChoices,
  StatisticsCleanupPreview,
  StatisticsCleanupScope,
  StatisticsDimension,
  StatisticsFilter,
  StatisticsFormat,
  StatisticsOverview,
  StatisticsPage,
  StatisticsPolicy,
  StatisticsReceipt,
  StatisticsSnapshot,
  UsageHistoryFilter,
  UsageHistoryPage,
  WidgetLayout,
  WidgetState,
} from "./types";
import { mockDataHealth } from "./healthMock";
import type { ZcodeAttributionStatus, ZcodeBackfillPreview, ZcodeBackfillScope, ZcodeChannel } from "./types";

/** 是否在 Tauri 运行时内（纯浏览器 vite dev 时为 false，走 mock 数据）。
 *  注意：Tauri v2 只在 withGlobalTauri=true 时注入 window.__TAURI__，
 *  恒定存在的是 __TAURI_INTERNALS__（IPC 初始化脚本注入），探测必须用它。 */

export const isTauri = "__TAURI_INTERNALS__" in window;
/** 与后端的预设白名单对应。 */
export const BACKGROUND_PRESETS = ["night", "aurora", "violet", "ember", "glass"];

// mock 的重置时间写成相对当前时间的未来值，倒计时展示更真实
const MOCK_WEEKLY_RESET = new Date(Date.now() + 3 * 24 * 3600 * 1000).toISOString();
const MOCK_FIVE_HOUR_RESET = new Date(Date.now() + 2 * 3600 * 1000).toISOString();
const MOCK_MONTHLY_RESET = new Date(Date.now() + 12 * 24 * 3600 * 1000).toISOString();

/** 浏览器 mock 的月度总量假数据：总 15.07%（Kimi 11.12% + Code 3.95%） */
const MOCK_MONTHLY: MonthlyInfo = {
  total_pct: 15.07,
  kimi_pct: 11.12,
  code_pct: 3.95,
  reset_time: MOCK_MONTHLY_RESET,
};

/** 浏览器 mock 的账号列表（两个 Kimi 账号 + 一个 DeepSeek 账号 + 一个 GLM 账号，便于调试翻页与各提供商页） */
const mockZcodeSample = !isTauri && new URLSearchParams(location.search).get("zcode") === "sample";
const MOCK_ACCOUNTS: Account[] = [
  { id: "mock-acc-1", name: "账号 1", login_method: "api_key", provider: "kimi" },
  { id: "mock-acc-2", name: "演示号", login_method: "oauth", provider: "kimi" },
  { id: "mock-acc-3", name: "DeepSeek 演示", login_method: "api_key", provider: "deepseek" },
  { id: "mock-acc-4", name: mockZcodeSample ? "GLM Demo" : "GLM 演示", login_method: "api_key", provider: "glm",
    ...(!mockZcodeSample && { glm_team: true, glm_org: "org-demo", glm_project: "proj-demo" }) },
];

/** 浏览器 mock 的 DeepSeek 余额假数据（标注：仅浏览器 dev 用，真实数据来自接口/缓存） */
const MOCK_DEEPSEEK_BALANCE = {
  is_available: true,
  currency: "CNY",
  total_balance: 12.34,
  granted_balance: 2.0,
  topped_up_balance: 10.34,
};

/** 浏览器开发用的 mock 面板状态：个人 Kimi 展示五小时和月度，
 *  演示号模拟"无效 token"——缓存数据照显 + 错误横幅，托盘不变红 */
const MOCK_STATE: PanelState = {
  loading: false,
  accounts: [
    {
      account: MOCK_ACCOUNTS[0],
      credential: true,
      quota: {
        five_hour: {
          used: 64,
          limit: 100,
          remaining: 36,
          reset_time: MOCK_FIVE_HOUR_RESET,
          percent_remaining: 36,
        },
        membership_level: "LEVEL_INTERMEDIATE",
        booster: {
          enabled: false,
          balance_yuan: 0,
          monthly_charge_limit_enabled: false,
        },
      },
      fetched_at: Math.floor(Date.now() / 1000),
      error: null,
      low_warning: false,
      // 月度卡也在浏览器 mock 下展示，便于脱离后端调试分段条
      monthly: MOCK_MONTHLY,
      monthly_live: true,
      monthly_sampled_at: Math.floor(Date.now() / 1000),
      estimates: [{
        kind: "monthly", sampled_at: Math.floor(Date.now() / 1000),
        reset: Math.floor(Date.parse(MOCK_MONTHLY_RESET) / 1000),
        remaining_pct: 84.93, span_seconds: 0, sample_count: 1,
        rate_pph: null, daily_budget_pct: 84.93 / 12, exhaust_at: null, before_reset: false,
      }],
      monthly_error: null,
    },
    {
      account: MOCK_ACCOUNTS[1],
      credential: true,
      quota: {
        five_hour: {
          used: 950,
          limit: 1000,
          remaining: 50,
          reset_time: MOCK_FIVE_HOUR_RESET,
          percent_remaining: 5,
        },
      },
      fetched_at: Math.floor(Date.now() / 1000) - 3600,
      error: "凭证无效或已过期，请在设置中重新配置",
      // 拉取失败的账号不算低额（GOAL 拍板）：缓存剩 5% 也不标红
      low_warning: false,
      monthly_error: "月度数据刷新失败",
    },
    {
      account: MOCK_ACCOUNTS[2],
      credential: true,
      // DeepSeek 账号：Kimi 字段为空，余额挂在 deepseek_balance
      quota: null,
      fetched_at: Math.floor(Date.now() / 1000),
      error: null,
      low_warning: false,
      deepseek_balance: MOCK_DEEPSEEK_BALANCE,
    },
    {
      account: MOCK_ACCOUNTS[3],
      credential: true,
      // GLM 账号：额度映射进 KimiQuota 契约（以 100 为总量合成的百分比口径），无月度/Booster
      quota: {
        weekly: {
          used: 61,
          limit: 100,
          remaining: 39,
          reset_time: MOCK_WEEKLY_RESET,
          percent_remaining: 39,
        },
        five_hour: {
          used: 42.5,
          limit: 100,
          remaining: 57.5,
          reset_time: MOCK_FIVE_HOUR_RESET,
          percent_remaining: 57.5,
        },
        membership_level: "pro",
      },
      fetched_at: Math.floor(Date.now() / 1000),
      error: null,
      low_warning: false,
    },
  ],
};

/** 浏览器演示：full 复核 100% 与空条，total 复核总额卡的同一剩余口径。 */
function mockPanelState(): PanelState {
  const variant = new URLSearchParams(window.location.search).get("mock");
  if (variant === "no-accounts") return { loading: false, accounts: [] };
  if (variant?.startsWith("quota-")) {
    const now = Math.floor(Date.now() / 1000);
    const risk = variant === "quota-risk";
    const sparse = variant === "quota-sparse";
    const reset = now + 3 * 3600;
    const first = MOCK_STATE.accounts[0];
    const detail = { used: 80, remaining: 20, limit: 100, percent_remaining: 20, reset_time: new Date(reset * 1000).toISOString() };
    const sample = {
      kind: "five_hour" as const, reset, sampled_at: now, remaining_pct: 20,
      sample_count: sparse ? 2 : 7, span_seconds: sparse ? 300 : 1800,
      rate_pph: sparse ? null : 10, exhaust_at: sparse ? null : now + (risk ? 18 * 60 : 4 * 3600), before_reset: risk,
    };
    return {
      loading: false,
      accounts: [{
        ...first, fetched_at: now, quota: { ...first.quota, five_hour: detail },
        estimates: [sample, ...(first.estimates ?? [])],
        recovered_at: variant === "quota-recovered" ? now - 60 : undefined,
      }, ...MOCK_STATE.accounts.slice(1).map((account) => ({ ...account, fetched_at: now }))],
    };
  }
  if (variant?.startsWith("ds-")) {
    const balance: DeepSeekBalance = {
      ...MOCK_DEEPSEEK_BALANCE,
      availability_reported: true,
      total_balance_reported: true,
    };
    if (variant === "ds-usd" || variant === "ds-eur") balance.currency = variant === "ds-usd" ? "USD" : "EUR";
    if (variant === "ds-legacy-usd") {
      balance.currency = "USD";
      delete balance.availability_reported;
      delete balance.total_balance_reported;
    }
    if (variant === "ds-missing") balance.total_balance_reported = false;
    if (variant === "ds-zero" || variant === "ds-unavailable") {
      balance.total_balance = 0;
      balance.granted_balance = 0;
      balance.topped_up_balance = 0;
    }
    if (variant === "ds-equal") balance.total_balance = 5;
    if (variant === "ds-low") balance.total_balance = 4.99;
    if (variant === "ds-unavailable") {
      balance.is_available = false;
    }
    return {
      ...MOCK_STATE,
      accounts: MOCK_STATE.accounts.map((account, index) => index !== 2 ? account : {
        ...account,
        low_warning: variant === "ds-low" || variant === "ds-unavailable",
        deepseek_balance: balance,
      }),
    };
  }
  if (variant !== "full" && variant !== "total") return MOCK_STATE;
  const first = MOCK_STATE.accounts[0];
  const quota = first.quota;
  if (quota?.five_hour == null) return MOCK_STATE;
  const fiveHour = quota.five_hour;
  const withTotal = variant === "total"
    ? { ...quota, total: { used: 1000, limit: 2000, remaining: 1000, percent_remaining: 50 } }
    : quota;
  return {
    ...MOCK_STATE,
    accounts: [
      {
        ...first,
        quota: variant === "full"
          ? {
              ...quota,
              five_hour: { ...fiveHour, used: 0, remaining: fiveHour.limit, percent_remaining: 100 },
            }
          : withTotal,
      },
      ...MOCK_STATE.accounts.slice(1),
    ],
  };
}

/** 获取面板状态（含缓存配额，断网也可立即渲染） */
export async function getPanelState(): Promise<PanelState> {
  if (!isTauri) {
    const panel = mockPanelState();
    const byId = new Map(panel.accounts.map((row) => [row.account.id, row]));
    return { ...panel, accounts: mockDb.accounts.flatMap((account) => {
      const row = byId.get(account.id);
      return row ? [{ ...row, account }] : [];
    }) };
  }
  return invoke<PanelState>("get_panel_state");
}

/** 推送前端实测的面板内容高度（逻辑像素），后端据此自适应窗口高度；
 *  animate=false（减少动态模式）时后端瞬时到位，否则走 250ms 缓动动画；
 *  浏览器 mock 为空操作；失败静默（高度校准失败不影响功能） */
export function setPanelContentHeight(height: number, animate: boolean): void {
  if (!isTauri) return;
  invoke("set_panel_content_height", { height, animate }).catch(() => {});
}

/** 立即刷新一次配额，返回最新面板状态 */
export async function refreshNow(startupRevision?: number): Promise<PanelState> {
  if (!isTauri) {
    // 模拟网络延迟，便于调试加载态
    await new Promise((resolve) => setTimeout(resolve, 500));
    return getPanelState();
  }
  return startupRevision === undefined
    ? invoke<PanelState>("refresh_now")
    : invoke<PanelState>("refresh_now", { startupRevision });
}

/** 隐藏顶层窗口不一定会隐藏 WebView2。只在读到原生隐藏时暂停装饰动画。 */
export function onPanelVisibility(apply: (visible: boolean) => void) {
  if (!isTauri) return;
  let alive = true;
  let unlisten: (() => void) | undefined;
  let revision = 0;
  const resume = () => {
    revision++;
    apply(true);
  };
  const watch = async () => {
    // Use the same read-only command as Window.isVisible without loading
    // the complete window management module in each panel document.
    const label = "main";
    const sync = async () => {
      if (!alive) return;
      resume();
      const request = revision;
      const visible = await invoke<boolean>("plugin:window|is_visible", { label }).catch(() => true);
      if (request === revision && visible === false) {
        apply(false);
      }
    };
    // 先订阅再查初值，覆盖冷开、重载和注册期间的显隐变化。
    const off = await listen("panel-visibility", sync, { target: { kind: "Window", label } });
    if (!alive) return off();
    unlisten = off;
    await sync();
  };
  window.addEventListener("focus", resume);
  void watch().catch(() => { if (alive) resume(); });
  return () => {
    alive = false;
    window.removeEventListener("focus", resume);
    resume();
    // Tauri 的注销函数也可能返回 Promise，文档销毁时通道可能已断开。
    void Promise.resolve(unlisten?.()).catch(() => {});
  };
}

/** 打开设置窗口；section 指定定位分区（如 "account-add" 定位到账号添加表单） */
export async function openSettings(section?: string): Promise<void> {
  if (!isTauri) {
    console.info(`[mock] open_settings section=${section ?? ""}`);
    return;
  }
  return invoke<void>("open_settings", { section: section ?? null });
}

/**
 * 订阅设置页定位请求（settings-navigate 事件，payload 为分区名；
 * 面板「+」页等入口借此让设置页定位到指定表单）。
 * 返回反注册函数，供组件卸载时调用。
 */
export function onSettingsNavigate(cb: (section: string) => void): () => void {
  if (!isTauri) {
    return () => {};
  }
  let unlisten: (() => void) | null = null;
  let cancelled = false;
  listen<string>("settings-navigate", (event) => {
    if (!cancelled) cb(event.payload);
  }).then((fn) => {
    if (cancelled) fn();
    else unlisten = fn;
  });
  return () => {
    cancelled = true;
    unlisten?.();
  };
}

/**
 * 订阅后端推送的面板状态更新（quota-updated 事件）。
 * 返回反注册函数，供组件卸载时调用。
 */
export function onQuotaUpdated(cb: (state: PanelState) => void): () => void {
  if (!isTauri) {
    // 浏览器 mock 没有后端推送，返回空的反注册函数
    return () => {};
  }
  let unlisten: (() => void) | null = null;
  // listen 异步完成注册；若组件在注册完成前卸载，用 cancelled 标记兜底反注册
  let cancelled = false;
  listen<PanelState>("quota-updated", (event) => {
    if (!cancelled) cb(event.payload);
  }).then((fn) => {
    if (cancelled) fn();
    else unlisten = fn;
  });
  return () => {
    cancelled = true;
    unlisten?.();
  };
}

// ============ 用量趋势（本地历史采样，纯事实不预测）============

/**
 * 获取本地累积的历史采样点（每次成功刷新记录一条，百分比为"已用"语义）。
 * 浏览器 mock 生成近 24 小时、每 10 分钟一个点的合成数据（必然跨本地零点）：
 * weekly 从 20 单调爬升到 65（跨零点 + 单调递增 → 详情页「今日已用占周配额」行
 * 算出正的当日增量）；five_hour 呈锯齿波（模拟 5 小时窗口到期重置），
 * monthly 从 14 缓升到 15。
 * DeepSeek 账号与真实后端一致不写历史 → 返回空数组（详情页该行不渲染）。
 */
export async function getUsageHistory(accountId: string): Promise<History> {
  if (!isTauri) {
    if (accountId === "mock-acc-3") return [];
    const nowSec = Math.floor(Date.now() / 1000);
    if (new URLSearchParams(window.location.search).get("trend") === "edges") {
      return [
        { t: nowSec - 23 * 3600, weekly: 0, five_hour: null },
        { t: nowSec - 22 * 3600, weekly: 12.5, five_hour: 0 },
        { t: nowSec - 40 * 60, weekly: null, five_hour: 22 },
        { t: nowSec - 10 * 60, weekly: 20, five_hour: 25 },
      ];
    }
    const points: HistoryPoint[] = [];
    // 每十分钟一次采样，中间跳过一段以复核真实空档的显示和命中测试。
    for (let i = 0; i <= 144; i++) {
      if (i >= 45 && i <= 85) continue;
      const ratio = i / 144;
      // 5 小时窗口 = 30 个点一个周期：周期内爬升、到顶骤降回起点（锯齿）
      const phase = (i % 30) / 30;
      points.push({
        t: nowSec - 24 * 3600 + i * 600,
        weekly: Math.min(100, 20 + 45 * ratio),
        five_hour: Math.min(100, 8 + 80 * phase + Math.sin(i / 5) * 2),
        monthly: 14 + ratio,
      });
    }
    return points;
  }
  const reply = await invoke<ArrayBuffer | number[] | HistoryPoint[]>("get_usage_history", {
    accountId, format: "f64le-v1",
  });
  return decodeHistory(reply);
}

// ============ 本地 Token 消耗统计（扫描 wire.jsonl，不依赖 API）============

/**
 * 浏览器 mock 的本地 token 统计：按账号返回明显不同的三份数字（归属联调用，
 * 翻两页数字必须不同；DeepSeek 账号页也显示此卡故同样有一份）。
 * daily 日期按本地时区生成（与后端 YYYY-MM-DD 契约一致），末位即今日。
 */
const MOCK_LOCAL_USAGE: Record<string, { today: number; yesterday: number; amounts: number[]; byModel: { model: string; tokens: number }[]; cacheRates?: (number | null)[] }> = {
  "mock-acc-1": {
    today: 128400,
    yesterday: 96200,
    amounts: [42300, 58700, 31200, 88900, 76400, 96200, 128400],
    // kimi-code/kimi-for-coding 演示 K2.8 展示名映射
    byModel: [
      { model: "kimi-code/k3", tokens: 406000 },
      { model: "kimi-code/kimi-for-coding", tokens: 128000 },
    ],
    // 演示缓存命中率：今日 0.97，部分天有值、零消耗/无输入天为 null
    cacheRates: [null, 0.94, 0.96, null, 0.95, 0.97, 0.97],
  },
  "mock-acc-2": {
    today: 21500,
    yesterday: 47800,
    amounts: [66000, 51200, 73400, 28900, 41500, 47800, 21500],
    byModel: [{ model: "kimi-code/k3-256k", tokens: 21500 }],
  },
  "mock-acc-3": {
    today: 8300,
    yesterday: 12600,
    amounts: [9800, 15200, 7400, 21000, 16900, 12600, 8300],
    byModel: [{ model: "deepseek-v4-flash", tokens: 8300 }],
  },
};

/** 由 mock 配置生成一份 LocalUsageStats（amounts 末位即今日；last_event_at 演示"当前活跃"） */
function mockLocalUsage(accountId: string): LocalUsageStats {
  const pad = (n: number) => String(n).padStart(2, "0");
  const mock = MOCK_LOCAL_USAGE[accountId] ?? { today: 0, yesterday: 0, amounts: [0, 0, 0, 0, 0, 0, 0], byModel: [] };
  const daily: DailyUsage[] = mock.amounts.map((tokens, i) => {
    const d = new Date(Date.now() - (6 - i) * 24 * 3600 * 1000);
    return {
      date: `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`,
      tokens,
      // 命中率样例：mock-acc-1 部分天有值；其余账号无 cacheRates 恒 null
      cache_hit_rate: mock.cacheRates?.[i] ?? null,
    };
  });
  return {
    today_tokens: mock.today,
    yesterday_tokens: mock.yesterday,
    daily,
    by_model: mock.byModel,
    last_scan_at: Math.floor(Date.now() / 1000),
    last_event_at: Date.now(),
    // 演示：账号 1 给非空速率，其余账号无 step.end 数据为 null
    recent_output_tok_per_sec: accountId === "mock-acc-1" ? 12.5 : null,
    today_cache_hit_rate: mock.cacheRates?.[6] ?? null,
    // 浏览器 mock 视为覆盖完整（真实值由后端按本轮扫描的来源状态给出）
    measured: true,
  };
}

/** 获取本地 token 消耗统计（按账号归属：后端扫描 wire.jsonl 按 CLI 凭证归到各账号） */
export async function getRecentUsage(): Promise<import("./types").RecentUsageSnapshot> {
  if (isTauri) return invoke("get_recent_usage");
  return { measured: true, rows: [
    { source: "kimi", account: "mock-acc-1", model: "kimi-for-coding", today: 65000, yesterday: 22000, week: 241000 },
    { source: "zcode", account: "unassigned", model: "glm-5", today: 7000, yesterday: 0, week: 80000 },
  ] };
}

export async function getLocalUsage(accountId: string): Promise<LocalUsageStats> {
  if (!isTauri) return mockLocalUsage(accountId);
  return invoke<LocalUsageStats>("get_local_usage", { accountId });
}

export async function getLocalUsagePreview(accountIds: string[]): Promise<Record<string, LocalUsageStats>> {
  if (!isTauri || accountIds.length === 0) return {};
  return invoke<Record<string, LocalUsageStats>>("get_local_usage_preview", { accountIds });
}

// ============ 数据来源与健康状态 ============

/**
 * 获取「数据来源与健康状态」快照（设置页用）：各账号适用的来源与上次成功时间、
 * 本地日志各来源的扫描状态、未归属与未识别汇总。不含路径、密钥或错误原文。
 * 浏览器 mock 按 ?mock=health-partial / health-never / health-stale 切换场景
 */
export async function getDataHealth(): Promise<DataHealth> {
  if (!isTauri) return { ...mockDataHealth(), zcode: mockZcodeAttribution() };
  return invoke<DataHealth>("get_data_health");
}

function mockZcodeAttribution(): ZcodeAttributionStatus {
  return {
    available: mockZcodeSample, bindings: [], undo: null,
    assigned_calls: mockZcodeSample ? 240 : 0, assigned_tokens: mockZcodeSample ? 1240000 : 0,
    unassigned_calls: mockZcodeSample ? 382 : 0, unassigned_tokens: mockZcodeSample ? 9578410 : 0,
  };
}

export async function acknowledgeZcodeNotices(): Promise<void> {
  if (isTauri) return invoke("acknowledge_zcode_notices");
}

export async function getZcodeStatus(): Promise<import("./types").ZcodeAttributionStatus> {
  if (isTauri) return invoke("get_zcode_status");
  return (await getDataHealth()).zcode ?? {
    available: false, bindings: [], assigned_calls: 0, assigned_tokens: 0,
    unassigned_calls: 0, unassigned_tokens: 0, undo: null,
  };
}

export async function setZcodeBinding(channel: ZcodeChannel, account: string | null, createOnly = false): Promise<void> {
  return invoke("set_zcode_binding", { channel, account, createOnly });
}

export async function previewZcodeBackfill(scope: ZcodeBackfillScope): Promise<ZcodeBackfillPreview> {
  if (mockZcodeSample) {
    return { token: "sample", calls: 320, tokens: 1044000, workflow_calls: 275, unmatched_calls: 4 };
  }
  return invoke("preview_zcode_backfill", { scope });
}

export async function applyZcodeBackfill(scope: ZcodeBackfillScope, token: string): Promise<number> {
  return invoke("apply_zcode_backfill", { scope, token });
}

export async function undoZcodeBackfill(token: string): Promise<number> {
  return invoke("undo_zcode_backfill", { token });
}

/**
 * 订阅本地扫描完成通知（local-usage-updated）。已提交的清理另使旧会话页失效。
 * v1.13.0 起刷新结果不再等本地扫描：扫描在 quota-updated 之后才结算出新结果时补发本事件，
 * 面板据此重拉本地统计。返回反注册函数，供组件卸载时调用。
 */
export function onLocalUsageUpdated(cb: () => void, onCleanup?: () => void): () => void {
  if (!isTauri) {
    // 浏览器 mock 没有后端推送，返回空的反注册函数
    return () => {};
  }
  let unlisten: (() => void) | null = null;
  // 与 onQuotaUpdated 相同的兜底：注册完成前卸载也能正确反注册
  let cancelled = false;
  listen("local-usage-updated", (event) => {
    if (cancelled) return;
    if (event.payload === "history-cleared") onCleanup?.();
    cb();
  }).then((fn) => {
    if (cancelled) fn();
    else unlisten = fn;
  });
  return () => {
    cancelled = true;
    unlisten?.();
  };
}

/**
 * 导出用量报告：后端汇总本地统计与历史采样写入文件并自动打开所在目录，返回目录路径。
 * 失败抛中文错误原样透传；浏览器 mock 返回固定假路径
 */
export async function exportUsageReport(): Promise<string> {
  if (!isTauri) {
    return "C:\\Users\\demo\\AppData\\Roaming\\KimiCodeBar\\usage-report";
  }
  return invoke<string>("export_usage_report");
}

// ============ 悬浮球（issue #58，widget.html 入口专用）============

/** Browser-only fixtures for the widget IPC snapshot. */
const MOCK_WIDGET_EMPTY: WidgetState = {
  has_data: false,
  account_name: "",
  account_kind: "quota",
  multiple_accounts: false,
  freshness: "empty",
  updated_at: null,
  five_hour_pct: null,
  five_hour_reset_at: null,
  weekly_pct: null,
  weekly_reset_at: null,
  center_metric: null,
  center_pct: null,
  warn_threshold_pct: 20,
  balance: null,
  balance_currency: null,
  balance_status: null,
};

const MOCK_WIDGET_BALANCE: WidgetState = {
  ...MOCK_WIDGET_EMPTY,
  has_data: true,
  account_name: "DeepSeek",
  account_kind: "balance",
  freshness: "live",
  balance: 24.8,
  balance_currency: "CNY",
  balance_status: "normal",
};

/** 浏览器 mock 的悬浮球形态参数（widget.html 目检用，生产无此参数） */
function mockWidgetVariant(): string {
  return new URLSearchParams(window.location.search).get("mock") ?? "";
}

function mockWidgetOpacity(): number {
  const value = Number(new URLSearchParams(window.location.search).get("opacity"));
  return Number.isFinite(value) && value >= 0.3 && value <= 1 ? value : 1;
}

function mockWidgetPercent(key: string, fallback: number | null): number | null {
  const raw = new URLSearchParams(location.search).get(key);
  if (raw === "null") return null;
  if (raw === null || raw.trim() === "") return fallback;
  const value = Number(raw);
  return Number.isFinite(value) && value >= 0 && value <= 100 ? value : fallback;
}

function mockWidgetMetric() {
  const value = new URLSearchParams(location.search).get("center");
  return value === "5h" ? "five_hour" : value === "7d" ? "weekly" : value === "mo" ? "monthly" : null;
}

function mockWidgetState(): WidgetState {
  const variant = mockWidgetVariant();
  if (variant === "empty") return MOCK_WIDGET_EMPTY;
  if (variant === "loading") return { ...MOCK_WIDGET_EMPTY, freshness: "loading" };
  if (variant === "offline-empty") return { ...MOCK_WIDGET_EMPTY, freshness: "offline" };
  if (variant === "balance-empty") {
    return { ...MOCK_WIDGET_EMPTY, account_name: "DeepSeek", account_kind: "balance" };
  }
  switch (variant) {
    case "balance":
    case "balancedock": return MOCK_WIDGET_BALANCE;
    case "balance-warning": return { ...MOCK_WIDGET_BALANCE, balance: 7.5, balance_status: "warning" };
    case "balance-low": return { ...MOCK_WIDGET_BALANCE, balance: 2.5, balance_status: "critical" };
    case "balance-zero": return { ...MOCK_WIDGET_BALANCE, balance: 0, balance_status: "critical" };
    case "balance-unavailable": return { ...MOCK_WIDGET_BALANCE, balance_status: "unavailable" };
    case "longbalance": return { ...MOCK_WIDGET_BALANCE, balance: 12345.67, balance_currency: "USD" };
    case "balance-eur": return { ...MOCK_WIDGET_BALANCE, balance_currency: "EUR" };
    case "balance-code": return { ...MOCK_WIDGET_BALANCE, balance_currency: "CAD" };
    case "balance-extreme": return { ...MOCK_WIDGET_BALANCE, balance: -Number.MAX_VALUE, balance_currency: "CAD", balance_status: "critical" };
  }

  const params = new URLSearchParams(location.search);
  const presets = new Map([["warning", 32], ["critical", 8], ["zero", 0], ["full", 100]]);
  const fiveHour = mockWidgetPercent("q5", presets.get(variant) ?? 56);
  const useWeekly = params.has("q7") || params.get("plan") === "glm";
  const weekly = useWeekly ? mockWidgetPercent("q7", variant === "full" ? 100 : 78) : null;
  const monthly = useWeekly ? null : mockWidgetPercent("qm", variant === "full" ? 100 : 78);
  const fixed = mockWidgetMetric();
  const windows = [{ metric: "five_hour", pct: fiveHour }, { metric: "weekly", pct: weekly },
    { metric: "monthly", pct: monthly }] as const;
  const center = windows.find((window) => window.metric === fixed && window.pct !== null)
    ?? windows.filter((window) => window.pct !== null).sort((a, b) => (a.pct ?? 0) - (b.pct ?? 0))[0];
  const hasResets = variant === "resets" || params.get("resets") === "1";
  return {
    ...MOCK_WIDGET_EMPTY,
    account_name: variant === "long" ? "超长演示账号名称 · Kimi Code Team Workspace" : "Kimi Code",
    multiple_accounts: variant === "long" || params.get("multi") === "1",
    freshness: variant === "cache" ? "cached" : variant === "offline" ? "offline" : center ? "live" : "empty",
    has_data: center !== undefined,
    warn_threshold_pct: mockWidgetPercent("threshold", 20) || 20,
    five_hour_pct: fiveHour,
    weekly_pct: weekly,
    monthly_pct: monthly,
    monthly_reset_at: hasResets && monthly !== null ? Date.parse(MOCK_MONTHLY_RESET) / 1000 : null,
    center_metric: center?.metric ?? null,
    center_pct: center?.pct ?? null,
    five_hour_reset_at: variant === "expiring-reset" && fiveHour !== null ? Math.floor(Date.now() / 1000) + 3
      : hasResets && fiveHour !== null ? Date.parse(MOCK_FIVE_HOUR_RESET) / 1000 : null,
    weekly_reset_at: hasResets && weekly !== null ? Date.parse(MOCK_WEEKLY_RESET) / 1000 : null,
  };
}

export async function getWidgetState(): Promise<WidgetState> {
  if (import.meta.env.DEV && !isTauri) return mockWidgetState();
  return invoke<WidgetState>("get_widget_state");
}

/** Native startup and event snapshots share a revision. Subscribe before reading. */
export async function getWidgetLayout(): Promise<WidgetLayout> {
  if (import.meta.env.DEV && !isTauri) {
    const variant = mockWidgetVariant();
    const params = new URLSearchParams(location.search);
    const param = params.get("edge");
    const edge = param === "left" || param === "right" || param === "top" ? param
      : variant === "top" ? "top" : variant === "dock" || variant === "balancedock" ? "left" : null;
    return {
      revision: 1,
      mode: variant === "bar" || params.get("mode") === "bar" ? "bar" : "ball",
      edge,
      phase: params.get("shape") === "rail" ? "details" : edge ? "strip" : "compact",
      strip: edge ? [0, 0] : null,
    };
  }
  return invoke<WidgetLayout>("get_widget_layout");
}

export async function onWidgetLayout(cb: (layout: WidgetLayout) => void): Promise<() => void> {
  if (!isTauri) return () => {};
  return listen<WidgetLayout>("widget-layout", (event) => cb(event.payload));
}

export function widgetStartDrag(): Promise<WidgetLayout> {
  return invoke<WidgetLayout>("widget_start_drag");
}

export async function widgetMenu(): Promise<void> {
  if (isTauri) await invoke("widget_menu");
}

/** 双击组件打开用量面板，复用托盘面板的定位。 */
export function openMainPanel(): void {
  if (!isTauri) {
    console.info("[mock] open_main_panel");
    return;
  }
  invoke("open_main_panel").catch(() => {});
}

/** Resolve after the listener is registered so the initial read cannot miss a broadcast. */
export async function onWidgetUpdated(cb: (state: WidgetState) => void): Promise<() => void> {
  if (!isTauri) return () => {};
  return listen<WidgetState>("widget-updated", (event) => cb(event.payload));
}

// ============ 第 5 步：设置与凭证 ============

const mockLanguage = new URLSearchParams(location.search).get("lang");
const mockTheme = new URLSearchParams(location.search).get("theme");

/** 浏览器 mock 的可变"数据库"：让设置页在纯浏览器下也能走完整交互 */
const mockDb = {
  settings: {
    refresh_interval_min: 5,
    adaptive_refresh: true,
    low_warn_enabled: true,
    warn_threshold_pct: import.meta.env.DEV && !isTauri ? mockWidgetPercent("threshold", 20) ?? 20 : 20,
    deepseek_warn_threshold: 5,
    autostart: false,
    minimal_mode: !isTauri && new URLSearchParams(location.search).get("minimal") === "1",
    hotkey: null,
    language: !isTauri && (mockLanguage === "en" || mockLanguage === "zh") ? mockLanguage : "system",
    theme: !isTauri && (mockTheme === "dark" || mockTheme === "light") ? mockTheme : "system",
    background_image: null,
    background_preset: !isTauri && BACKGROUND_PRESETS.includes(new URLSearchParams(location.search).get("bg") ?? "")
      ? new URLSearchParams(location.search).get("bg")
      : null,
    extra_scan_dirs: [],
    // 悬浮球（浏览器 mock 默认关；widget.html 页面 mock 不走这里）
    widget_enabled: false,
    widget_auto_dock: true,
    widget_always_on_top: true,
    widget_mode: import.meta.env.DEV && !isTauri && (mockWidgetVariant() === "bar" || new URLSearchParams(window.location.search).get("mode") === "bar") ? "bar" : "ball",
    widget_auto_hide: true,
    widget_opacity: import.meta.env.DEV && !isTauri ? mockWidgetOpacity() : 1,
    widget_center_metric: import.meta.env.DEV && !isTauri ? mockWidgetMetric() : null,
    widget_account_id: null,
  } as AppSettings,
  // 账号列表（顺序 = 面板页顺序）；初始与面板 mock 一致
  accounts: MOCK_ACCOUNTS.map((a) => ({ ...a })),
  // 各账号的凭证（按账号 id 索引）：预置账号 1 一个假 Key，方便看到"已配置"徽标
  apiKeys: { "mock-acc-1": "sk-kimi-mock9f8e7d6c5b4a" } as Record<string, string>,
  // 各账号已登记的额外 API Key（本地消耗归属用）：预置账号 1 一把，便于调试列表展示
  apiKeysExtra: { "mock-acc-1": ["sk-kimi-extra5f6e7d8c9b0a"] } as Record<string, string[]>,
  oauthAccounts: new Set<string>(),
  // 网页凭证（refresh_token / 旧 kimi-auth，月度总量用）：初始未配置
  webTokens: {} as Record<string, string>,
};

/** 浏览器 mock 的 device-login-updated 事件订阅者集合 */
const mockDeviceLoginListeners = new Set<(state: DeviceLoginState) => void>();
/** 浏览器 mock 的"授权成功"定时器（取消登录时清除） */
let mockDeviceLoginTimer: ReturnType<typeof setTimeout> | null = null;

/** mock 广播设备登录状态 */
function emitMockDeviceLogin(state: DeviceLoginState) {
  mockDeviceLoginListeners.forEach((cb) => cb(state));
}

/** mock 的 idle 状态（各字段清零） */
const MOCK_IDLE_LOGIN: DeviceLoginState = {
  status: "idle",
  user_code: null,
  verification_uri: null,
  verification_uri_complete: null,
  expires_in: null,
  error: null,
};

/** mock 的 waiting 状态：固定授权码 + 5 分钟有效期 */
function mockWaitingLogin(): DeviceLoginState {
  return {
    status: "waiting",
    user_code: "ABCD-EFGH",
    verification_uri: "https://www.kimi.com/oauth/device",
    verification_uri_complete: "https://www.kimi.com/oauth/device?user_code=ABCD-EFGH",
    expires_in: 300,
    error: null,
  };
}

/** 由 mock 数据库推导该账号的 CredentialStatus */
function mockCredentialStatus(accountId: string): CredentialStatus {
  const account = mockDb.accounts.find((a) => a.id === accountId);
  const apiKey = mockDb.apiKeys[accountId] ?? null;
  return {
    login_method: account?.login_method ?? null,
    api_key_configured: apiKey !== null,
    api_key_masked: apiKey ? `sk-kimi-****…${apiKey.slice(-4)}` : null,
    // 与后端 mask_api_key 同规则（>12 字符：前 8 + … + 后 4，否则全显），按登记顺序
    api_key_extra_masked: (mockDb.apiKeysExtra[accountId] ?? []).map(mockMaskApiKey),
    oauth_configured: mockDb.oauthAccounts.has(accountId),
    web_token_configured: mockDb.webTokens[accountId] != null,
  };
}

// Theme and the entry component mount in the same effect pass. Start the
// read immediately and drop the shared promise before the next turn, even
// if it has not settled. Explicit reloads always call getSettings directly.
let initialSettings: Promise<AppSettings> | undefined;
export function getInitialSettings(): Promise<AppSettings> {
  if (!initialSettings) {
    initialSettings = getSettings();
    queueMicrotask(() => { initialSettings = undefined; });
  }
  return initialSettings;
}

/** 获取应用设置 */
export async function getSettings(): Promise<AppSettings> {
  if (!isTauri) {
    const params = new URLSearchParams(window.location.search);
    const theme = params.get("theme");
    const lang = params.get("lang");
    const preferences = params.get("mock") === "quota-quiet"
      ? { analysis: true, defaults: {}, accounts: {}, quiet: { start: 1320, end: 420 } }
      : mockDb.settings.quota_assistant;
    return {
      ...mockDb.settings,
      language: lang ?? mockDb.settings.language,
      theme: theme === "dark" || theme === "light" ? theme : mockDb.settings.theme,
      quota_assistant: preferences,
      minimal_mode: params.has("minimal") || mockDb.settings.minimal_mode,
    };
  }
  return invoke<AppSettings>("get_settings");
}

export async function saveSettings(settings: GeneralSettings): Promise<void> {
  if (!isTauri) {
    await new Promise((resolve) => setTimeout(resolve, 300));
    mockDb.settings = { ...mockDb.settings, ...settings };
    return;
  }
  return invoke<void>("save_settings", { settings });
}

/** 录制全局热键前暂停全局热键注册（否则已注册的组合被系统拦截，录制框收不到按键） */
export async function pauseGlobalHotkey(): Promise<void> {
  if (!isTauri) {
    console.info("[mock] pause_global_hotkey");
    return;
  }
  return invoke<void>("pause_global_hotkey");
}

/** 录制结束后按已保存设置恢复全局热键（未保存的录制值不生效） */
export async function resumeGlobalHotkey(): Promise<void> {
  if (!isTauri) {
    console.info("[mock] resume_global_hotkey");
    return;
  }
  return invoke<void>("resume_global_hotkey");
}

// ============ 面板背景图片（静态图，PNG/JPG/WebP ≤10MB）============
// 供图走后端 kimibg:// 自定义协议（面板用 convertFileSrc 取 URL），不经 IPC 搬字节

/**
 * 上传面板背景图（base64，不含 "data:..." 前缀）。
 * 后端嗅探格式（GIF 拒绝）与大小（≤10MB），失败抛中文错误原样透传
 */
export async function setBackgroundImage(dataBase64: string): Promise<void> {
  if (!isTauri) {
    mockDb.settings.background_image = "background.png";
    mockDb.settings.background_preset = null;
    return;
  }
  return invoke<void>("set_background_image", { dataBase64 });
}

/** 清除面板背景（图片文件与预设都清掉，= 无背景；未设置过为空操作） */
export async function clearBackgroundImage(): Promise<void> {
  if (!isTauri) {
    mockDb.settings.background_image = null;
    mockDb.settings.background_preset = null;
    return;
  }
  return invoke<void>("clear_background_image");
}

/**
 * 选择预设背景（null = 取消预设，切回自定义图/无背景）。
 * 不影响已上传的图片文件，失败抛中文错误原样透传
 */
export async function setBackgroundPreset(preset: string | null): Promise<void> {
  if (!isTauri) {
    mockDb.settings.background_preset = preset;
    return;
  }
  return invoke<void>("set_background_preset", { preset });
}

/** 原生材质按调用顺序应用，避免旧的主题或背景请求最后到达。 */
let pendingPanelGlass = Promise.resolve(false);

export function setPanelGlass(enabled: boolean, dark: boolean): Promise<boolean> {
  if (!isTauri) return Promise.resolve(false);
  pendingPanelGlass = pendingPanelGlass
    .then(() => invoke<boolean>("set_panel_glass", { enabled, dark }))
    .catch(() => false);
  return pendingPanelGlass;
}

/**
 * 订阅后端广播的设置变更（settings-changed 事件，payload 为 AppSettings；
 * save_settings 成功后触发，两个窗口据此即时切换语言）。
 * 返回反注册函数，供组件卸载时调用。
 */
export function onSettingsChanged(cb: (settings: AppSettings) => void): () => void {
  if (!isTauri) {
    // 浏览器 mock 没有跨窗口广播，返回空的反注册函数
    return () => {};
  }
  let unlisten: (() => void) | null = null;
  // 与 onQuotaUpdated 相同的兜底：注册完成前卸载也能正确反注册
  let cancelled = false;
  listen<AppSettings>("settings-changed", (event) => {
    if (!cancelled) cb(event.payload);
  }).then((fn) => {
    if (cancelled) fn();
    else unlisten = fn;
  });
  return () => {
    cancelled = true;
    unlisten?.();
  };
}

// ============ 账号管理 ============

/** 账号列表（顺序 = 面板页顺序） */
export async function listAccounts(): Promise<Account[]> {
  if (!isTauri) return mockDb.accounts.map((a) => ({ ...a }));
  return invoke<Account[]>("list_accounts");
}

/** 新增账号（全部提供商合计超上限 10 个报错；名称为空默认「账号 N」），返回新建账号 */
export async function addAccount(name?: string, provider: AccountProvider = "kimi"): Promise<Account> {
  if (!isTauri) {
    if (mockDb.accounts.length >= 10) throw new Error("最多支持 10 个账号");
    const trimmed = name?.trim();
    const account: Account = {
      id: `mock-acc-${Date.now()}`,
      name: trimmed || `账号 ${mockDb.accounts.length + 1}`,
      login_method: null,
      provider,
    };
    mockDb.accounts.push(account);
    return { ...account };
  }
  return invoke<Account>("add_account", { name: name ?? null, provider });
}

/** 账号改名（空名 / 不存在报错） */
export async function renameAccount(accountId: string, name: string): Promise<void> {
  if (!isTauri) {
    const account = mockDb.accounts.find((a) => a.id === accountId);
    if (!account) throw new Error("账号不存在");
    const trimmed = name.trim();
    if (!trimmed) throw new Error("账号名称不能为空");
    account.name = trimmed;
    return;
  }
  return invoke<void>("rename_account", { accountId, name });
}

/** 账号上移/下移（direction 取 -1 / +1；越界为无操作） */
export async function reorderAccounts(original: string[], order: string[]): Promise<void> {
  if (isTauri) return invoke("reorder_accounts", { original, order });
  const entries = mockDb.accounts.slice();
  if (!entries.every((account, index) => account.id === original[index])) throw new Error("account_order_changed");
  mockDb.accounts.splice(0, entries.length, ...order.map((id) => entries.find((account) => account.id === id)!));
}

export async function moveAccount(accountId: string, direction: number): Promise<void> {
  if (!isTauri) {
    const i = mockDb.accounts.findIndex((a) => a.id === accountId);
    const j = i + Math.sign(direction);
    if (i < 0 || j < 0 || j >= mockDb.accounts.length) return;
    [mockDb.accounts[i], mockDb.accounts[j]] = [mockDb.accounts[j], mockDb.accounts[i]];
    return;
  }
  return invoke<void>("move_account", { accountId, direction });
}

/** 删除账号（连同该账号全部本地数据；调用方需先做二次确认） */
export async function deleteAccount(accountId: string): Promise<void> {
  if (!isTauri) {
    mockDb.accounts = mockDb.accounts.filter((a) => a.id !== accountId);
    delete mockDb.apiKeys[accountId];
    delete mockDb.apiKeysExtra[accountId];
    delete mockDb.webTokens[accountId];
    mockDb.oauthAccounts.delete(accountId);
    return;
  }
  return invoke<void>("delete_account", { accountId });
}

/** 切换该账号的登录方式（"api_key" / "oauth"；null 为未显式选择） */
export async function setAccountLoginMethod(
  accountId: string,
  method: "api_key" | "oauth" | null,
): Promise<void> {
  if (!isTauri) {
    const account = mockDb.accounts.find((a) => a.id === accountId);
    if (account) account.login_method = method;
    return;
  }
  return invoke<void>("set_account_login_method", { accountId, method });
}

/** 设置 GLM 账号的团队套餐参数（issue #61）：开关 + 组织 ID + 项目 ID；
 *  开关开时两 ID 必填，ID 只允许字母数字与 - _；后端校验失败抛中文错误原样透传 */
export async function setAccountGlmTeam(
  accountId: string,
  team: boolean,
  org: string,
  project: string,
): Promise<void> {
  if (!isTauri) {
    const account = mockDb.accounts.find((a) => a.id === accountId);
    if (!account) throw new Error("账号不存在");
    if (account.provider !== "glm") throw new Error("团队套餐仅 GLM 账号支持");
    // mock 复刻后端校验：开时两 ID 必填；ID 只允许字母数字与 - _
    const o = org.trim();
    const p = project.trim();
    if (team && (o === "" || p === "")) {
      throw new Error("开启团队套餐需同时填写组织 ID 与项目 ID");
    }
    const idOk = (s: string) => /^[A-Za-z0-9_-]+$/.test(s);
    if ((o !== "" && !idOk(o)) || (p !== "" && !idOk(p))) {
      throw new Error("组织/项目 ID 只允许字母、数字与 - _");
    }
    account.glm_team = team;
    account.glm_org = o === "" ? null : o;
    account.glm_project = p === "" ? null : p;
    return;
  }
  return invoke<void>("set_account_glm_team", { accountId, team, org, project });
}

/** 保存该账号的 API Key（写入系统凭据管理器）；后端校验失败会抛中文错误，原样透传 */
export async function setApiKey(accountId: string, key: string): Promise<void> {
  if (!isTauri) {
    const k = key.trim();
    // mock 复刻后端格式校验（按提供商分派：DeepSeek 查 sk- 前缀，GLM 只查非空，Kimi 查 sk-kimi-），便于浏览器下调试错误提示
    const provider = mockDb.accounts.find((a) => a.id === accountId)?.provider;
    if (provider === "glm") {
      if (k === "") {
        throw new Error("API Key 格式不正确：不能为空");
      }
    } else {
      const isDeepSeek = provider === "deepseek";
      if (isDeepSeek ? !k.startsWith("sk-") : !k.startsWith("sk-kimi-")) {
        throw new Error(
          isDeepSeek ? "API Key 格式不正确：应以 sk- 开头" : "API Key 格式不正确：应以 sk-kimi- 开头",
        );
      }
      if (k.length < 12) {
        throw new Error("API Key 格式不正确：长度过短");
      }
    }
    mockDb.apiKeys[accountId] = k;
    return;
  }
  return invoke<void>("set_api_key", { accountId, key });
}

/** 清除该账号已保存的 API Key */
export async function clearApiKey(accountId: string): Promise<void> {
  if (!isTauri) {
    delete mockDb.apiKeys[accountId];
    return;
  }
  return invoke<void>("clear_api_key", { accountId });
}

/** 与后端 mask_api_key 同规则的脱敏：长度 > 12 显示 前 8 + "…" + 后 4，否则全显 */
function mockMaskApiKey(key: string): string {
  const chars = [...key];
  return chars.length > 12 ? `${chars.slice(0, 8).join("")}…${chars.slice(-4).join("")}` : key;
}

/** 每账号额外 API Key（本地消耗归属用）的登记上限（与后端一致） */
const MAX_EXTRA_API_KEYS = 5;

/**
 * 给该账号登记一把额外 API Key（同一账号在不同工具挂的多把 key 汇总归属到同一桶；
 * 只参与本地消耗归属，不参与任何网络请求）。
 * 后端按该账号 provider 复用主 Key 同款校验，重复/超上限抛中文错误原样透传
 */
export async function addAccountExtraKey(accountId: string, key: string): Promise<void> {
  if (!isTauri) {
    // mock 复刻后端语义：按 provider 校验 + 拒与主 Key/已有额外 Key 重复 + 上限 5
    const k = key.trim();
    const provider = mockDb.accounts.find((a) => a.id === accountId)?.provider;
    if (provider === "glm") {
      if (k === "") throw new Error("API Key 格式不正确：不能为空");
    } else {
      const isDeepSeek = provider === "deepseek";
      if (isDeepSeek ? !k.startsWith("sk-") : !k.startsWith("sk-kimi-")) {
        throw new Error(
          isDeepSeek ? "API Key 格式不正确：应以 sk- 开头" : "API Key 格式不正确：应以 sk-kimi- 开头",
        );
      }
    }
    if (mockDb.apiKeys[accountId] === k) {
      throw new Error("该 Key 已配置为主 API Key，无需重复登记");
    }
    const extras = mockDb.apiKeysExtra[accountId] ?? [];
    if (extras.includes(k)) throw new Error("该 Key 已在额外 Key 列表中");
    if (extras.length >= MAX_EXTRA_API_KEYS) {
      throw new Error(`每个账号最多登记 ${MAX_EXTRA_API_KEYS} 把额外 Key`);
    }
    mockDb.apiKeysExtra[accountId] = [...extras, k];
    return;
  }
  return invoke<void>("add_account_extra_key", { accountId, key });
}

/**
 * 移除该账号的一把额外 API Key：参数为脱敏串（UI 只持有脱敏串），
 * 后端对每把额外 key 重算脱敏后移除第一个精确匹配；无匹配抛中文错误原样透传
 */
export async function removeAccountExtraKey(accountId: string, masked: string): Promise<void> {
  if (!isTauri) {
    const extras = mockDb.apiKeysExtra[accountId] ?? [];
    const idx = extras.findIndex((k) => mockMaskApiKey(k) === masked.trim());
    if (idx < 0) throw new Error("未找到该额外 Key（可能已被移除）");
    mockDb.apiKeysExtra[accountId] = extras.filter((_, i) => i !== idx);
    return;
  }
  return invoke<void>("remove_account_extra_key", { accountId, masked });
}

/** 获取该账号的凭证配置状态（脱敏 Key + 各方式是否已配置） */
export async function getCredentialStatus(accountId: string): Promise<CredentialStatus> {
  if (!isTauri) return mockCredentialStatus(accountId);
  return invoke<CredentialStatus>("get_credential_status", { accountId });
}

// ============ 月度总量（网页 refresh_token）============

/**
 * 校验并保存该账号的网页凭证（月度总量用）。
 * 优先按新鉴权体系的 refresh_token 处理（后端自动续期）；旧体系 kimi-auth 值也兼容。
 * 后端先调接口校验，失败抛中文错误原样透传；成功返回当月月度总量。
 */
export async function setWebToken(accountId: string, token: string): Promise<MonthlyInfo> {
  if (!isTauri) {
    if (token.trim() === "") throw new Error("请粘贴 refresh_token 的值");
    // 模拟网络延迟，便于调试"校验中…"加载态
    await new Promise((resolve) => setTimeout(resolve, 600));
    mockDb.webTokens[accountId] = token.trim();
    return MOCK_MONTHLY;
  }
  return invoke<MonthlyInfo>("set_web_token", { accountId, token });
}

/** 清除该账号已保存的网页凭证（该页月度卡随之不再展示） */
export async function clearWebToken(accountId: string): Promise<void> {
  if (!isTauri) {
    delete mockDb.webTokens[accountId];
    return;
  }
  return invoke<void>("clear_web_token", { accountId });
}

/** 发起 OAuth 设备码登录（绑定指定账号）：返回 waiting 状态，后续进度由 device-login-updated 事件推送 */
export async function startDeviceLogin(accountId: string): Promise<DeviceLoginState> {
  if (!isTauri) {
    if (mockDeviceLoginTimer !== null) clearTimeout(mockDeviceLoginTimer);
    // 模拟用户 8 秒后完成浏览器授权
    mockDeviceLoginTimer = setTimeout(() => {
      mockDeviceLoginTimer = null;
      mockDb.oauthAccounts.add(accountId);
      const account = mockDb.accounts.find((a) => a.id === accountId);
      if (account) account.login_method = "oauth";
      emitMockDeviceLogin({ ...MOCK_IDLE_LOGIN, status: "success" });
    }, 8000);
    return mockWaitingLogin();
  }
  return invoke<DeviceLoginState>("start_device_login", { accountId });
}

/** 取消进行中的设备码登录（无进行中流程时为空操作） */
export async function cancelDeviceLogin(): Promise<void> {
  if (!isTauri) {
    if (mockDeviceLoginTimer !== null) {
      clearTimeout(mockDeviceLoginTimer);
      mockDeviceLoginTimer = null;
    }
    emitMockDeviceLogin(MOCK_IDLE_LOGIN);
    return;
  }
  return invoke<void>("cancel_device_login");
}

/** 退出该账号的 OAuth 授权登录（清除本地 token） */
export async function oauthLogout(accountId: string): Promise<void> {
  if (!isTauri) {
    mockDb.oauthAccounts.delete(accountId);
    const account = mockDb.accounts.find((a) => a.id === accountId);
    if (account?.login_method === "oauth") account.login_method = null;
    return;
  }
  return invoke<void>("oauth_logout", { accountId });
}

/**
 * 订阅设备码登录进度（device-login-updated 事件，payload 为 DeviceLoginState）。
 * 返回反注册函数，供组件卸载时调用。
 */
export function onDeviceLoginUpdated(cb: (state: DeviceLoginState) => void): () => void {
  if (!isTauri) {
    mockDeviceLoginListeners.add(cb);
    return () => {
      mockDeviceLoginListeners.delete(cb);
    };
  }
  let unlisten: (() => void) | null = null;
  // 与 onQuotaUpdated 相同的兜底：注册完成前卸载也能正确反注册
  let cancelled = false;
  listen<DeviceLoginState>("device-login-updated", (event) => {
    if (!cancelled) cb(event.payload);
  }).then((fn) => {
    if (cancelled) fn();
    else unlisten = fn;
  });
  return () => {
    cancelled = true;
    unlisten?.();
  };
}

/** 在系统浏览器中打开外部链接（浏览器 dev 时退化为 window.open） */
export async function openExternalUrl(url: string): Promise<void> {
  if (!isTauri) {
    window.open(url, "_blank");
    return;
  }
  return openUrl(url);
}

// ============ 第 6 步：更新检查 ============

/**
 * 检查应用更新。force=true 强制走网络（设置页手动点击）；缺省走后端时间缓存
 * （上次成功 6 小时 / 上次错误 10 分钟内复用旧结果）。
 * 检查失败时后端不抛错，而是把原因放进返回的 error 字段，调用方按需静默
 */
export async function checkUpdate(force?: boolean): Promise<UpdateInfo> {
  if (!isTauri) {
    // mock 固定返回"有新版"，便于浏览器下查看徽标/提示效果
    return {
      current: "0.1.0",
      latest: "0.2.0",
      has_update: true,
      release_url: "https://example.com",
      error: null,
    };
  }
  return invoke<UpdateInfo>("check_update", { force });
}

/**
 * 订阅后端推送的更新检查结果（update-info 事件，payload 为 UpdateInfo；
 * 面板打开时的后台检查、强制检查完成时广播）。
 * 返回反注册函数，供组件卸载时调用。
 */
export function onUpdateInfo(cb: (info: UpdateInfo) => void): () => void {
  if (!isTauri) {
    // 浏览器 mock 没有后端推送，返回空的反注册函数
    return () => {};
  }
  let unlisten: (() => void) | null = null;
  // 与 onQuotaUpdated 相同的兜底：注册完成前卸载也能正确反注册
  let cancelled = false;
  listen<UpdateInfo>("update-info", (event) => {
    if (!cancelled) cb(event.payload);
  }).then((fn) => {
    if (cancelled) fn();
    else unlisten = fn;
  });
  return () => {
    cancelled = true;
    unlisten?.();
  };
}

// ============ 诊断与日志 ============

/** 打开日志目录（浏览器 mock 仅打印） */
export async function openLogDir(): Promise<void> {
  if (!isTauri) {
    console.info("[mock] open_log_dir");
    return;
  }
  return invoke<void>("open_log_dir");
}

/**
 * 导出诊断文件：后端写入诊断文本并自动打开所在目录，返回文件路径。
 * 失败抛中文错误原样透传；浏览器 mock 返回固定假路径
 */
export async function exportDiagnostics(): Promise<string> {
  if (!isTauri) {
    return "C:\\Users\\demo\\AppData\\Roaming\\KimiCodeBar\\diagnostics-20260726-120000.txt";
  }
  return invoke<string>("export_diagnostics");
}

export function queryUsageHistory(filter: UsageHistoryFilter): Promise<UsageHistoryPage> {
  if (!isTauri) return Promise.resolve({ sessions: [], calls: [], more: false });
  return invoke("query_local_token_history", { filter });
}

// These commands are called only by the dedicated statistics webview,
// except for the explicit open action from the tray panel and settings.
export function openStatistics(): Promise<void> {
  return invoke("open_statistics");
}

// Per-document dispatch order. Keep this transport metadata out of the
// filter and ledger snapshot, which also bind independent exports.
let reportSequence = 0;
let reportOwners: WeakMap<StatisticsSnapshot, number> | undefined;
function reportOptions(id: number | undefined) {
  return id === undefined ? undefined : { headers: { "x-kcb-report": String(id) } };
}

export async function getStatistics(filter: StatisticsFilter): Promise<StatisticsOverview> {
  const id = ++reportSequence;
  const result = await invoke<StatisticsOverview>("statistics_overview", { filter }, reportOptions(id));
  reportOwners ??= new WeakMap();
  reportOwners.set(result.snapshot, id);
  return result;
}

export function getStatisticsPage(filter: StatisticsFilter, snapshot: StatisticsSnapshot, offset: number): Promise<StatisticsPage> {
  return invoke("statistics_page", { filter, snapshot, offset }, reportOptions(reportOwners?.get(snapshot)));
}

export function getStatisticsChoices(filter: StatisticsFilter, snapshot: StatisticsSnapshot, dimension: StatisticsDimension, offset: number): Promise<StatisticsChoices> {
  return invoke("statistics_choices", { filter, snapshot, dimension, offset }, reportOptions(reportOwners?.get(snapshot)));
}

export function exportStatistics(filter: StatisticsFilter, snapshot: StatisticsSnapshot, format: StatisticsFormat): Promise<StatisticsReceipt> {
  return invoke("statistics_export", { filter, snapshot, format });
}

export function getStatisticsPolicy(): Promise<StatisticsPolicy> {
  return invoke("statistics_policy");
}

export function setStatisticsPolicy(days: RetentionDays): Promise<StatisticsPolicy> {
  return invoke("statistics_set_policy", { days });
}

export function previewStatisticsCleanup(scope: StatisticsCleanupScope): Promise<StatisticsCleanupPreview> {
  return invoke("statistics_preview_cleanup", { scope });
}

export function applyStatisticsCleanup(scope: StatisticsCleanupScope, token: string): Promise<number> {
  return invoke("statistics_apply_cleanup", { scope, token });
}
