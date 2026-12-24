// 契约对照：src/types.ts 声明的每个字段，Rust 实际序列化出的样本里都要有（反之亦然）。
import { describe, expect, it } from "vitest";
import type {
  AccountHealth, AccountPanel, DataHealth, ErrorCategory, HealthProvider, HealthState,
  KindCount, LineCounts, LocalSourceHealth, LocalSourceState, LocalUsageStats, PanelState,
  ProviderCaps, ScanHealth, ScanStatus, SourceHealth, UnassignedSummary,
} from "./types";
import {
  dataHealthFixture,
  localScanFixture,
  panelStateFixture,
} from "./test/fixtures";

const sorted = (keys: string[]) => [...keys].sort();
const keysOf = (value: object) => sorted(Object.keys(value));

// TypeScript checks both missing and unknown keys, Vitest checks the wire format.
function exhaustive<T extends string>() {
  return <const V extends T[]>(values: V & (Exclude<T, V[number]> extends never ? unknown : never)) => values;
}

type RequiredKeys<T> = {
  [K in keyof T]-?: undefined extends T[K] ? never : K
}[keyof T];
const DATA_HEALTH = exhaustive<RequiredKeys<DataHealth>>()(["now", "loading", "accounts", "local", "local_state", "remote_fresh_secs", "local_fresh_secs"]);
const ACCOUNT_HEALTH = exhaustive<keyof AccountHealth>()(["account_id", "account_name", "provider", "caps", "quota", "monthly"]);
const PROVIDER_CAPS = exhaustive<keyof ProviderCaps>()(["quota", "monthly", "membership", "balance"]);
const SOURCE_HEALTH = exhaustive<keyof SourceHealth>()(["state", "last_success_at", "age_secs", "error", "auth_expired"]);
const SCAN_HEALTH = exhaustive<keyof ScanHealth>()(["state", "last_scan_at", "first_scan_at", "sources", "lines", "lines_total", "unrecognized", "unrecognized_total", "unassigned", "files_total"]);
const LOCAL_SOURCE = exhaustive<keyof LocalSourceHealth>()(["kind", "ordinal", "label", "state", "files", "files_failed", "partial_tails", "last_event_at", "lines", "unrecognized", "unassigned_events"]);
const LINE_COUNTS = exhaustive<keyof LineCounts>()(["usage", "non_usage", "unrecognized", "duplicates"]);
const KIND_COUNT = exhaustive<keyof KindCount>()(["kind", "count"]);
const UNASSIGNED = exhaustive<RequiredKeys<UnassignedSummary>>()(["today_tokens", "week_tokens", "retained_tokens", "events", "period_start_date", "period_end_date", "measured"]);
// monthly / monthly_error / deepseek_balance 只在有值时下发（契约里标了可选）
const ACCOUNT_PANEL = exhaustive<RequiredKeys<AccountPanel>>()(["account", "credential", "quota", "fetched_at", "error", "low_warning"]);
const LOCAL_USAGE = exhaustive<keyof Omit<LocalUsageStats, "ambiguous_pairing">>()(["today_tokens", "yesterday_tokens", "daily", "by_model", "last_scan_at", "last_event_at", "recent_output_tok_per_sec", "today_cache_hit_rate", "measured"]);

// ---- 取值域（与 src/types.ts 的联合类型逐项对应）----
const PROVIDERS = exhaustive<HealthProvider>()(["deepseek", "glm", "kimi", "unknown"]);
const HEALTH_STATES = exhaustive<HealthState>()(["fresh", "never", "not_configured", "stale", "unavailable"]);
const ERROR_CATEGORIES = exhaustive<ErrorCategory>()(["credential", "network", "service", "timeout", "unauthorized"]);
const LOCAL_STATES = exhaustive<LocalSourceState>()(["empty", "idle", "not_configured", "not_found", "ok", "read_error", "ambiguous_pairing", "timeout", "unreachable"]);
const SCAN_STATES = exhaustive<ScanStatus>()(["empty", "never", "ok", "partial"]);

function expectScanHealth(local: ScanHealth): void {
  expect(keysOf(local)).toEqual(sorted(SCAN_HEALTH));
  expect(keysOf(local.lines)).toEqual(sorted(LINE_COUNTS));
  expect(keysOf(local.lines_total)).toEqual(sorted(LINE_COUNTS));
  expect(keysOf(local.unassigned)).toEqual(sorted(UNASSIGNED));
  expect(SCAN_STATES).toContain(local.state);
  for (const kindList of [local.unrecognized, local.unrecognized_total]) {
    for (const entry of kindList) expect(keysOf(entry)).toEqual(sorted(KIND_COUNT));
  }
  for (const source of local.sources) {
    expect(keysOf(source)).toEqual(sorted(LOCAL_SOURCE));
    expect(keysOf(source.lines)).toEqual(sorted(LINE_COUNTS));
    expect(LOCAL_STATES).toContain(source.state);
    for (const entry of source.unrecognized) expect(keysOf(entry)).toEqual(sorted(KIND_COUNT));
  }
}

function expectDataHealth(health: DataHealth): void {
  expect(keysOf(health)).toEqual(sorted(DATA_HEALTH));
  expect(HEALTH_STATES).toContain(health.local_state);
  expectScanHealth(health.local);
  for (const account of health.accounts) {
    expect(keysOf(account)).toEqual(sorted(ACCOUNT_HEALTH));
    expect(keysOf(account.caps)).toEqual(sorted(PROVIDER_CAPS));
    expect(PROVIDERS).toContain(account.provider);
    for (const source of [account.quota, account.monthly]) {
      if (source === null) continue;
      expect(keysOf(source)).toEqual(sorted(SOURCE_HEALTH));
      expect(HEALTH_STATES).toContain(source.state);
      expect(source.error === null || ERROR_CATEGORIES.includes(source.error)).toBe(true);
    }
  }
}

describe("Rust 序列化样本与 src/types.ts 契约逐键一致", () => {
  it("DataHealth：每个字段都在、取值都在契约的联合类型里", () => {
    expectDataHealth(dataHealthFixture.covered);
    expectDataHealth(dataHealthFixture.partial);
    // 月度来源是可空的：没有月度概念的提供商下发 null（键存在、值为 null）
    const deepseek = dataHealthFixture.covered.accounts.find((a) => a.provider === "deepseek");
    expect(deepseek?.monthly).toBeNull();
  });

  it("ScanHealth / LocalSourceHealth：本地来源行与计数", () => {
    expectScanHealth(localScanFixture.coverage_ok.health);
    expectScanHealth(localScanFixture.partial.health);
  });

  it("LocalUsageStats：实测标记三态都有真实样本", () => {
    for (const stats of [
      localScanFixture.coverage_ok.active_today,
      localScanFixture.coverage_ok.quiet_today,
      localScanFixture.partial.lower_bound,
    ]) {
      expect(keysOf(stats)).toEqual(sorted(LOCAL_USAGE));
    }
    expect(localScanFixture.coverage_ok.active_today.measured).toBe(true);
    // 实测零：今日没有事件且覆盖完整 —— 0 是测出来的，不是缺数据
    const quiet = localScanFixture.coverage_ok.quiet_today;
    expect(quiet.measured).toBe(true);
    expect(quiet.today_tokens).toBe(0);
    expect(quiet.by_model).toEqual([]);
    // 覆盖不完整：数字只是下界
    expect(localScanFixture.partial.lower_bound.measured).toBe(false);
    expect(localScanFixture.partial.lower_bound.today_tokens).toBe(450);
  });

  it("PanelState：只在有值时才下发的键确实会缺", () => {
    const panel: PanelState = panelStateFixture;
    expect(panel.loading).toBe(false);
    for (const account of panel.accounts) {
      // 必有键齐全
      for (const key of ACCOUNT_PANEL) expect(key in account, `${account.account.name} 缺 ${key}`).toBe(true);
    }
    const byName = (name: string) => panel.accounts.find((a) => a.account.name === name);
    // 没有月度的账号：monthly / monthly_error 两个键都不存在（不是 null）
    const glm = byName("GLM 团队");
    expect(glm && "monthly" in glm).toBe(false);
    expect(glm && "monthly_error" in glm).toBe(false);
    // 有月度的账号：两个键都在
    const kimi = byName("账号 1");
    expect(kimi && "monthly" in kimi).toBe(true);
    expect(kimi && "monthly_error" in kimi).toBe(true);
    // DeepSeek 的配额是 null、余额另给；Kimi 账号没有 deepseek_balance 键
    const deepseek = byName("DeepSeek");
    expect(deepseek?.quota).toBeNull();
    expect(deepseek && "deepseek_balance" in deepseek).toBe(true);
    expect("deepseek_balance" in (kimi ?? {})).toBe(false);
    // 没有周额度的配额：weekly 键不存在（不是 null）
    const oauth = byName("工作号");
    expect(oauth?.quota && "weekly" in (oauth.quota as object)).toBe(false);
    expect(oauth?.quota && "five_hour" in (oauth.quota as object)).toBe(true);
  });
});

describe("时间单位：秒与毫秒不混用", () => {
  const covered = dataHealthFixture.covered;

  it("远端与整轮扫描的时间戳都是 epoch 秒", () => {
    expect(covered.now).toBe(1785124830);
    expect(covered.local.last_scan_at).toBe(1785124800);
    for (const account of covered.accounts) {
      for (const source of [account.quota, account.monthly]) {
        if (source === null || source.last_success_at === null) continue;
        expect(source.last_success_at).toBeLessThan(1e11);
        expect(covered.now - source.last_success_at).toBe(source.age_secs);
      }
    }
  });

  it("来源行的最近事件时间是 epoch 毫秒", () => {
    const kimi = covered.local.sources.find((source) => source.kind === "kimi_cli");
    // 2026-07-27 10:30:00 +08:00
    expect(kimi?.last_event_at).toBe(1785119400000);
  });
});

describe("样本覆盖的状态（前提不成立则其它断言没有代表意义）", () => {
  const accounts = dataHealthFixture.covered.accounts;
  const source = (name: string) => accounts.find((a) => a.account_name === name);

  it("远端：新鲜 / 陈旧 / 未配置 / 登录态过期 / 失败保留旧值", () => {
    expect(source("工作号")?.quota.state).toBe("fresh");
    expect(source("工作号")?.quota.age_secs).toBe(30);
    expect(source("工作号")?.monthly?.state).toBe("not_configured");
    // v1.12.0 的旧缓存没有月度成功时间：时间未知、按陈旧处理、登录态已过期
    const kimi = source("账号 1");
    expect(kimi?.quota.last_success_at).toBe(dataHealthFixture.covered.now);
    expect(kimi?.monthly?.state).toBe("stale");
    expect(kimi?.monthly?.last_success_at).toBeNull();
    expect(kimi?.monthly?.age_secs).toBeNull();
    expect(kimi?.monthly?.error).toBe("unauthorized");
    expect(kimi?.monthly?.auth_expired).toBe(true);
    expect(source("GLM 团队")?.quota.state).toBe("fresh");
    expect(source("GLM 团队")?.quota.error).toBe("network");
    expect(source("老账号")?.quota.state).toBe("stale");
    expect(source("老账号")?.quota.age_secs).toBe(420);
  });

  it("本地：齐全与有来源读不到两种整轮状态", () => {
    expect(dataHealthFixture.covered.local.state).toBe("ok");
    expect(dataHealthFixture.covered.local.unassigned.measured).toBe(true);
    expect(dataHealthFixture.partial.local.state).toBe("partial");
    expect(dataHealthFixture.partial.local.unassigned.measured).toBe(false);
    const unreachable = dataHealthFixture.partial.local.sources.find(
      (s) => s.state === "unreachable",
    );
    expect(unreachable?.kind).toBe("extra_dir");
  });

  it("面板：刷新失败保留旧值与旧的成功时间，成功才更新时间", () => {
    const glm = panelStateFixture.accounts.find((a) => a.account.name === "GLM 团队");
    expect(glm?.error).toBe("网络错误，展示缓存数据");
    expect(glm?.fetched_at).toBe(1785124800);
    expect(glm?.quota?.weekly?.percent_remaining).toBe(80);
    expect(glm?.low_warning).toBe(false);
    const kimi = panelStateFixture.accounts.find((a) => a.account.name === "账号 1");
    expect(kimi?.quota?.weekly).toBeUndefined();
    expect(kimi?.quota?.five_hour?.percent_remaining).toBe(50);
    const legacy = panelStateFixture.accounts.find((a) => a.account.name === "老账号");
    expect(legacy?.quota).toBeNull();
    expect(legacy?.low_warning).toBe(false);
    expect(legacy?.monthly?.total_pct).toBe(91.5);
    expect(kimi?.error).toBeNull();
    expect(kimi?.fetched_at).toBe(1785124830);
  });
});
