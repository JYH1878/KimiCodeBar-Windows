// 浏览器 mock 的「数据来源与健康状态」假数据（纯浏览器 vite dev / 截图验收用，
// 真实数据来自 get_data_health）。形态与 src/types.ts 的 DataHealth 契约逐字段一致。
// ?mock=health-partial / health-never / health-stale 切换几种验收场景。

import type {
  DataHealth,
  ErrorCategory,
  HealthState,
  LocalSourceHealth,
  LocalSourceKind,
  LocalSourceState,
  ScanHealth,
  SourceHealth,
} from "./types";

const NOW = 1_785_000_000;

function source(
  state: HealthState,
  at: number | null,
  error: ErrorCategory | null = null,
  authExpired = false,
): SourceHealth {
  return {
    state,
    last_success_at: at,
    age_secs: at === null ? null : Math.max(0, NOW - at),
    error,
    auth_expired: authExpired,
  };
}

function localSource(
  kind: LocalSourceKind,
  ordinal: number,
  state: LocalSourceState,
  patch: Partial<LocalSourceHealth> = {},
): LocalSourceHealth {
  return {
    kind,
    ordinal,
    label: null,
    state,
    files: 0,
    files_failed: 0,
    partial_tails: 0,
    last_event_at: null,
    lines: { usage: 0, non_usage: 0, unrecognized: 0, duplicates: 0 },
    unrecognized: [],
    unassigned_events: 0,
    ...patch,
  };
}

const KIMI_CAPS = { quota: true, monthly: true, membership: true, balance: false };
const GLM_CAPS = { quota: true, monthly: false, membership: false, balance: false };
const DS_CAPS = { quota: false, monthly: false, membership: false, balance: true };

/** 全部正常的样本：各来源都在刷新周期内，本地扫描覆盖完整 */
function healthy(): DataHealth {
  return {
    now: NOW,
    loading: false,
    accounts: [
      {
        account_id: "mock-acc-1",
        account_name: "账号 1",
        provider: "kimi",
        caps: KIMI_CAPS,
        quota: source("fresh", NOW - 30),
        monthly: source("fresh", NOW - 90),
      },
      {
        account_id: "mock-acc-2",
        account_name: "演示号",
        provider: "kimi",
        caps: KIMI_CAPS,
        quota: source("fresh", NOW - 30),
        monthly: source("fresh", NOW - 90),
      },
      {
        account_id: "mock-acc-3",
        account_name: "DeepSeek 演示",
        provider: "deepseek",
        caps: DS_CAPS,
        quota: source("fresh", NOW - 30),
        monthly: null,
      },
      {
        account_id: "mock-acc-4",
        account_name: "GLM 演示",
        provider: "glm",
        caps: GLM_CAPS,
        quota: source("fresh", NOW - 30),
        monthly: null,
      },
    ],
    local: {
      state: "ok",
      last_scan_at: NOW - 45,
      first_scan_at: NOW - 20 * 86400,
      sources: [
        localSource("kimi_cli", 1, "ok", {
          files: 151,
          partial_tails: 1,
          last_event_at: (NOW - 180) * 1000,
          lines: { usage: 420, non_usage: 1830, unrecognized: 2, duplicates: 0 },
          unrecognized: [{ kind: "missing_time", count: 2 }],
          unassigned_events: 14,
        }),
        localSource("wsl", 1, "idle"),
        localSource("extra_dir", 1, "not_configured"),
        localSource("claude_code", 1, "ok", {
          files: 12,
          lines: { usage: 36, non_usage: 210, unrecognized: 0, duplicates: 3 },
        }),
        localSource("codex", 1, "not_found"),
        localSource("opencode", 1, "not_found"),
        localSource("zcode", 1, "ok", { files: 3, lines: { usage: 9, non_usage: 0, unrecognized: 0, duplicates: 0 } }),
      ],
      lines: { usage: 465, non_usage: 2040, unrecognized: 2, duplicates: 3 },
      lines_total: { usage: 8210, non_usage: 40133, unrecognized: 27, duplicates: 41 },
      unrecognized: [{ kind: "missing_time", count: 2 }],
      unrecognized_total: [
        { kind: "invalid_json", count: 5 },
        { kind: "malformed", count: 22 },
      ],
      unassigned: {
        today_tokens: 1284000,
        week_tokens: 6420000,
        retained_tokens: 22310000,
        events: 1834,
        period_start_date: "2026-06-02",
        period_end_date: "2026-07-25",
        measured: true,
      },
      files_total: 166,
    },
    local_state: "fresh",
    remote_fresh_secs: 300,
    local_fresh_secs: 300,
  };
}

/** 部分结果：演示号凭证失效（旧数据保留）、本地有一个额外目录超时、未归属数字不可信 */
function partial(health: DataHealth): DataHealth {
  return {
    ...health,
    loading: true,
    accounts: health.accounts.map((account, index) =>
      index !== 1
        ? account
        : {
            ...account,
            quota: source("stale", NOW - 86400, "unauthorized"),
            monthly: source("stale", NOW - 3 * 86400, "unauthorized", true),
          },
    ),
    local: {
      ...health.local,
      state: "partial",
      last_scan_at: NOW - 45,
      sources: health.local.sources.map((item, index) =>
        index !== 2
          ? item
          : localSource("extra_dir", 1, "timeout"),
      ),
      unassigned: {
        ...health.local.unassigned,
        today_tokens: 0,
        measured: false,
      },
    },
    local_state: "fresh",
  };
}

/** 还没扫描过、账号还没结果：全部「未扫描 / 尚无结果」 */
function never(health: DataHealth): DataHealth {
  const empty: ScanHealth = {
    state: "never",
    last_scan_at: null,
    first_scan_at: null,
    sources: [],
    lines: { usage: 0, non_usage: 0, unrecognized: 0, duplicates: 0 },
    lines_total: { usage: 0, non_usage: 0, unrecognized: 0, duplicates: 0 },
    unrecognized: [],
    unrecognized_total: [],
    unassigned: {
      today_tokens: 0,
      week_tokens: 0,
      retained_tokens: 0,
      events: 0,
      period_start_date: null,
      period_end_date: "2026-07-25",
      measured: false,
    },
    files_total: 0,
  };
  return {
    ...health,
    accounts: health.accounts.map((account, index) => ({
      ...account,
      quota: source(index === 0 ? "never" : index === 1 ? "unavailable" : "not_configured", null, index === 1 ? "network" : null),
      monthly: account.monthly === null ? null : source("never", null),
    })),
    local: empty,
    local_state: "never",
  };
}

/** 全部陈旧：断网一天后 */
function stale(health: DataHealth): DataHealth {
  const degrade = (item: SourceHealth): SourceHealth => ({
    ...item,
    state: "stale",
    last_success_at: NOW - 2 * 86400,
    age_secs: 2 * 86400,
    error: "network",
  });
  return {
    ...health,
    accounts: health.accounts.map((account) => ({
      ...account,
      quota: degrade(account.quota),
      monthly: account.monthly === null ? null : degrade(account.monthly),
    })),
    local_state: "stale",
  };
}

/** 按 ?mock= 选场景；不带参数 = 全部正常 */
export function mockDataHealth(): DataHealth {
  const variant = new URLSearchParams(window.location.search).get("mock");
  const base = healthy();
  if (variant === "health-partial") return partial(base);
  if (variant === "health-never") return never(base);
  if (variant === "health-stale") return stale(base);
  return base;
}
