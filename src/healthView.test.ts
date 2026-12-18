// 展示模型的单测：输入是 Rust serde 实际序列化的样本（缺字段 / null 的形态就是真实下发的形态），
// 输出是界面文案。重点盯四件事——实测零、失败保留旧值、未归属不可信、秒与毫秒。
import { beforeEach, describe, expect, it } from "vitest";
import type { TFunction } from "i18next";
import i18n from "./i18n";
import type { AccountHealth, DataHealth, ScanHealth, SourceHealth } from "./types";
import {
  accountViews,
  localClock,
  localScanRows,
  overallView,
  relativeTime,
  trustedTokens,
  unassignedView,
} from "./healthView";
import {
  dataHealthFixture,
  localScanFixture,
  type DataHealthFixture,
} from "./test/fixtures";

const NOW = dataHealthFixture.covered.now;
const CLOCK = localClock(1785124800);

/** 切语言并返回 i18next 的 t 函数 */
async function use(lang: "zh" | "en"): Promise<TFunction> {
  await i18n.changeLanguage(lang);
  return i18n.t.bind(i18n);
}

beforeEach(async () => {
  await i18n.changeLanguage("zh");
});

describe("实测零：只有覆盖完整的 0 才当实测值", () => {
  it("trustedTokens 三种输入三种输出", () => {
    expect(trustedTokens(0, true)).toBe("0");
    expect(trustedTokens(450, true)).toBe("450");
    expect(trustedTokens(1_460_000, true)).toBe("1.5M");
    expect(trustedTokens(450, false)).toBe("≥450");
    expect(trustedTokens(0, false)).toBe("—");
  });

  it("真实扫描样本：今日没事件且覆盖完整 → 0；覆盖不完整 → ≥N", () => {
    const quiet = localScanFixture.coverage_ok.quiet_today;
    expect(quiet.today_tokens).toBe(0);
    expect(trustedTokens(quiet.today_tokens, quiet.measured === true)).toBe("0");
    const lower = localScanFixture.partial.lower_bound;
    expect(lower.measured).toBe(false);
    expect(trustedTokens(lower.today_tokens, lower.measured === true)).toBe("≥450");
  });

  it("未归属汇总：可信与不可信", async () => {
    const t = await use("zh");
    const covered = unassignedView(localScanFixture.coverage_ok.health.unassigned, t);
    expect(covered.todayText).toBe("450");
    // 1450 的双精度值略小于 1.45：一位小数显示为 1.4K
    expect(covered.weekText).toBe("1.4K");
    expect(covered.eventsText).toBe("6");
    expect(covered.trusted).toBe(true);
    expect(covered.periodText).toBe("统计时段 2026-07-25 至 2026-07-27");
    const partial = unassignedView(localScanFixture.partial.health.unassigned, t);
    expect(partial.todayText).toBe("≥450");
    expect(partial.eventsText).toBe("≥6");
    expect(partial.trusted).toBe(false);
  });
});

describe("相对时间与单位", () => {
  it("边界：恰好落在档位切换点上", async () => {
    const t = await use("zh");
    expect(relativeTime(null, NOW, t)).toBeNull();
    expect(relativeTime(NOW, NOW, t)).toBe(`刚刚 · ${localClock(NOW)}`);
    expect(relativeTime(NOW - 9, NOW, t)).toContain("刚刚");
    expect(relativeTime(NOW - 10, NOW, t)).toContain("10 秒前");
    expect(relativeTime(NOW - 59, NOW, t)).toContain("59 秒前");
    expect(relativeTime(NOW - 60, NOW, t)).toContain("1 分钟前");
    expect(relativeTime(NOW - 3599, NOW, t)).toContain("59 分钟前");
    expect(relativeTime(NOW - 3600, NOW, t)).toContain("1 小时前");
    expect(relativeTime(NOW - 86399, NOW, t)).toContain("23 小时前");
    expect(relativeTime(NOW - 86400, NOW, t)).toContain("1 天前");
    // 时钟回拨 / 机器间偏差：未来的时刻按「刚刚」计，不出现负数
    expect(relativeTime(NOW + 300, NOW, t)).toContain("刚刚");
  });

  it("来源行的 last_event_at 是毫秒：换算成秒再算相对时间", async () => {
    const t = await use("zh");
    const rows = localScanRows(localScanFixture.coverage_ok.health, t, NOW);
    const kimi = rows.find((row) => row.label === "Kimi CLI");
    // 10:30:00 → 12:00:30，相差 1 小时 30 分 → 「1 小时前」（若把毫秒当秒会得到几万年）
    expect(kimi?.timeText).toBe(`最近用量 1 小时前 · ${localClock(1785119400)}`);
  });
});

describe("账号来源行（Rust 样本）", () => {
  const accounts = dataHealthFixture.covered.accounts;

  it("中文：状态、时间与备注", async () => {
    const t = await use("zh");
    const views = accountViews(accounts, t, NOW);
    expect(views.map((v) => v.name)).toEqual(["工作号", "账号 1", "DeepSeek", "GLM 团队", "老账号"]);

    // 工作号（OAuth）：配额 30 秒前；月度既无数据也未配凭证 → 未配置、无时间；
    // 额度有数据而月度没有 → 部分结果
    const oauth = views[0];
    expect(oauth.rows.map((row) => row.label)).toEqual(["官方额度", "网页月度总量"]);
    expect(oauth.rows[0]).toMatchObject({ tone: "ok", stateText: "新鲜", note: null });
    expect(oauth.rows[0].timeText).toBe(`30 秒前 · ${CLOCK}`);
    expect(oauth.rows[1]).toMatchObject({ tone: "muted", stateText: "未配置", timeText: null });
    expect(oauth.partial).toBe(true);

    // 账号 1：配额刚刷新；月度是旧缓存的已过期数据、时间未知、登录态已失效 → 部分结果。
    // 有旧数据（即使不知道多久以前的），失败只能说「显示上次成功的数据」
    const kimi = views[1];
    expect(kimi.rows[0].timeText).toContain("刚刚");
    expect(kimi.rows[1]).toMatchObject({ tone: "warn", stateText: "已过期", timeText: null });
    expect(kimi.rows[1].note).toBe(
      "网页登录态已过期，请更新网页凭证；最近一次刷新失败（凭证无效或已过期），显示的是上次成功的数据；数据时间未知（来自旧版本缓存）",
    );
    expect(kimi.rows[1].note).not.toContain("还没有拿到过数据");
    expect(kimi.partial).toBe(true);

    // DeepSeek：只有余额来源
    const deepseek = views[2];
    expect(deepseek.rows.map((row) => row.label)).toEqual(["账户余额"]);
    expect(deepseek.rows[0]).toMatchObject({ tone: "ok", stateText: "新鲜" });

    // GLM 团队号：最近一次刷新失败，但旧值与旧的成功时间照常显示
    const glm = views[3];
    expect(glm.rows[0]).toMatchObject({ tone: "warn", stateText: "新鲜" });
    expect(glm.rows[0].timeText).toBe(`30 秒前 · ${CLOCK}`);
    expect(glm.rows[0].note).toBe("最近一次刷新失败（网络不可达），显示的是上次成功的数据");
    expect(glm.partial).toBe(false);

    // 老账号：缓存已超出刷新周期
    const legacy = views[4];
    expect(legacy.rows[0]).toMatchObject({ tone: "warn", stateText: "已过期" });
    expect(legacy.rows[0].timeText).toContain("7 分钟前");
    expect(legacy.rows[0].note).toBeNull();
    expect(legacy.partial).toBe(true);
    expect(legacy.providerText).toBe("Kimi");
  });

  it("英文：备注分隔符是英文分号加空格", async () => {
    const t = await use("en");
    const kimi = accountViews(accounts, t, NOW)[1];
    expect(kimi.rows[0].timeText).toBe(`just now · ${CLOCK}`);
    expect(kimi.rows[0].stateText).toBe("Fresh");
    expect(kimi.rows[1].stateText).toBe("Stale");
    expect(kimi.rows[1].note).toBe(
      "Web login expired — update the web credential; Last refresh failed (Credential invalid or expired); showing the last successful data; Data time unknown (from an older version's cache)",
    );
    const glm = accountViews(accounts, t, NOW)[3];
    expect(glm.rows[0].note).toBe(
      "Last refresh failed (Network unreachable); showing the last successful data",
    );
    // 英文里不能出现全角分号
    for (const view of accountViews(accounts, t, NOW)) {
      for (const row of view.rows) expect(row.note ?? "").not.toContain("；");
    }
  });
});

describe("缺字段与 null", () => {
  /** 去掉可选 / 可空字段后的样本（旧后端或字段省略时的形态） */
  function strip(account: AccountHealth): Record<string, unknown> {
    const quota = { ...account.quota } as Record<string, unknown>;
    delete quota.age_secs;
    delete quota.error;
    delete quota.auth_expired;
    return { ...account, monthly: undefined, quota };
  }

  it("缺 age_secs / error / auth_expired / monthly 也能成行", async () => {
    const t = await use("zh");
    const bare = strip(dataHealthFixture.covered.accounts[0]);
    const [view] = accountViews([bare as unknown as AccountHealth], t, NOW);
    expect(view.rows.length).toBe(1);
    expect(view.rows[0]).toMatchObject({ stateText: "新鲜", note: null, tone: "ok" });
    expect(view.rows[0].timeText).toBe(`30 秒前 · ${CLOCK}`);
  });

  it("从未成功过的失败不说「显示的是上次成功的数据」", async () => {
    const t = await use("zh");
    const source = {
      state: "unavailable",
      last_success_at: null,
      age_secs: null,
      error: "timeout",
      auth_expired: false,
    };
    const [view] = accountViews(
      [{ ...dataHealthFixture.covered.accounts[2], quota: source } as AccountHealth],
      t,
      NOW,
    );
    expect(view.rows[0]).toMatchObject({ tone: "err", stateText: "不可用", timeText: null });
    expect(view.rows[0].note).toBe("刷新失败（请求超时），还没有拿到过数据");
    expect(view.rows[0].note).not.toContain("上次成功");
  });

  it("从未扫描的本地部分：没有时间、没有来源行、未归属不可信", async () => {
    const t = await use("zh");
    const local: ScanHealth = {
      ...localScanFixture.coverage_ok.health,
      state: "never",
      last_scan_at: null,
      first_scan_at: null,
      sources: [],
      lines: { usage: 0, non_usage: 0, unrecognized: 0, duplicates: 0 },
      unassigned: {
        today_tokens: 0,
        week_tokens: 0,
        retained_tokens: 0,
        events: 0,
        period_start_date: null,
        period_end_date: "2026-07-27",
        measured: false,
      },
    };
    expect(localScanRows(local, t, NOW)).toEqual([]);
    const unassigned = unassignedView(local.unassigned, t);
    expect(unassigned.todayText).toBe("—");
    expect(unassigned.periodText).toBeNull();
    expect(unassigned.trusted).toBe(false);
  });
});

describe("本地来源行与整轮汇总", () => {
  it("齐全：每个来源的状态与数字来自样本", async () => {
    const t = await use("zh");
    const rows = localScanRows(dataHealthFixture.covered.local, t, NOW);
    const byLabel = (label: string) => rows.find((row) => row.label === label);
    expect(byLabel("Kimi CLI")).toMatchObject({
      tone: "ok",
      stateText: "正常",
      timeText: `最近用量 1 小时前 · ${localClock(1785119400)}`,
    });
    expect(byLabel("Kimi CLI")?.note).toBe(
      "文件 1 个 · 用量 3 条 · 非用量 1 条 · 重复 0 条 · 未识别 2 条 · 写入中 1 个 · 未归属 3 条",
    );
    expect(byLabel("Claude Code")?.note).toBe(
      "文件 2 个 · 用量 1 条 · 非用量 0 条 · 重复 1 条",
    );
    expect(byLabel("额外目录 1")).toMatchObject({ tone: "muted", stateText: "未配置" });
    expect(byLabel("Codex")).toMatchObject({ tone: "muted", stateText: "未安装" });
    expect(byLabel("OpenCode")).toMatchObject({ tone: "muted", stateText: "未安装" });
    expect(byLabel("ZCode")).toMatchObject({ tone: "muted", stateText: "未安装" });
  });

  it("有来源读不到：标红并说明没读到", async () => {
    const t = await use("zh");
    const rows = localScanRows(dataHealthFixture.partial.local, t, NOW);
    const unreachable = rows.find((row) => row.stateText === "不可达");
    expect(unreachable).toMatchObject({
      tone: "err",
      note: "本轮没读到，既有进度保留，下次续扫",
    });
    expect(unreachable?.label).toBe("额外目录 1");
    // 其余来源照常出数
    expect(rows.find((row) => row.label === "Kimi CLI")?.stateText).toBe("正常");
  });

  it("汇总徽标：读不到 / 刷新失败 → 留意错误；全部正常 → 正常", async () => {
    const t = await use("zh");
    // 样本里有登录态过期的月度来源：整体是「有来源读不到或刷新失败」
    expect(overallView(dataHealthFixture.covered, t)).toEqual({
      tone: "err",
      text: "有来源读不到或刷新失败",
    });
    expect(overallView(dataHealthFixture.partial, t).tone).toBe("err");

    // 全部新鲜且没有备注 → 正常
    const freshSource = (source: SourceHealth): SourceHealth => ({
      ...source,
      state: "fresh",
      last_success_at: NOW - 30,
      age_secs: 30,
      error: null,
      auth_expired: false,
    });
    const healthy: DataHealth = {
      ...dataHealthFixture.covered,
      accounts: dataHealthFixture.covered.accounts.map((account) => ({
        ...account,
        quota: freshSource(account.quota),
        monthly: account.monthly === null ? null : freshSource(account.monthly),
      })),
    };
    expect(overallView(healthy, t)).toEqual({ tone: "ok", text: "数据都在刷新周期内" });

    // 全部已过期 → 留意
    const stale: DataHealthFixture["covered"] = {
      ...healthy,
      local_state: "stale",
      accounts: healthy.accounts.map((account) => ({
        ...account,
        quota: { ...account.quota, state: "stale" },
      })),
    };
    expect(overallView(stale, t)).toEqual({ tone: "warn", text: "有数据已过期或还没有结果" });
  });
});
