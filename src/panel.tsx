import { pageDesiredHeight } from "./panelHeight";
import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { useTranslation } from "react-i18next";
import "./styles.css";
import i18n, { resolveLang } from "./i18n";
import { useTheme } from "./theme";
import type { AccountPanel, HistoryPoint, PanelState, QuotaDetail, UpdateInfo } from "./types";
import { convertFileSrc } from "@tauri-apps/api/core";
import { BACKGROUND_PRESETS, checkUpdate, getLocalUsage, getLocalUsagePreview, getPanelState, getSettings, reorderAccounts, getUsageHistory, isTauri, refreshNow, openSettings, openExternalUrl, onLocalUsageUpdated, onQuotaUpdated, onSettingsChanged, onUpdateInfo, setPanelContentHeight, setPanelGlass } from "./ipc";
import { UsageCard, resetTimeText } from "./components/UsageCard";
import { HeroPair } from "./components/HeroPair";
import { MonthlyCard } from "./components/MonthlyCard";
import { TrendCard } from "./components/TrendCard";
import { LocalUsageCard, type PanelUsage } from "./components/LocalUsageCard";
import { MembershipCard } from "./components/MembershipCard";
import { BoosterCard } from "./components/BoosterCard";
import { ErrorBanner } from "./components/ErrorBanner";
import { EmptyState } from "./components/EmptyState";
import { DeepSeekBalanceCard, formatMoney, validCnyAmount } from "./components/DeepSeekBalanceCard";
import { Tuanzi } from "./components/Tuanzi";
import { RecentUsage } from "./components/RecentUsage";
import { QuotaOverview } from "./components/QuotaAssistant";
import { accountWindows, overviewWindows, validEstimates } from "./quotaAdvice";

/** epoch 秒 → 本地时间 HH:mm:ss */
function formatFetchedAt(epochSec: number): string {
  const d = new Date(epochSec * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

/** 拖拽 commit 阈值（px）：越过才捕获指针并 1:1 跟手，之前放行页内点击 */
const DRAG_COMMIT_PX = 10;
/** 滚轮翻页累积阈值（delta 像素，200ms 静默后重新累积）：触摸板轻微滚动不翻页 */
const WHEEL_FLIP_ACCUM = 50;
/** 弹簧响应（秒，越小越利落）：非"时长"——沉降时间由参数涌现 */
const SPRING_RESPONSE = 0.35;
/** 阻尼比：1.0 = 临界阻尼（默认不回弹）；0.8 = 甩动释放专用的轻微回弹 */
const SPRING_DAMPING_DEFAULT = 1.0;
const SPRING_DAMPING_FLICK = 0.8;
/** 判定「甩动」的释放速度下限（px/s）：超过才允许回弹 */
const FLICK_VELOCITY = 250;

/** §6 动量投影：指数衰减模型预测松手后的滑行距离（px），手感同 iOS 滚动 */
function project(velocity: number, decelerationRate = 0.998): number {
  return (velocity / 1000) * (decelerationRate / (1 - decelerationRate));
}

/** §9 橡皮筋边界：越过边界越多跟随越少（渐进阻尼，不硬停） */
function rubberband(overshoot: number, dimension: number, constant = 0.55): number {
  return (overshoot * dimension * constant) / (dimension + constant * Math.abs(overshoot));
}

/** 跟随系统「减少动态效果」（Windows 辅助功能关动画时命中）：翻页降级为 200ms 淡入淡出 */
function usePrefersReducedMotion(): boolean {
  const [reduced, setReduced] = useState(() => window.matchMedia("(prefers-reduced-motion: reduce)").matches);
  useEffect(() => {
    const mq = window.matchMedia("(prefers-reduced-motion: reduce)");
    const onChange = () => setReduced(mq.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);
  return reduced;
}

/** 内容高度自适应：观测当前页的 .page-body，内容/页码变化时把目标窗口高（内容+圆点+底栏+chrome）
 *  推给后端；后端据此重算窗口尺寸并重定位（隐藏时记忆，show 时校准）。
 *  切页期高度冻结（issue #48 第二轮，B 招）：切页起步时已按「两页取大」瞬时预长
 *  （preGrowFor 读 pageHeightsRef 实测记忆），冻结期（freezeRef）内 measure 只记录实测高、
 *  不上报——滑动全程零 set_size；弹簧沉降 / jumpWithFade 淡入结束时冲刷一次终审
 *  （measure(true)）。收矮/补高走后端 250ms/240Hz 缓动（animate=true，领导实机对比
 *  瞬时版后拍板；瞬时 set_size 会作废旧动画序号，与下一翻预长不踩踏）。
 *  非冻结期（面板开着的日常数据到达）：长高瞬时、压矮立即发（不等沉降——静息态
 *  没有弹簧会来沉降，fresh 打开会停在配置高不收矮，be15f90 遗留的开口，本轮修）。 */
function usePanelContentHeight(
  page: number,
  ready: boolean,
  settleCbsRef: React.MutableRefObject<Array<() => void>>,
  freezeRef: React.MutableRefObject<boolean>,
  pageHeightsRef: React.MutableRefObject<Map<number, number>>,
  rafRef: React.MutableRefObject<number | null>,
  settleGuardRef: React.MutableRefObject<(page: number) => boolean>,
) {
  useEffect(() => {
    if (!ready || !isTauri) return;
    // 页码已切换：上一页挂起的「沉降后压矮」作废，由新页的测高重新决策
    settleCbsRef.current = [];
    const track = document.querySelector(".pager-track");
    const pageBody = track?.children[page]?.querySelector(".page-body");
    if (!(pageBody instanceof HTMLElement)) {
      return;
    }
    let raf = 0;
    let recheckTimer = 0; // 终审「内容未齐」跳收后的 +400ms 补测定时器（effect 清理时取消）
    // final=false：常规测高（冻结期/压矮挂到沉降时刻）；final=true：沉降终审（立即发，不再挂起）
    const measure = (final = false) => {
      const desired = pageDesiredHeight(pageBody);
      if (desired === null) return;
      // 实测高记忆：B 招「两页取大」预长与 C 招闲时预热共用（每次测到都刷新，内容变高记忆跟随）
      pageHeightsRef.current.set(page, desired);
      const cur = window.innerHeight;
      if (freezeRef.current && !final) {
        // 切页冻结期：滑动全程零 set_size，一律挂到沉降终审统一瞬时到位
        settleCbsRef.current = [() => measure(true)];
        return;
      }
      if (desired > cur + 0.5) {
        // 长高立即瞬时发（animate=false）：一步到位既防高页内容在旧矮窗口溢出，
        // 又不在滑动途中播后端高度缓动；同时作废挂起的压矮补发（防沉降后按旧值压矮）
        settleCbsRef.current = [];
        setPanelContentHeight(desired, false);
      } else if (desired < cur - 2) {
        // 压矮分两态：过渡在播（弹簧在跑/冻结期，已由上面冻结分支拦下或在此判定）挂沉降终审——
        // 动画途中压矮会让正在滑出的高页瞬间溢出（滚动条一闪而过 + 内容被裁切）；
        // 静息态（rafRef 空且未冻结，如 fresh 打开/数据到达）没有高页在滑，立即发
        // （等沉降会永远不到：没翻页就没有弹簧，be15f90 遗留的开口）。
        // 发送走 animate=true：后端 250ms/240Hz 缓动收矮（领导实机对比瞬时版后拍板）；
        // 后端瞬时 set_size 会作废旧动画序号，与下一翻预长不踩踏
        if (final || rafRef.current === null) {
          // 内容未齐守卫（收矮步进实验实机抓到的冷启动竞态，与 pacing 无关）：
          // 终审时该页数据卡片还在路上（历史/本地统计首拉未完成或加载动画在播），
          // 实测高是半成品——本次不收矮（宁可窗口暂大），+400ms 补测兜底；
          // 数据到达撑高内容另有 RO 补测接管（长高恒即时）
          if (final && settleGuardRef.current(page)) {
            window.clearTimeout(recheckTimer);
            recheckTimer = window.setTimeout(() => measure(true), 400);
          } else {
            setPanelContentHeight(desired, true);
          }
        } else {
          settleCbsRef.current = [() => measure(true)];
        }
      } else if (page === 0) {
        // A rapid tab reversal can reach the previous size before the first shrink frame.
        setPanelContentHeight(desired, false);
      }
    };
    // rAF 合并同一帧内的多次布局变化；后端另有 2px 阈值防抖
    const schedule = () => {
      cancelAnimationFrame(raf);
      raf = requestAnimationFrame(() => measure());
    };
    const ro = new ResizeObserver(schedule);
    ro.observe(pageBody);
    // A final empty/error state may be exactly as tall as the loading label.
    const tabs = page === 0 ? new MutationObserver(schedule) : null;
    tabs?.observe(pageBody, { childList: true });
    return () => {
      cancelAnimationFrame(raf);
      window.clearTimeout(recheckTimer);
      tabs?.disconnect();
      ro.disconnect();
    };
  }, [page, ready, settleCbsRef, freezeRef, pageHeightsRef, rafRef, settleGuardRef]);
}

/** 单账号页：页头账号名 + 该账号的卡片组（复用现有卡片，数据全部按账号取）。
 *  极简模式只保留页头、提示和当前套餐的额度。 */
function AccountPage({
  panel,
  history,
  localUsage,
  minimal,
  active,
  onRetry,
  onOpenSettings,
  analysis, now, freshness, threshold, loading,
}: {
  loading: boolean;
  analysis: boolean;
  now: number;
  freshness: number;
  threshold: number;
  panel: AccountPanel;
  /** 该账号的历史采样点；null = 尚未加载 */
  history: HistoryPoint[] | null;
  /** 该账号的本地 token 统计（按 CLI 凭证归属）；null = 尚未加载 */
  localUsage: PanelUsage | null | undefined;
  /** 极简模式隐藏趋势、本地统计、会员和钱包 */
  minimal: boolean;
  /** 是否当前页：非当前页跳过渲染（content-visibility，styles.css .page.active） */
  active: boolean;
  onRetry: () => void;
  onOpenSettings: () => void;
}) {
  const { t } = useTranslation();
  const quota = panel.quota;
  const isDeepSeek = panel.account.provider === "deepseek";
  // GLM 页复用 Kimi 额度卡（额度本就映射进 KimiQuota 契约），跳过月度/总额/Booster 卡（本地统计卡照常显示）
  const isGlm = panel.account.provider === "glm";
  const balance = panel.deepseek_balance ?? null;
  const { five, weekly, monthly } = accountWindows(panel);
  const hasReading = Boolean(five || weekly || monthly || quota?.total);
  const monthFresh = !!panel.monthly_live && (panel.monthly_from_quota || !panel.monthly_error)
    && panel.monthly_sampled_at != null && panel.monthly_sampled_at <= now
    && now - panel.monthly_sampled_at <= freshness;
  const estimates = analysis ? validEstimates(panel, now, freshness) : undefined;
  const statusClock = panel.error === null && panel.fetched_at !== null && panel.fetched_at <= now
    && now - panel.fetched_at <= freshness ? now : undefined;

  return (
    <section className={`page${active ? " active" : ""}`}>
      {/* page-body：内容流容器（fit-content 供窗口自适应测高） */}
      <div className="page-body">
      <header className="page-head">
        <span className="page-title">{panel.account.name}</span>
        {/* 提供商徽章：Kimi / DeepSeek / GLM 分色胶囊，样式由 .page-head flex 与名称胶囊居中对齐 */}
        <span className={`badge provider-badge pb-${panel.account.provider}`}>{isDeepSeek ? "DeepSeek" : isGlm ? "GLM" : "Kimi"}</span>
      </header>
      {/* 该账号未配置任何凭证：页内引导（不挡其他账号页） */}
      {!panel.credential ? (
        <EmptyState onOpenSettings={onOpenSettings} />
      ) : isDeepSeek ? (
        /* DeepSeek 页：余额卡 + 不可用横幅 + 错误横幅（极简模式照旧这一张卡） */
        balance === null && panel.error === null && loading ? (
          /* 有凭证但还没有任何数据（首刷进行中）：页内加载动画 */
          <div className="page-loading">
            <div className="spinner" />
            <p className="muted-text">{t("panel.loading")}</p>
          </div>
        ) : (
          <>
            {panel.error !== null && <ErrorBanner error={panel.error} onRetry={onRetry} />}
            {balance !== null && balance.availability_reported === true && !balance.is_available && (
              <div className="error-banner">
                <span className="error-text">{t("deepseek.unavailableBanner")}</span>
              </div>
            )}
            {balance !== null && (
              <DeepSeekBalanceCard balance={balance} fetchedAt={panel.fetched_at} low={panel.low_warning} />
            )}
            {/* 本地 Token 消耗按账号归属，DeepSeek 页同样显示（极简模式隐藏）；
                DeepSeek 无周配额历史，「今日已用占周配额」行自然不渲染 */}
            {!minimal && <LocalUsageCard stats={localUsage} history={history} />}
          </>
        )
      ) : !hasReading && panel.error === null && loading ? (
        /* 有凭证但还没有任何数据（首刷进行中）：页内加载动画 */
        <div className="page-loading">
          <div className="spinner" />
          <p className="muted-text">{t("panel.loading")}</p>
        </div>
      ) : (
        <>
          {panel.error !== null && <ErrorBanner error={panel.error} onRetry={onRetry} />}
          {!hasReading && !panel.error && <p className="muted-text">{t("assistant.noReading")}</p>}
          <HeroPair weekly={weekly} fiveHour={five} now={statusClock} estimates={estimates}
            trust={panel.glm_window_trust} threshold={threshold} />
          {monthly && <MonthlyCard monthly={monthly} threshold={threshold} cached={!monthFresh}
            now={monthFresh ? now : undefined} estimate={estimates?.find((entry) => entry.kind === "monthly")} />}
          {(panel.monthly_conflict || five?.conflicting) && <p className="monthly-error">{t("assistant.conflict")}</p>}
          {!isGlm && panel.monthly_error && <p className="monthly-error">{panel.monthly_error}</p>}
          {!minimal && (
            <>
              {/* 用量趋势（该账号的本地历史采样，纯事实不预测；GLM 同样写采样） */}
              <TrendCard points={history} weekly={!!weekly} monthly={!!monthly} />
              {/* 本地 Token 消耗（扫描 wire.jsonl 按 CLI 凭证归属）：各 provider 账号同显；
                  扫描期间优先显示账本预览；history 供「今日已用占周配额」行 */}
              <LocalUsageCard stats={localUsage} history={weekly ? history : null} />
              {!isGlm && quota?.total && (
                <UsageCard
                  title={t("panel.totalQuota")}
                  threshold={threshold}
                  // 总额卡复用 UsageCard：拼一个无重置时间的 QuotaDetail（used 由 limit-remaining 推算）
                  detail={{
                    used: quota.total.limit - quota.total.remaining,
                    limit: quota.total.limit,
                    remaining: quota.total.remaining,
                    percent_remaining: quota.total.percent_remaining,
                  } satisfies QuotaDetail}
                />
              )}
              {quota && (
                <div className="mini-row">
                  <MembershipCard level={quota.membership_level} />
                  {!isGlm && <BoosterCard booster={quota.booster} />}
                </div>
              )}
            </>
          )}
        </>
      )}
      </div>
    </section>
  );
}

/** 总览状态灯：琥珀=有缓存但本轮失败；绿=有数据且未越阈；红=后端 low_warning；
 *  灰=未配置/加载中/无缓存失败。告警仍完全由后端 low_warning 决定。 */
type OvDotState = "ok" | "low" | "cached" | "none";

function ovDotState(panel: AccountPanel): OvDotState {
  if (!panel.credential) return "none";
  const hasData =
    panel.account.provider === "deepseek" ? (panel.deepseek_balance ?? null) !== null : overviewWindows(panel).length > 0;
  if (!hasData) return "none";
  if (panel.error !== null || (panel.monthly && !panel.monthly_live && !panel.low_warning)) return "cached";
  return panel.low_warning ? "low" : "ok";
}

/** 总额度监控行（正常模式）：状态灯 + 名称 + 提供商分色徽章 +
 *  额度视图按有效窗口显示重置时间和剩余量，DeepSeek 显示余额。
 *  点击跳该账号详情页。 */
function OverviewRow({
  panel,
  loading,
  onOpen,
}: {
  panel: AccountPanel;
  loading: boolean;
  onOpen: () => void;
}) {
  const { t } = useTranslation();
  const isDeepSeek = panel.account.provider === "deepseek";
  const windows = overviewWindows(panel);
  const balance = panel.deepseek_balance ?? null;
  // 有无缓存数据（quota / deepseek_balance），决定「加载中 / 失败 / 数据」三分支
  const hasData = isDeepSeek ? balance !== null : windows.length > 0;
  const dot = ovDotState(panel);
  const dotTitle =
    dot === "low" ? t("overview.dotLow")
      : dot === "cached" ? t("overview.dotCached")
        : dot === "ok" ? t("overview.dotOk") : t("overview.dotNone");

  let body: React.ReactNode;
  if (!panel.credential) {
    body = <p className="ov-hint">{t("empty.noCredential")}</p>;
  } else if (!hasData && panel.error === null) {
    body = <p className="ov-hint">{t(loading ? "panel.loading" : "panel.noData")}</p>;
  } else if (!hasData) {
    // 无缓存又拉取失败：只显示失败提示（完整错误，小字红）
    body = <p className="ov-error">{panel.error}</p>;
  } else if (isDeepSeek && balance !== null) {
    const amount = validCnyAmount(balance);
    body = (
      <div className="ov-balance">
        <span className="ov-balance-num">{amount === null ? t("deepseek.cnyUnknown") : formatMoney("CNY", amount)}</span>
        <span className="ov-balance-currency">CNY</span>
        <span className="ov-balance-status">
          {balance.availability_reported !== true ? t("deepseek.statusUnknown") : balance.is_available ? t("deepseek.statusOk") : t("deepseek.statusUnavailable")}
        </span>
      </div>
    );
  } else if (windows.length) {
    body = (
      <div className="ov-windows">
        {windows.map(({ key, remaining, reset: resetAt, cached }) => {
          const label = t(key);
          const pctRemaining = Math.min(100, Math.max(0, remaining));
          const roundedRemaining = Math.round(pctRemaining);
          const roundedUsed = 100 - roundedRemaining;
          const reset = cached ? t("assistant.cached") : resetAt ? resetTimeText(resetAt) : "";
          const used = t("overview.usedPct", { pct: roundedUsed });
          return (
            <div key={label} className="ov-window">
              <div className="ov-window-head">
                <span className="ov-window-label">{label}</span>
                <span className="ov-window-reset" title={reset}>{reset}</span>
                <span className="ov-left-pct">{t("overview.leftPct", { pct: roundedRemaining })}</span>
              </div>
              <div className="progress ov-progress" role="img" aria-label={used} title={used}>
                <div className="progress-fill" style={{ width: `${roundedUsed}%` }} />
              </div>
            </div>
          );
        })}
      </div>
    );
  } else {
    body = null;
  }

  return (
    <button type="button" className={`ov-row${panel.low_warning ? " low" : ""}`} onClick={onOpen}>
      <span className="ov-row-head">
        <span className={`ov-dot ${dot}`} title={dotTitle} aria-label={dotTitle} />
        <span className="ov-name">{panel.account.name}</span>
        <span className={`badge provider-badge pb-${panel.account.provider}`}>
          {isDeepSeek ? "DeepSeek" : panel.account.provider === "glm" ? "GLM" : "Kimi"}
        </span>
      </span>
      {body}
      {/* 有缓存数据但本次刷新失败：数据照显示，用琥珀色明确区分于正常与低额。 */}
      {hasData && panel.error !== null && (
        <p className="ov-cache" role="status">{t("overview.refreshFailed")}</p>
      )}
    </button>
  );
}

/** 极简模式的总览卡只列出适用额度或余额。 */
function OverviewMiniCard({
  panel,
  loading,
  onOpen,
}: {
  panel: AccountPanel;
  loading: boolean;
  onOpen: () => void;
}) {
  const { t } = useTranslation();
  const isDeepSeek = panel.account.provider === "deepseek";
  const windows = overviewWindows(panel);
  const balance = panel.deepseek_balance ?? null;
  const hasData = isDeepSeek ? balance !== null : windows.length > 0;
  const dot = ovDotState(panel);
  const dotTitle =
    dot === "low" ? t("overview.dotLow")
      : dot === "cached" ? t("overview.dotCached")
        : dot === "ok" ? t("overview.dotOk") : t("overview.dotNone");

  let body: React.ReactNode;
  if (!panel.credential) {
    body = <p className="ov-hint">{t("empty.noCredential")}</p>;
  } else if (!hasData && panel.error === null) {
    body = <p className="ov-hint">{t(loading ? "panel.loading" : "panel.noData")}</p>;
  } else if (!hasData) {
    body = <p className="ov-error">{panel.error}</p>;
  } else if (isDeepSeek && balance !== null) {
    const amount = validCnyAmount(balance);
    body = <p className="ov-mini-money">{amount === null ? t("deepseek.cnyUnknown") : formatMoney("CNY", amount)}</p>;
  } else if (windows.length) {
    body = (
      <div className="ov-mini-nums">
        {windows.map(({key, remaining, cached}) => <span className="ov-mini-line" key={key}>
          <span className="ov-mini-label">{t(key)}</span>
          <span className="ov-mini-val">{cached ? t("assistant.cached") : t("overview.leftPct", {
            pct: Math.round(Math.min(100, Math.max(0, remaining))),
          })}</span>
        </span>)}
      </div>
    );
  } else {
    body = null;
  }

  return (
    <button type="button" className={`ov-mini${panel.low_warning ? " low" : ""}`} onClick={onOpen}>
      <span className="ov-row-head">
        <span className={`ov-dot ${dot}`} title={dotTitle} aria-label={dotTitle} />
        <span className="ov-name">{panel.account.name}</span>
        <span className={`badge provider-badge pb-${panel.account.provider}`}>
          {isDeepSeek ? "DeepSeek" : panel.account.provider === "glm" ? "GLM" : "Kimi"}
        </span>
      </span>
      {body}
    </button>
  );
}

/** 总览页（第一页）：页头「总览 + 额度/消耗分段」，正常模式为监控行列表、极简模式为两列小卡网格；
 *  点行/卡跳对应账号详情页 */
function OverviewPage({
  loading,
  accounts,
  minimal,
  active,
  onOpen,
  onOrder,
  now,
}: {
  loading: boolean;
  onOrder: (original: string[], order: string[]) => Promise<void>;
  accounts: AccountPanel[];
  minimal: boolean;
  /** 是否当前页：非当前页跳过渲染（content-visibility，styles.css .page.active） */
  active: boolean;
  onOpen: (id: string) => void;
  now: number;
}) {
  const { t } = useTranslation();
  // 分段状态驻留内存：面板隐藏再打开保持上次选择，重启回「额度」
  const [seg, setSeg] = useState<"quota" | "burn" | "tools">("quota");
  const overview = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    if (overview.current) overview.current.scrollTop = 0;
  }, [seg]);
  return (
    <section ref={overview} className={`page${active ? " active" : ""}`}>
      <div className="page-body overview-body">
      <header className="ov-head">
        <div className="seg" role="group" aria-label={t("overview.title")}>
          <button
            type="button"
            className={`seg-item${seg === "quota" ? " active" : ""}`}
            aria-pressed={seg === "quota"}
            onClick={() => setSeg("quota")}
          >
            {t("overview.segQuota")}
          </button>
          <button
            type="button"
            className={`seg-item${seg === "burn" ? " active" : ""}`}
            aria-pressed={seg === "burn"}
            onClick={() => setSeg("burn")}
          >
            {t("overview.segBurn")}
          </button>
          <button type="button" className={`seg-item${seg === "tools" ? " active" : ""}`}
            aria-pressed={seg === "tools"} onClick={() => setSeg("tools")}>{t("overview.segTools")}</button>
        </div>
      </header>
      {seg === "quota" ? <QuotaOverview
        accounts={accounts} minimal={minimal} sortable onOpen={onOpen} onOrder={onOrder}
        renderAccount={(panel, open) => minimal ? (
          <OverviewMiniCard panel={panel} loading={loading} onOpen={open} />
        ) : (
          <OverviewRow panel={panel} loading={loading} onOpen={open} />
        )}
      /> : active && <RecentUsage mode={seg} accounts={accounts} onOpen={onOpen}
        day={new Date(now * 1000).toDateString()} />}
      {seg === "quota" && accounts.length === 0 && <EmptyState onOpenSettings={() => void openSettings("account-add")} />}
      </div>
    </section>
  );
}

/** 用量面板主界面（index.html 入口）：横向翻页容器，首页总览 + 一页一个账号，像手机桌面 */
function PanelApp() {
  const { t } = useTranslation();
  // 主题：读设置 + 跟随 settings-changed + system 模式跟随系统明暗
  useTheme();
  const [state, setState] = useState<PanelState | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  // 更新检查结果（仅 has_update 时有值，驱动底栏徽标）
  const [update, setUpdate] = useState<UpdateInfo | null>(null);
  // 各账号的历史采样点（趋势卡用，按账号 id 索引）；未加载的账号缺 key
  const [historyMap, setHistoryMap] = useState<Record<string, HistoryPoint[]>>({});
  // 各账号的本地 token 消耗统计（本地统计卡用，按账号 id 索引）；未加载的账号缺 key
  const [localUsageMap, setLocalUsageMap] = useState<Record<string, PanelUsage | undefined>>({});
  const usageRequests = useRef(new Map<string, Promise<void>>());
  // 预设背景 id（纯 CSS 渐变 class）；null = 未选预设
  const [bgPreset, setBgPreset] = useState<string | null>(null);
  const [glassReady, setGlassReady] = useState(false);
  const glassRequested = useRef(false);
  const glassSelected = bgPreset === "glass";
  useEffect(() => {
    if (!glassSelected) {
      if (glassRequested.current) {
        glassRequested.current = false;
        setGlassReady(false);
        void setPanelGlass(false, false);
      }
      return;
    }

    glassRequested.current = true;
    let active = true;
    const root = document.documentElement;
    const updateGlass = () => {
      void setPanelGlass(true, root.dataset.theme === "dark").then((ready) => {
        if (active) setGlassReady(ready);
      });
    };
    const observer = new MutationObserver(updateGlass);
    observer.observe(root, { attributes: true, attributeFilter: ["data-theme"] });
    updateGlass();
    return () => {
      active = false;
      observer.disconnect();
    };
  }, [glassSelected]);
  // 极简模式随设置即时切换，保留适用的额度窗口。
  const [minimal, setMinimal] = useState(false);
  const [assistant, setAssistant] = useState({ analysis: true, freshness: 360, threshold: 20 });
  // 自定义背景图（kimibg:// 协议 URL）；null = 无图
  const [bgImage, setBgImage] = useState<string | null>(null);
  // 当前已加载背景（预设 + 文件名）：settings-changed 时按它判断要不要换（防每次保存都重拉图片）
  const bgRef = useRef<{ preset: string | null; image: string | null }>({ preset: null, image: null });
  // 每分钟触发一次重渲染，让重置倒计时保持新鲜
  const [, setTick] = useState(0);

  // ---- 翻页：手势驱动（拖拽 1:1 跟手 + 弹簧吸附），滚轮累积阈值，圆点直达 ----
  const [page, setPage] = useState(0);
  // page 的 ref 镜像（事件回调里读最新页码，避免闭包过期）
  const pageRef = useRef(0);
  pageRef.current = page;
  const reducedMotion = usePrefersReducedMotion();

  // 轨道位移状态全部在 ref 里：动画帧直写 DOM style，不经 React 重渲染（120Hz 跟手前提）
  const pagerRef = useRef<HTMLDivElement>(null);
  const trackRef = useRef<HTMLDivElement>(null);
  /** 滑动期滚动条屏蔽：直写轨道 sliding class（不经 React 状态——每次翻页两次全树重渲染、
   *  含全部 SVG 趋势图，是切页掉帧源之一，issue #48 子项 2） */
  const setTrackSliding = useCallback(
    (on: boolean) => trackRef.current?.classList.toggle("sliding", on),
    [],
  );
  /** 翻页弹簧沉降回调队列：压矮窗口的补发挂在此刻发（usePanelContentHeight 挂入、沉降时冲刷） */
  const settleCbsRef = useRef<Array<() => void>>([]);
  /** 切页期高度冻结标记（issue #48 第二轮 B 招）：true 期间 measure 只记录实测高不上报
   *  （滑动全程零 set_size），沉降/淡入结束时冲刷一次终审 */
  const freezeRef = useRef(false);
  /** 各页实测内容高记忆（页码 → 目标窗口逻辑高）：B 招「两页取大」预长与 C 招闲时预热共用 */
  const pageHeightsRef = useRef(new Map<number, number>());
  /** 各账号历史/本地统计首拉在途集合（账号 id）：沉降终审「内容未齐守卫」用 */
  const pendingFetchRef = useRef(new Set<string>());
  /** 沉降终审守卫（渲染期赋值，同 pageRef 模式）：目标页内容未齐（首拉在途/加载动画在播）
   *  时本次不收矮——实测高是半成品，收了会裁内容（冷启动首翻数据晚到实机抓到） */
  const settleGuardRef = useRef<(page: number) => boolean>(() => false);
  /** 当前位移（px，0 = 第一页；恒等于屏幕上看到的实时 transform） */
  const posRef = useRef(0);
  /** 当前速度（px/s） */
  const velRef = useRef(0);
  /** 弹簧目标位移（px） */
  const targetRef = useRef(0);
  const rafRef = useRef<number | null>(null);
  const springDampingRef = useRef(SPRING_DAMPING_DEFAULT);
  /** 拖拽手势：指针位置历史（算释放速度）+ 起点位移；capturing = 已越过 commit 阈值 */
  const dragRef = useRef<{
    pointerId: number;
    startX: number;
    startPos: number;
    capturing: boolean;
    history: Array<{ x: number; t: number }>;
  } | null>(null);
  /** 滚轮累积器（触摸板轻微滚动不得翻页：200ms 窗口内累积过阈值才翻） */
  const wheelAccumRef = useRef({ accum: 0, lastT: 0 });

  const accounts = useMemo(() => state?.accounts ?? [], [state]);
  // 页码 0 = 总览页，账号 i 在页码 i+1；面板打开默认停在总览（page 初始值 0）
  const pageCount = accounts.length + 1;
  // pageCount 的 ref 镜像（goTo 不依赖 pageCount，避免回调身份变化）
  const pageCountRef = useRef(0);
  pageCountRef.current = pageCount;

  // 沉降终审守卫实现（渲染期赋值，读最新 accounts/DOM）：数据首拉在途或加载动画在播 = 内容未齐
  settleGuardRef.current = (p: number) => {
    const acc = p > 0 ? accounts[p - 1] : undefined;
    if (acc !== undefined && pendingFetchRef.current.has(acc.account.id)) return true;
    const el = trackRef.current?.children[p];
    return el?.querySelector(".page-loading") != null;
  };

  // 内容高度自适应：当前页内容驱动窗口高度（翻页/数据到达/极简切换都会重测）
  usePanelContentHeight(
    page,
    state !== null,
    settleCbsRef,
    freezeRef,
    pageHeightsRef,
    rafRef,
    settleGuardRef,
  );

  /** 页宽 = 翻页视口宽（.page 宽 100% 与视口一致） */
  const pageWidth = useCallback(() => pagerRef.current?.clientWidth ?? 336, []);

  /** 把位移直写到轨道（绕过每帧重渲染） */
  const applyPos = useCallback((x: number) => {
    posRef.current = x;
    if (trackRef.current) trackRef.current.style.transform = `translateX(${-x}px)`;
  }, []);

  /** B 招「两页取大」预长（issue #48 第二轮）：切页起步、动画第一帧前，把窗口瞬时长到
   *  max(当前高, 目标页实测记忆高)——这是整个滑动期唯一一次 set_size（之后冻结到沉降）。
   *  只长不缩（收矮一律留到沉降终审）；目标页高度未知（首翻、预热未及）则不预长，
   *  退化为旧行为：冻结期测得后由沉降终审一次瞬时到位。 */
  const preGrowFor = useCallback((next: number) => {
    if (!isTauri) return;
    const known = pageHeightsRef.current.get(next) ?? 0;
    const growTo = Math.max(window.innerHeight, known);
    if (growTo > window.innerHeight + 0.5) {
      setPanelContentHeight(growTo, false);
    }
  }, []);

  /** 手写弹簧（§4，damping ratio + response 参数化，rAF 半隐式欧拉积分）：
   *  从当前实时位移与速度起步（§3 可中断、反向平滑）；不传初速度则沿用当前速度（换目标速度混合不硬切）。
   *  初速度取绝对 px/s（§5 速度交接无接缝；本实现用绝对值不做归一）。 */
  const animateTo = useCallback(
    (targetPx: number, velocity?: number, damping: number = SPRING_DAMPING_DEFAULT) => {
      targetRef.current = targetPx;
      if (velocity !== undefined) velRef.current = velocity;
      springDampingRef.current = damping;
      setTrackSliding(true);
      if (rafRef.current !== null) return; // 弹簧在跑：只换目标，运动保持连续
      const omega = (2 * Math.PI) / SPRING_RESPONSE;
      const k = omega * omega;
      let lastT = performance.now();
      const tick = (now: number) => {
        const dt = Math.min((now - lastT) / 1000, 0.05); // 钳制帧间隔（防后台恢复大跳）
        lastT = now;
        const c = 2 * springDampingRef.current * omega;
        const t = targetRef.current;
        const nv = velRef.current + (-k * (posRef.current - t) - c * velRef.current) * dt;
        let nx = posRef.current + nv * dt;
        // 沉降：位置与速度都足够小 → 吸附停稳，解除滚动条屏蔽与高度冻结，并冲刷挂起的收矮补发
        if (Math.abs(nx - t) < 0.05 && Math.abs(nv) < 5) {
          nx = t;
          velRef.current = 0;
          applyPos(nx);
          rafRef.current = null;
          setTrackSliding(false);
          freezeRef.current = false; // 先解冻：冲刷出的沉降终审（measure(true)）要真正能发
          const cbs = settleCbsRef.current;
          settleCbsRef.current = [];
          cbs.forEach((cb) => cb());
          return;
        }
        velRef.current = nv;
        applyPos(nx);
        rafRef.current = requestAnimationFrame(tick);
      };
      rafRef.current = requestAnimationFrame(tick);
    },
    [applyPos, setTrackSliding],
  );

  /** 减少动态：瞬时切页 + 200ms 淡入（切页在 opacity 0 的不可见帧完成） */
  const jumpWithFade = useCallback(
    (next: number) => {
      // B 招这条路径同样不漏：高度冻结起步 + 「两页取大」瞬时预长
      freezeRef.current = true;
      preGrowFor(next);
      setPage(next);
      const x = next * pageWidth();
      velRef.current = 0;
      targetRef.current = x;
      posRef.current = x;
      const track = trackRef.current;
      if (track) {
        track.style.transition = "none";
        track.style.transform = `translateX(${-x}px)`;
        track.style.opacity = "0";
        void track.offsetHeight; // 强制 reflow：让 opacity 0 先生效，再交给 CSS 淡入
        track.style.transition = "";
        track.style.opacity = "1";
      }
      setTrackSliding(true);
      // 减少动态没有弹簧沉降：淡入结束（200ms）即视作沉降，解冻并冲刷挂起的收矮补发——
      // 这条路径不许漏，否则 reduced-motion 用户切到矮页后窗口永不收矮
      setTimeout(() => {
        setTrackSliding(false);
        freezeRef.current = false; // 先解冻：冲刷出的沉降终审（measure(true)）要真正能发
        const cbs = settleCbsRef.current;
        settleCbsRef.current = [];
        cbs.forEach((cb) => cb());
      }, 200);
    },
    [pageWidth, preGrowFor, setTrackSliding],
  );

  /** 翻到指定页（越界钳制：到头停不循环）；弹簧起步即当前实时位移与速度 */
  const goTo = useCallback(
    (target: number) => {
      const next = Math.max(0, Math.min(target, Math.max(0, pageCountRef.current - 1)));
      if (reducedMotion) {
        if (next !== pageRef.current) jumpWithFade(next);
        return;
      }
      if (next === pageRef.current && rafRef.current === null) return; // 原地不动且弹簧空闲：无事发生
      // B 招：高度冻结起步 + 「两页取大」瞬时预长——动画第一帧前完成切页期唯一一次长高
      freezeRef.current = true;
      preGrowFor(next);
      setPage(next);
      animateTo(next * pageWidth(), undefined, SPRING_DAMPING_DEFAULT);
    },
    [animateTo, jumpWithFade, pageWidth, preGrowFor, reducedMotion],
  );

  // 卸载时停掉弹簧帧循环
  useEffect(() => {
    return () => {
      if (rafRef.current !== null) cancelAnimationFrame(rafRef.current);
    };
  }, []);

  // 账号增删后页码可能越界（如删掉最后一页）：钳回范围内并同步位移（直接吸附，不弹）
  useEffect(() => {
    if (page > pageCount - 1) {
      const next = Math.max(0, pageCount - 1);
      setPage(next);
      const x = next * pageWidth();
      targetRef.current = x;
      velRef.current = 0;
      applyPos(x);
    }
  }, [page, pageCount, applyPos, pageWidth]);

  // 滚轮翻页：纵/横向都收，delta 在 200ms 窗口内累积过阈值才翻一页（触摸板轻微滚动不翻）；
  // 弹簧在途时不叠加（防触摸板惯性连翻多页）
  const onWheel = useCallback(
    (e: React.WheelEvent) => {
      if (pageCountRef.current <= 1) return;
      const horizontal = Math.abs(e.deltaX) > Math.abs(e.deltaY);
    const currentPage = trackRef.current?.children[pageRef.current];
    if (!horizontal && currentPage instanceof HTMLElement && currentPage.scrollHeight > currentPage.clientHeight + 1) {
      return;
    }
    const d = horizontal ? e.deltaX : e.deltaY;
      const now = performance.now();
      const w = wheelAccumRef.current;
      if (now - w.lastT > 200) w.accum = 0;
      w.lastT = now;
      if (rafRef.current !== null) {
        w.accum = 0;
        return;
      }
      w.accum += d;
      if (Math.abs(w.accum) < WHEEL_FLIP_ACCUM) return;
      const dir = w.accum > 0 ? 1 : -1;
      w.accum = 0;
      goTo(pageRef.current + dir);
    },
    [goTo],
  );

  // 拖拽翻页（§2 直接操纵）：越过 10px commit 阈值后捕获指针、页面 1:1 跟手；
  // 边界橡皮筋（§9）；松手动量投影选落点页（§6）+ 初速度交接弹簧（§5）
  const onPointerDown = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    // 打断进行中的弹簧：ref 里的位移/速度就是实时值，拖拽天然从当前值起步（§3 可中断）
    if (rafRef.current !== null) {
      cancelAnimationFrame(rafRef.current);
      rafRef.current = null;
    }
    dragRef.current = {
      pointerId: e.pointerId,
      startX: e.clientX,
      startPos: posRef.current,
      capturing: false,
      history: [{ x: e.clientX, t: performance.now() }],
    };
  }, []);

  const onPointerMove = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      const drag = dragRef.current;
      if (drag === null || e.pointerId !== drag.pointerId) return;
      const dx = e.clientX - drag.startX;
      if (!drag.capturing) {
        if (Math.abs(dx) < DRAG_COMMIT_PX) return;
        drag.capturing = true;
        e.currentTarget.setPointerCapture(e.pointerId);
        setTrackSliding(true);
        // 拖拽跟手期同样冻结高度（滑动中收矮会裁切高页）；单页不冻——
        // 单页 endDrag 提前返回形不成翻页，冻了没人解
        if (pageCountRef.current > 1) freezeRef.current = true;
      }
      // 速度历史：只留最近 100ms 窗口（松手时的初速度从这里来）
      const now = performance.now();
      drag.history.push({ x: e.clientX, t: now });
      while (drag.history.length > 2 && now - drag.history[0].t > 100) drag.history.shift();
      if (reducedMotion) return; // 减少动态：拖拽不跟手，松手直接淡入淡出到落点页
      const width = pageWidth();
      const maxPos = (pageCountRef.current - 1) * width;
      let pos = drag.startPos - dx;
      // §9 边界橡皮筋：第一页再向右、最后一页再向左，超出部分渐进阻尼
      if (pos < 0) pos = -rubberband(-pos, width);
      else if (pos > maxPos) pos = maxPos + rubberband(pos - maxPos, width);
      applyPos(pos);
    },
    [applyPos, pageWidth, reducedMotion, setTrackSliding],
  );

  const endDrag = useCallback(() => {
    const drag = dragRef.current;
    dragRef.current = null;
    if (drag === null || !drag.capturing || pageCountRef.current <= 1) {
      // 未形成翻页（未越过捕获阈值/单页/纯点击）：摘下捕获时可能上的冻结
      // （点击路径：pointerdown 打断了弹簧却没翻页，冻结若挂着会让静息态收矮永远等沉降）
      freezeRef.current = false;
      return;
    }
    const width = pageWidth();
    // 释放速度 = 最近 100ms 位移/时间；指针方向与内容位移相反（内容跟手 = -dx）
    const h = drag.history;
    let v = 0;
    if (h.length >= 2) {
      const dt = (h[h.length - 1].t - h[0].t) / 1000;
      if (dt > 0) v = -(h[h.length - 1].x - h[0].x) / dt;
    }
    // §6 动量投影预测落点，吸附到最近页（橡皮筋越界时投影自然落回边界页）
    const projected = posRef.current + project(v);
    const targetPage = Math.max(0, Math.min(pageCountRef.current - 1, Math.round(projected / width)));
    if (reducedMotion) {
      jumpWithFade(targetPage);
      return;
    }
    // B 招（goTo 同路径）：高度冻结起步 + 「两页取大」瞬时预长，滑动全程零 set_size
    freezeRef.current = true;
    preGrowFor(targetPage);
    setPage(targetPage);
    // §5 初速度交接（无接缝）+ §4：仅甩动释放用 0.8 阻尼允许轻微回弹，其余临界阻尼
    animateTo(targetPage * width, v, Math.abs(v) > FLICK_VELOCITY ? SPRING_DAMPING_FLICK : SPRING_DAMPING_DEFAULT);
  }, [animateTo, jumpWithFade, pageWidth, preGrowFor, reducedMotion]);

  /** 按设置同步预设和自定义图（协议 URL 加版本 query 强制重拉）。 */
  const syncBackground = useCallback((preset: string | null | undefined, filename: string | null | undefined) => {
    const p = preset && BACKGROUND_PRESETS.includes(preset) ? preset : null;
    const name = filename ?? null;
    if (p === bgRef.current.preset && name === bgRef.current.image) return;
    bgRef.current = { preset: p, image: name };
    setBgPreset(p);
    if (name === null || !isTauri) {
      setBgImage(null);
      return;
    }
    // 同格式换图文件名不变，靠版本 query 让 webview 重新拉取（协议侧已 no-store）
    setBgImage(`${convertFileSrc("bg", "kimibg")}?v=${Date.now()}`);
  }, []);

  // 语言：挂载时读设置应用一次，之后跟随 settings-changed 广播即时切换
  useEffect(() => {
    let initialSettingsCurrent = true;
    const applySettings = (s: Awaited<ReturnType<typeof getSettings>>) => {
      void i18n.changeLanguage(resolveLang(s.language));
      syncBackground(s.background_preset, s.background_image);
      setMinimal(s.minimal_mode);
      setAssistant({
        analysis: s.quota_assistant?.analysis ?? true,
        freshness: s.refresh_interval_min * 60 + 60,
        threshold: s.warn_threshold_pct,
      });
    };
    getSettings()
      .then((s) => {
        if (initialSettingsCurrent) applySettings(s);
      })
      .catch(() => {
        // 设置读取失败保持系统语言，不影响面板功能
      });
    const unlisten = onSettingsChanged((s) => {
      initialSettingsCurrent = false;
      applySettings(s);
    });
    return () => {
      initialSettingsCurrent = false;
      unlisten();
    };
  }, [syncBackground]);

  /** 拉取某账号的历史采样（失败静默，保留旧曲线）；返回 Promise 供首屏预热等待齐套 */
  const fetchHistory = useCallback((accountId: string): Promise<void> => {
    return getUsageHistory(accountId)
      .then((h) => setHistoryMap((m) => ({ ...m, [accountId]: h })))
      .catch(() => {});
  }, []);

  /** 拉取某账号的本地 token 统计（失败静默，保留旧数据）；返回 Promise 供首屏预热等待齐套 */
  const fetchLocalUsage = useCallback((accountId: string, force = false): Promise<void> => {
    const pending = usageRequests.current;
    const existing = pending.get(accountId);
    if (existing && !force) return existing;
    const request = getLocalUsage(accountId)
      .then((u) => {
        if (pending.get(accountId) === request) setLocalUsageMap((m) => ({ ...m, [accountId]: u }));
      })
      .catch(() => {
        if (pending.get(accountId) === request) {
          setLocalUsageMap((m) => m[accountId] && !m[accountId]?.preview ? m : { ...m, [accountId]: undefined });
        }
      })
      .finally(() => {
        if (pending.get(accountId) === request) pending.delete(accountId);
      });
    pending.set(accountId, request);
    return request;
  }, []);

  /** 刷新链路（quota-updated / 手动刷新）专用：重拉全部账号的趋势与本地统计。
   *  不带「已拉过就跳过」守卫——那是首屏预热/翻页的一次性守卫，刷新后历史采样会
   *  增长、本地扫描可能有新结果，冻结旧值就是本 bug 本体；后端扫描有 180s 节流，
   *  多账号重复调便宜 */
  const refetchAllUsageData = useCallback((accList: AccountPanel[]) => {
    accList.forEach((a) => {
      void fetchHistory(a.account.id);
      void fetchLocalUsage(a.account.id);
    });
  }, [fetchHistory, fetchLocalUsage]);

  // 最新账号列表的引用：事件回调在挂载时注册一次，回调里按它补拉
  const previousAccounts = useRef(accounts);
  useLayoutEffect(() => {
    const previous = previousAccounts.current;
    previousAccounts.current = accounts;
    if (previous.every((item, index) => item.account.id === accounts[index]?.account.id)
      && previous.length === accounts.length) return;
    pageHeightsRef.current.clear();
    const currentId = previous[pageRef.current - 1]?.account.id;
    if (currentId) {
      const index = accounts.findIndex((item) => item.account.id === currentId);
      const next = index + 1;
      if (next !== pageRef.current) {
        if (rafRef.current !== null) cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
        freezeRef.current = false;
        settleCbsRef.current = [];
        velRef.current = 0;
        targetRef.current = next * pageWidth();
        applyPos(targetRef.current);
        setTrackSliding(false);
        setPage(next);
      }
    }
  }, [accounts, applyPos, pageWidth, setTrackSliding]);

  const accountsRef = useRef<AccountPanel[]>([]);
  useEffect(() => {
    accountsRef.current = accounts;
  }, [accounts]);

  /** C 招：离屏页闲时预热（issue #48 第二轮），首屏状态到达后跑一次。
   *  先预取全部账号的趋势/本地统计（首翻时数据已在手，消灭「数据到达挤进动画第一帧」的
   *  冷启动长帧）；齐套后逐个离屏详情页短暂翻 .preheat visible，完成首次样式/布局/光栅化
   *  并把实测高写进 pageHeightsRef——B 招「两页取大」预长因此恒有数据，离屏页首渲染
   *  整体移出翻页动画期。弹簧在跑/正是当前页则让路重排；测高主路径不受影响
   *  （RO 仍只观测 .active 页，这里直接量离屏页 .page-body 写记忆）。返回取消函数。 */
  const preheatPages = useCallback(
    (accList: AccountPanel[]): (() => void) => {
      let cancelled = false;
      const ric = (cb: () => void) => {
        if ("requestIdleCallback" in window) {
          window.requestIdleCallback(cb, { timeout: 800 });
        } else {
          setTimeout(cb, 64);
        }
      };
      if (!isTauri) {
        // mock 环境无需测高，只预取数据即可（预热渲染在浏览器 mock 里无意义——窗口高度不自适应）
        accList.forEach((a) => {
          void fetchHistory(a.account.id);
          void fetchLocalUsage(a.account.id);
        });
        return () => {
          cancelled = true;
        };
      }
      void Promise.allSettled(
        accList.flatMap((a) => [fetchHistory(a.account.id), fetchLocalUsage(a.account.id)]),
      ).then(() => {
        if (cancelled) return;
        const queue = accList.map((_, i) => i + 1); // 详情页 1..N（总览页 0 首屏恒已渲染测过）
        const step = () => {
          if (cancelled) return;
          const next = queue.shift();
          if (next === undefined) return;
          if (rafRef.current !== null || pageRef.current === next) {
            queue.push(next); // 动画期/正是当前页：让路，排回队尾
            ric(step);
            return;
          }
          const el = trackRef.current?.children[next];
          if (!(el instanceof HTMLElement)) {
            ric(step);
            return;
          }
          el.classList.add("preheat"); // 短暂翻 visible 完成首次渲染（含 SVG 趋势图）
          requestAnimationFrame(() => {
            if (!cancelled && el.isConnected) {
              const body = el.querySelector(".page-body");
              if (body instanceof HTMLElement) {
                const height = pageDesiredHeight(body);
                if (height !== null) pageHeightsRef.current.set(next, height);
              }
              el.classList.remove("preheat");
            }
            ric(step);
          });
        };
        ric(step);
      });
      return () => {
        cancelled = true;
      };
    },
    [fetchHistory, fetchLocalUsage],
  );

  // 手动刷新：成功用返回值整体替换；失败把错误写进当前页横幅，保留已有缓存
  const doRefresh = useCallback(async () => {
    setRefreshing(true);
    try {
      const s = await refreshNow();
      setState(s);
      // 刷新成功后历史采样与本地统计可能有新结果：补拉全部账号（无一次性守卫）
      refetchAllUsageData(s.accounts);
    } catch (e) {
      setState((prev) => {
        if (prev === null) return prev;
        // 失败写进「当前页」账号：页码 0 是总览页不对应任何账号，跳过不写
        const idx = pageRef.current - 1;
        const cur = idx >= 0 ? prev.accounts[idx] : undefined;
        if (cur === undefined) return prev;
        const accounts = [...prev.accounts];
        accounts[idx] = { ...cur, error: String(e) };
        return { ...prev, accounts };
      });
    } finally {
      setRefreshing(false);
    }
  }, [refetchAllUsageData]);

  useEffect(() => {
    let alive = true;
    let cancelPreheat: (() => void) | undefined;
    // 先取缓存状态立即渲染，保证断网也能秒开
    getPanelState()
      .then((s) => {
        if (!alive) return;
        setState(s);
        // 预览只填空位，迟到时不能覆盖已经完成的扫描。
        void getLocalUsagePreview(s.accounts.map((a) => a.account.id)).then((rows) => {
          if (!alive || !Object.keys(rows).length) return;
          const preview = Object.fromEntries(Object.entries(rows).map(([id, row]) => [id, { ...row, preview: true }]));
          setLocalUsageMap((current) => ({ ...preview, ...current }));
        }).catch(() => {});
        // C 招：首屏状态到达后闲时预热全部离屏页（含数据预取，一次性）
        cancelPreheat = preheatPages(s.accounts);
        // 有任一账号已配置凭证则紧接着后台刷新一次最新数据
        if (s.accounts.some((a) => a.credential)) void doRefresh();
      })
      .catch((e) => {
        if (!alive) return;
        // get_panel_state 本身失败（理论上不应发生）：按无账号 + 空态兜底
        console.error("get_panel_state failed:", e);
        setState({ loading: false, accounts: [] });
      });
    // 订阅后端主动推送（刷新中各账号完成即广播 quota-updated，loading=true；
    // 整轮结束再广播一次 loading=false 的最终快照）
    const unlisten = onQuotaUpdated((s) => {
      setState(s);
      // 历史采样与本地统计只在整轮结算后统一补拉一次（中间进度不重复打 IPC）；
      // 补拉全部账号（总览页/其他详情页也要跟着新），失败静默保留旧数据
      if (!s.loading) refetchAllUsageData(s.accounts);
    });
    // v1.13.0 起刷新结果不再等本地扫描：扫描在刷新广播之后才完成时，后端补发
    // local-usage-updated，这里只重拉全部账号的本地统计（配额与历史不动）
    const unlistenLocal = onLocalUsageUpdated(() => {
      accountsRef.current.forEach((a) => void fetchLocalUsage(a.account.id, true));
    });
    // 与首屏状态并行检查一次更新；失败（含 error 字段）静默，不打扰用户
    checkUpdate()
      .then((info) => {
        if (alive && info.has_update) setUpdate(info);
      })
      .catch(() => {});
    // 订阅后端主动推送的更新检查结果（托盘打开面板时的后台检查完成会广播 update-info）
    const unlistenUpdate = onUpdateInfo((info) => {
      if (info.has_update) setUpdate(info);
    });
    const timer = setInterval(() => setTick((t) => t + 1), 60_000);
    return () => {
      alive = false;
      cancelPreheat?.();
      unlisten();
      unlistenLocal();
      unlistenUpdate();
      clearInterval(timer);
    };
  }, [doRefresh, preheatPages, refetchAllUsageData, fetchLocalUsage]);

  // 翻页后按需补拉该账号的历史采样（还没拉过的话）；页码 0 是总览页没有当前账号，accounts[-1] 为 undefined 自然跳过
  useEffect(() => {
    const cur = accounts[page - 1];
    if (cur !== undefined && historyMap[cur.account.id] === undefined) {
      const id = cur.account.id;
      pendingFetchRef.current.add(id); // 在途标记：沉降终审「内容未齐守卫」读它
      void fetchHistory(id).finally(() => pendingFetchRef.current.delete(id));
    }
  }, [page, accounts, historyMap, fetchHistory]);

  // 翻页后按需补拉该账号的本地 token 统计（还没拉过的话）；页码 0 是总览页没有当前账号，accounts[-1] 为 undefined 自然跳过
  useEffect(() => {
    const cur = accounts[page - 1];
    if (cur !== undefined && !(cur.account.id in localUsageMap)) {
      const id = cur.account.id;
      pendingFetchRef.current.add(id); // 在途标记：沉降终审「内容未齐守卫」读它
      void fetchLocalUsage(id).finally(() => pendingFetchRef.current.delete(id));
    }
  }, [page, accounts, localUsageMap, fetchLocalUsage]);

  // 预设优先于自定义图片。磨砂玻璃确认原生支持后才让窗口底色透出。
  const bgStyle =
    bgPreset === null && bgImage !== null
      ? { backgroundImage: `linear-gradient(var(--bg-scrim), var(--bg-scrim)), url("${bgImage}")` }
      : undefined;
  const panelCls = glassSelected
    ? `panel bg-glass${glassReady ? " bg-glass-native" : ""}`
    : `panel${bgPreset !== null || bgImage !== null ? " has-bg" : ""}${bgPreset !== null ? ` bg-${bgPreset}` : ""}`;

  // 首屏：状态未返回 → 居中加载动画
  if (state === null) {
    return (
      <div className={`${panelCls} loading-center`} style={bgStyle}>
        <div className="spinner" />
        <p className="muted-text">{t("panel.loading")}</p>
      </div>
    );
  }

  // 底栏「更新于」：账号页显示该账号时间；总览页（page 0）取所有账号里最新的一个，全空显示「暂无数据」
  const currentFetchedAt =
    page === 0
      ? accounts.reduce<number | null>(
          (latest, a) => (a.fetched_at !== null && (latest === null || a.fetched_at > latest) ? a.fetched_at : latest),
          null,
        )
      : (accounts[Math.min(page - 1, accounts.length - 1)]?.fetched_at ?? null);
  const busy = refreshing || state.loading;
  const now = Math.floor(Date.now() / 1000);
  // 有新版本且拿到发布页地址时，底栏"更新于"左侧显示更新徽标
  const updateUrl = update?.has_update ? update.release_url : null;

  return (
    <div className={panelCls} style={bgStyle}>
      {/* 横向翻页容器：滚轮累积 / 拖拽跟手+动量 / 圆点直达，到头停不循环 */}
      <div
        className="pager"
        ref={pagerRef}
        onWheel={onWheel}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={endDrag}
        onPointerCancel={endDrag}
      >
        {/* 轨道位移完全由 JS 弹簧直写 style.transform（无 style prop，React 不接管 transform）；
            sliding class 由 setTrackSliding 直写（非 React 状态） */}
        <div ref={trackRef} className={`pager-track${reducedMotion ? " rm" : ""}`}>
          <OverviewPage
            loading={busy}
            accounts={accounts}
            minimal={minimal}
            active={page === 0}
            onOpen={(id) => {
              const index = accounts.findIndex((account) => account.account.id === id);
              if (index >= 0) goTo(index + 1);
            }}
            onOrder={async (original, order) => {
              await reorderAccounts(original, order);
              setState(await getPanelState());
            }}
            now={now}
          />
          {accounts.map((a, i) => (
            <AccountPage
              loading={busy}
              key={a.account.id}
              analysis={assistant.analysis}
              threshold={assistant.threshold}
              freshness={assistant.freshness}
              now={now}
              panel={a}
              history={historyMap[a.account.id] ?? null}
              localUsage={a.account.id in localUsageMap ? localUsageMap[a.account.id] : null}
              minimal={minimal}
              active={i + 1 === page}
              onRetry={() => void doRefresh()}
              onOpenSettings={() => void openSettings()}
            />
          ))}
        </div>
      </div>

      {/* 圆点导航：总览点（圆角方形，与账号圆点区分）+ N 个账号圆点 + 末尾「+」（点开设置页并定位到账号添加表单） */}
      <nav className="pager-dots" aria-label={t("panel.pagesAria")}>
        <button
          type="button"
          className={`dot dot-ov${page === 0 ? " active" : ""}`}
          title={t("overview.title")}
          aria-label={t("overview.title")}
          aria-current={page === 0 ? "page" : undefined}
          onClick={() => goTo(0)}
        />
        {accounts.map((a, i) => (
          <button
            key={a.account.id}
            type="button"
            className={`dot${i + 1 === page ? " active" : ""}${a.low_warning ? " low" : ""}`}
            title={a.account.name}
            aria-label={a.account.name}
            aria-current={page === i + 1 ? "page" : undefined}
            onClick={() => goTo(i + 1)}
          />
        ))}
        <button
          type="button"
          className="dot dot-add"
          title={t("panel.addAccountTitle")}
          aria-label={t("panel.addAccountTitle")}
          onClick={() => void openSettings("account-add")}
        >
          +
        </button>
      </nav>

      <div className="footer">
        {/* 团子在详情页返回总览；总览页禁用，避免把当前页装饰读成可用操作。 */}
        <button
          type="button"
          className={`mascot-btn${page !== 0 ? " clickable" : ""}`}
          title={t("panel.backToOverview")}
          aria-label={t("panel.backToOverview")}
          disabled={page === 0}
          onClick={() => goTo(0)}
        >
          <Tuanzi className="mascot" />
        </button>
        <div className="footer-right">
          <div className="footer-actions">
            <button
              className="btn"
              onClick={() => void doRefresh()}
              disabled={busy}
              title={t("panel.refreshTitle")}
            >
              <span className={busy ? "spin" : ""}>⟳</span> {t("panel.refresh")}
            </button>
            <button className="btn" onClick={() => void openSettings()} title={t("panel.settingsTitle")}>
              {/* 齿轮图标（Feather settings，装饰性，按钮已有文字标签） */}
              <svg
                viewBox="0 0 24 24"
                width="12"
                height="12"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <circle cx="12" cy="12" r="3" />
                <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" />
              </svg>
              {t("panel.settings")}
            </button>
          </div>
          <span className="fetched-at">
            {updateUrl !== null && update?.latest && (
              <button
                type="button"
                className="update-badge"
                onClick={() => void openExternalUrl(updateUrl)}
                title={t("panel.updateBadgeTitle")}
              >
                ⬆ v{update.latest}
              </button>
            )}
            {currentFetchedAt !== null
              ? t("panel.updatedAt", { time: formatFetchedAt(currentFetchedAt) })
              : t("panel.noData")}
          </span>
        </div>
      </div>
    </div>
  );
}

createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <PanelApp />
  </React.StrictMode>,
);
