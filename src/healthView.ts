// 健康页的展示模型（纯函数，便于单测）：把 DataHealth 契约翻成本地化的行与色调。
// 只做翻译与取舍，不做任何猜测——没有的时间不编、覆盖不完整的 0 不当实测值显示。
// 时间单位约定：契约里的时间戳除 LocalSourceHealth.last_event_at（epoch 毫秒）外
// 一律是 epoch 秒，换算只在这里做一次。

import type { TFunction } from "i18next";
import type {
  AccountHealth,
  DataHealth,
  KindCount,
  LocalSourceState,
  ScanHealth,
  SourceHealth,
  UnassignedSummary,
} from "./types";

/** 行 / 徽标的色调：ok=正常；warn=需要留意（过期、最近一次失败）；err=读不到；
 *  muted=不适用（未配置、未安装、还没有结果） */
export type Tone = "ok" | "warn" | "err" | "muted";

/** 一行来源的展示数据 */
export interface SourceRow {
  key: string;
  /** 来源名（已本地化） */
  label: string;
  tone: Tone;
  /** 状态文案 */
  stateText: string;
  /** 时间文案（相对时间 + 本地时刻）；没有可报的时间为 null，不编 */
  timeText: string | null;
  /** 备注：错误类别 / 鉴权过期 / 本轮文件与行数摘要 */
  note: string | null;
}

/** 一个账号的展示数据 */
export interface AccountView {
  key: string;
  name: string;
  providerText: string;
  /** 适用来源（已本地化，顿号连接） */
  capsText: string;
  /** 额度正常但月度读不到 / 没配：只有一部分来源有结果 */
  partial: boolean;
  rows: SourceRow[];
}

export interface Overall {
  tone: Tone;
  text: string;
}

const UNRECOGNIZED_KINDS = [
  "invalid_json",
  "missing_time",
  "missing_identity",
  "malformed",
] as const;

/** token 数紧凑格式化（与面板口径一致）：≥1e6 → "1.2M"，≥1000 → "12.8K"，否则原样 */
export function formatTokens(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return String(n);
}

/** 字段是否下发了：契约里的可空字段正常是 null；键整个缺失（旧载荷）也按「没有」处理 */
const present = <T>(value: T | null | undefined): value is T =>
  value !== null && value !== undefined;

/**
 * 实测零规则：只有覆盖完整（measured）时数字才是实测值，0 照常显示；
 * 覆盖不完整时账本只是下界——大于 0 写成「≥N」，等于 0 写「—」（不知道是不是真没有）。
 * measured 缺省 / null（没有这个键）时不下结论，照常显示（与 localTokensText 一致）
 */
export function trustedTokens(tokens: number, measured: boolean | null | undefined, ambiguous = false): string {
  if (ambiguous) return tokens > 0 ? `≈${formatTokens(tokens)}` : "—";
  if (measured !== false) return formatTokens(tokens);
  return tokens > 0 ? `≥${formatTokens(tokens)}` : "—";
}

function pad(n: number): string {
  return String(n).padStart(2, "0");
}

/** epoch 秒 → 本地时刻 "YYYY-MM-DD HH:mm"（不依赖系统区域设置，测试可复现） */
export function localClock(seconds: number): string {
  const d = new Date(seconds * 1000);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** 「多久以前 + 本地时刻」。`atSeconds` 为 null 时返回 null；未来的时刻按「刚刚」计 */
export function relativeTime(
  atSeconds: number | null,
  nowSeconds: number,
  t: TFunction,
): string | null {
  if (atSeconds === null) return null;
  const age = Math.max(0, nowSeconds - atSeconds);
  const rel =
    age < 10
      ? t("dataHealth.time.justNow")
      : age < 60
        ? t("dataHealth.time.secondsAgo", { n: age })
        : age < 3600
          ? t("dataHealth.time.minutesAgo", { n: Math.floor(age / 60) })
          : age < 86400
            ? t("dataHealth.time.hoursAgo", { n: Math.floor(age / 3600) })
            : t("dataHealth.time.daysAgo", { n: Math.floor(age / 86400) });
  return `${rel} · ${localClock(atSeconds)}`;
}

function remoteSourceRow(
  kind: "quota" | "monthly",
  label: string,
  source: SourceHealth,
  t: TFunction,
  now: number,
): SourceRow {
  const notes: string[] = [];
  // 有旧数据（新鲜或已过期）：刷新失败只是沿用上次成功的值；没有旧数据才是「还没拿到过」。
  // 注意不能用「成功时间是否为空」判断——v1.12.0 的缓存有数据但没记月度成功时间
  const hasOldData = source.state === "fresh" || source.state === "stale";
  if (source.auth_expired === true) notes.push(t("dataHealth.authExpired"));
  if (present(source.error)) {
    const error = t(`dataHealth.error.${source.error}`);
    notes.push(
      hasOldData
        ? t("dataHealth.failedNote", { error })
        : t("dataHealth.failedNoData", { error }),
    );
  }
  // 有数据但不知道多久以前的（v1.12.0 的月度缓存没记成功时间）
  if (source.state === "stale" && source.last_success_at === null) {
    notes.push(t("dataHealth.timeUnknown"));
  }
  const tone: Tone =
    source.state === "fresh"
      ? notes.length > 0
        ? "warn"
        : "ok"
      : source.state === "stale"
        ? "warn"
        : source.state === "unavailable"
          ? "err"
          : "muted";
  return {
    key: kind,
    label,
    tone,
    stateText: t(`dataHealth.state.${source.state}`),
    // 普通刷新失败沿用最后一次成功的时间：时间照报，失败原因另注
    timeText: relativeTime(source.last_success_at ?? null, now, t),
    note: notes.length > 0 ? notes.join(t("dataHealth.listSeparator")) : null,
  };
}

/** 远端来源逐账号成行：能力表决定列哪些来源（余额 / 额度，月度只在适用时出现） */
export function accountViews(accounts: AccountHealth[], t: TFunction, now: number): AccountView[] {
  return accounts.map((account) => {
    const caps: string[] = [];
    if (account.caps.quota) caps.push(t("dataHealth.source.quota"));
    if (account.caps.balance) caps.push(t("dataHealth.source.balance"));
    if (account.caps.monthly) caps.push(t("dataHealth.source.monthly"));
    if (account.caps.membership) caps.push(t("dataHealth.source.membership"));
    const rows = [
      remoteSourceRow(
        "quota",
        account.caps.balance ? t("dataHealth.source.balance") : t("dataHealth.source.quota"),
        account.quota,
        t,
        now,
      ),
    ];
    const monthly = account.monthly;
    if (present(monthly)) {
      rows.push(remoteSourceRow("monthly", t("dataHealth.source.monthly"), monthly, t, now));
    }
    const quotaHasData = account.quota.state === "fresh" || account.quota.state === "stale";
    const monthlyMissing =
      present(monthly) &&
      (monthly.state === "unavailable" ||
        monthly.state === "not_configured" ||
        monthly.state === "never" ||
        monthly.auth_expired === true);
    return {
      key: account.account_id,
      name: account.account_name,
      providerText: t(`dataHealth.provider.${account.provider}`),
      capsText: caps.join(" · "),
      partial: quotaHasData && monthlyMissing,
      rows,
    };
  });
}

/** 该状态的来源本轮是否真的读到了内容（ok / empty 才有文件数、行数可报） */
export function sourceWasScanned(state: LocalSourceState): boolean {
  return state === "ok" || state === "empty";
}

/** 未识别日志「类别 条数」串；没有未识别日志为 null。将来新增的类别按原样显示 */
export function unrecognizedBreakdown(kinds: KindCount[], t: TFunction): string | null {
  const parts = kinds
    .filter((entry) => entry.count > 0)
    .map((entry) =>
      `${(UNRECOGNIZED_KINDS as readonly string[]).includes(entry.kind) ? t(`dataHealth.unrecognized.${entry.kind}`) : entry.kind} ${entry.count}`,
    );
  return parts.length > 0 ? parts.join(" · ") : null;
}

/** 本地来源逐条成行：标签只含种类 + 序号（或 WSL 发行版名），不含路径 */
export function localScanRows(local: ScanHealth, t: TFunction, now: number): SourceRow[] {
  return local.sources.map((source, index) => {
    const base = t(`dataHealth.local.kind.${source.kind}`);
    const sameKind = local.sources.filter((other) => other.kind === source.kind).length;
    const label =
      source.label !== null
        ? `${base} · ${source.label}`
        : sameKind > 1 || source.kind === "extra_dir"
          ? `${base} ${source.ordinal}`
          : base;
    const notes: string[] = [];
    let timeText: string | null = null;
    let tone: Tone;
    if (sourceWasScanned(source.state)) {
      tone = "ok";
      notes.push(t("dataHealth.local.files", { n: source.files }));
      notes.push(
        t("dataHealth.local.lines", {
          usage: source.lines.usage,
          non: source.lines.non_usage,
          dup: source.lines.duplicates,
        }),
      );
      const unrecognized = source.unrecognized.reduce((sum, entry) => sum + entry.count, 0);
      if (unrecognized > 0) notes.push(t("dataHealth.local.unrecognized", { n: unrecognized }));
      if (source.partial_tails > 0) {
        notes.push(t("dataHealth.local.partialTails", { n: source.partial_tails }));
      }
      if (source.unassigned_events > 0) {
        notes.push(t("dataHealth.local.unassignedEvents", { n: source.unassigned_events }));
      }
      // last_event_at 是 epoch 毫秒：换算成秒再走同一个相对时间函数
      const at = source.last_event_at === null ? null : Math.floor(source.last_event_at / 1000);
      const rel = relativeTime(at, now, t);
      timeText = rel === null ? null : t("dataHealth.local.lastEvent", { time: rel });
    } else {
      tone =
        source.state === "unreachable" ||
        source.state === "timeout" ||
        source.state === "read_error" ||
        source.state === "ambiguous_pairing"
          ? "err"
          : "muted";
      if (tone === "err" && source.state !== "ambiguous_pairing") notes.push(t("dataHealth.local.notRead"));
      if (source.state === "idle") notes.push(t("dataHealth.local.idleNote"));
    }
    return {
      key: `${source.kind}-${index}`,
      label,
      tone,
      stateText: t(`dataHealth.local.state.${source.state}`),
      timeText,
      note: notes.length > 0 ? notes.join(" · ") : null,
    };
  });
}

export interface UnassignedView {
  todayText: string;
  weekText: string;
  retainedText: string;
  eventsText: string;
  /** 统计时段；从未有过未归属记录为 null */
  periodText: string | null;
  /** 数字可信（本轮扫描覆盖完整） */
  trusted: boolean;
}

/** 未归属汇总：覆盖不完整时 0 显示为「—」、非零显示为「≥N」 */
export function unassignedView(summary: UnassignedSummary, t: TFunction): UnassignedView {
  return {
    todayText: trustedTokens(summary.today_tokens, summary.measured, summary.ambiguous_pairing),
    weekText: trustedTokens(summary.week_tokens, summary.measured, summary.ambiguous_pairing),
    retainedText: trustedTokens(summary.retained_tokens, summary.measured, summary.ambiguous_pairing),
    eventsText: trustedTokens(summary.events, summary.measured, summary.ambiguous_pairing),
    periodText: present(summary.period_start_date)
      ? t("dataHealth.unassigned.period", {
          start: summary.period_start_date,
          end: summary.period_end_date,
        })
      : null,
    // 只有明确标了「覆盖不完整」才提示不可信
    trusted: summary.measured !== false,
  };
}

/** 整轮本地扫描的文案 */
export function scanStateText(local: ScanHealth, t: TFunction): string {
  return t(`dataHealth.local.scan.${local.state}`);
}

/** 汇总：有来源读不到 / 刷新失败 → err；有过期或还没有结果 → warn；其余 ok */
export function overallView(health: DataHealth, t: TFunction): Overall {
  const sources = health.accounts.flatMap((account) =>
    present(account.monthly) ? [account.quota, account.monthly] : [account.quota],
  );
  const broken =
    health.local.state === "partial" ||
    sources.some(
      (source) =>
        source.state === "unavailable" || source.auth_expired === true || present(source.error),
    );
  const attention =
    health.local_state === "stale" ||
    health.local_state === "never" ||
    sources.some((source) => source.state === "stale" || source.state === "never");
  if (broken) return { tone: "err", text: t("dataHealth.overall.degraded") };
  if (attention) return { tone: "warn", text: t("dataHealth.overall.attention") };
  return { tone: "ok", text: t("dataHealth.overall.ok") };
}
