import { useTranslation } from "react-i18next";
import { resolveLang } from "../i18n";
import type { WidgetState } from "../types";

type Tone = "normal" | "warning" | "critical" | "unknown";
export type WidgetView = "orbit" | "rail" | "dock";
type Metric = "5h" | "7d" | "mo";

export function widgetWindows(state: WidgetState) {
  const windows = [
    { metric: "5h", pct: state.five_hour_pct, resetAt: state.five_hour_reset_at },
    { metric: "7d", pct: state.weekly_pct, resetAt: state.weekly_reset_at },
    { metric: "mo", pct: state.monthly_pct ?? null, resetAt: state.monthly_reset_at ?? null },
  ] as const;
  return windows.filter(({ pct }) => pct !== null && Number.isFinite(pct));
}

export function widgetResetPassed(resetAt: number | null, now: number): boolean {
  return resetAt !== null && resetAt * 1000 <= now;
}

export function widgetDisplayFreshness(state: WidgetState, now: number): WidgetState["freshness"] {
  if (state.freshness !== "live" || state.account_kind === "balance" || !state.has_data) return state.freshness;
  const available = widgetWindows(state).filter(({ pct }) => pct !== null);
  return available.length > 0 && available.every(({ resetAt }) => widgetResetPassed(resetAt, now))
    ? "cached" : "live";
}

export function widgetWindowTone(state: WidgetState, pct: number | null, resetAt: number | null, now: number): Tone {
  if (state.freshness !== "live" || pct === null || widgetResetPassed(resetAt, now)) return "unknown";
  const threshold = state.warn_threshold_pct;
  if (pct < threshold) return "critical";
  return pct <= threshold * 2 ? "warning" : "normal";
}

export function widgetBalanceTone(state: WidgetState): Tone {
  if (state.freshness !== "live" || state.balance_status === null) return "unknown";
  if (state.balance_status === "unavailable") return "critical";
  return widgetCnyAmount(state) === null ? "unknown" : state.balance_status;
}

export function widgetCnyAmount(state: WidgetState): number | null {
  const currency = state.balance_currency?.trim().toUpperCase();
  return (currency === "CNY" || currency === "RMB") && state.balance !== null && Number.isFinite(state.balance)
    ? state.balance : null;
}

function percentTone(pct: number, threshold: number): Tone {
  if (pct < threshold) return "critical";
  return pct <= threshold * 2 ? "warning" : "normal";
}

function displayPercent(pct: number, threshold: number): string {
  if (pct > 0 && pct < 1) return "<1";
  if (pct > 99 && pct < 100) return ">99";
  const rounded = Math.round(pct);
  if (percentTone(rounded, threshold) === percentTone(pct, threshold)) return String(rounded);
  for (let digits = 1; digits <= 6; digits++) {
    const text = pct.toFixed(digits);
    if (percentTone(Number(text), threshold) === percentTone(pct, threshold)) return text;
  }
  return String(pct);
}

// Limit reuse to one render so a system time zone change is picked up on
// the next update. Missing or expired windows need no formatter at all.
export function widgetClock(locale: "zh" | "en", detailed = false) {
  let clock: Intl.DateTimeFormat | undefined;
  return (seconds: number | null): string | null => {
    if (seconds === null) return null;
    const date = new Date(seconds * 1000);
    if (!Number.isFinite(date.getTime())) return null;
    clock ??= new Intl.DateTimeFormat(locale, {
      month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23",
      ...(detailed ? { year: "numeric", timeZoneName: "short" } : {}),
    });
    return clock.format(date);
  };
}

function currencyUnit(currency: string | null): string {
  const code = currency?.toUpperCase() ?? "";
  switch (code) {
    case "CNY":
    case "RMB": return "¥";
    case "USD": return "$";
    case "EUR": return "€";
    case "GBP": return "£";
    default: return code;
  }
}

const preciseAmount = new Intl.NumberFormat("en-US", { maximumFractionDigits: 20 });
const compactAmount = new Intl.NumberFormat("en-US", { notation: "compact", maximumSignificantDigits: 3 });

export function widgetBalanceTitle(balance: number, currency: string | null): string {
  const unit = currencyUnit(currency);
  const amount = Math.abs(balance) < 1e-20 ? String(balance) : preciseAmount.format(balance);
  return unit.length > 1 ? `${amount} ${unit}` : unit + amount;
}

function formatCompactBalance(balance: number): string {
  const magnitude = Math.abs(balance);
  if (magnitude >= 1e15 || (magnitude > 0 && magnitude < 0.01)) return balance.toExponential(1);
  if (magnitude >= 1000) return compactAmount.format(balance);
  return String(Number(balance.toFixed(magnitude >= 100 ? 0 : magnitude >= 10 ? 1 : 2)));
}

function BalanceNumber({ balance, currency }: { balance: number | null; currency: string | null }) {
  if (balance === null || !Number.isFinite(balance)) return <span className="orbit-number">—</span>;
  const unit = currencyUnit(currency);
  const amount = formatCompactBalance(balance);
  const symbol = unit.length === 1 ? unit : "";
  const code = unit.length > 1 ? unit : "";
  return (
    <span className="orbit-number balance-number" data-length={amount.length > 7 ? "long" : amount.length > 4 || code ? "medium" : "short"}>
      {symbol && <small>{symbol}</small>}
      {amount}
      {code && <small className="balance-code">{code}</small>}
    </span>
  );
}

function Mark() {
  return <span className="orbit-mark" aria-hidden="true">!</span>;
}

function shortLabel(metric: Metric | null, language: string) {
  if (metric === "mo") return resolveLang(language) === "zh" ? "月" : "mo";
  return metric ?? "";
}

function OrbitRing({ pct, tone }: { pct: number | null; tone: Tone }) {
  const progress = Math.max(0, Math.min(100, pct ?? 0));
  return (
    <svg className="orbit-ring" viewBox="0 0 72 72" aria-hidden="true">
      <circle className="orbit-ring-track" cx="36" cy="36" r="29" />
      {progress > 0 && (
        <circle
          className="orbit-ring-fill"
          data-tone={tone}
          cx="36"
          cy="36"
          r="29"
          pathLength="100"
          strokeDasharray={progress === 100 ? undefined : `${progress} 100`}
          transform="rotate(-90 36 36)"
        />
      )}
    </svg>
  );
}

function RailRow({ metric, pct, tone, highlighted, reset, expired, threshold }: {
  metric: Metric;
  pct: number | null;
  tone: Tone;
  highlighted: boolean;
  reset: { seconds: number; label: string } | null;
  expired: string | null;
  threshold: number;
}) {
  const { i18n } = useTranslation();
  return (
    <div className="rail-reading">
      <div className="rail-row">
        <span className="rail-label">{shortLabel(metric, i18n.language)}{tone === "critical" && <Mark />}</span>
        <span className="rail-track" data-missing={pct === null}>
          {pct !== null && pct > 0 && <span className="rail-fill" data-tone={tone} style={{ width: `${pct}%` }} />}
        </span>
        <span className="rail-value" data-highlighted={highlighted}>{pct === null ? "—" : `${displayPercent(pct, threshold)}%`}</span>
      </div>
      {reset && <time className="rail-reset" dateTime={new Date(reset.seconds * 1000).toISOString()}>{reset.label}</time>}
      {expired && <span className="rail-reset">{expired}</span>}
    </div>
  );
}

function DockGauge({ pct, tone, alert }: { pct: number | null; tone: Tone; alert: boolean }) {
  return (
    <span className="dock-gauge" data-missing={pct === null}>
      {pct !== null && pct > 0 && <span className="dock-fill" data-tone={tone} style={{ "--fill": `${pct}%` } as React.CSSProperties} />}
      {alert && <span className="dock-alert" />}
    </span>
  );
}

export function WidgetVisuals({ state, view, now }: {
  state: WidgetState;
  view: WidgetView;
  now: number;
}) {
  const { t, i18n } = useTranslation();
  const isBalance = state.account_kind === "balance";
  const live = state.freshness === "live";
  const displayedFreshness = widgetDisplayFreshness(state, now);
  const metric = state.center_metric === "five_hour" ? "5h" : state.center_metric === "weekly" ? "7d"
    : state.center_metric === "monthly" ? "mo" : null;
  const label = shortLabel(metric, i18n.language);
  const balanceAmount = widgetCnyAmount(state);
  const center = state.center_pct;
  const number = center === null ? null : displayPercent(center, state.warn_threshold_pct);
  const balanceStatus = widgetBalanceTone(state);
  const windows = widgetWindows(state).map((window) => ({
    ...window, tone: widgetWindowTone(state, window.pct, window.resetAt, now),
  }));
  const centralWindow = windows.find((window) => window.metric === metric);
  const centerExpired = widgetResetPassed(centralWindow?.resetAt ?? null, now);
  const alarmWindows = windows.filter(({ tone }) => tone === "critical");
  const critical = balanceStatus === "critical" || alarmWindows.length > 0;
  const otherAlarm = alarmWindows.find((window) => window.metric !== metric);
  const alertMetric = alarmWindows.length === 1 && otherAlarm ? shortLabel(otherAlarm.metric, i18n.language) : "";
  const balanceHint = state.balance_status === "unavailable" ? "widget.balanceUnavailableShort"
    : balanceAmount === null ? "widget.balanceUnknownShort" : critical ? "widget.lowBalance" : "widget.balance";
  const freshnessLabel = t(`widget.freshness.${displayedFreshness}`);
  const hint = !live ? freshnessLabel : isBalance
    ? t(balanceHint)
    : centerExpired ? t("widget.freshness.cached") : `${label} ${t("widget.remaining")}`;

  if (view === "dock") {
    return (
      <div className="widget-strip" aria-hidden="true">
        {isBalance ? (
          <span className="dock-balance" data-tone={balanceStatus}>
            {balanceStatus === "critical" && <Mark />}
          </span>
        ) : windows.map(({ metric, pct, tone }) => (
          <DockGauge key={metric} pct={pct} tone={tone} alert={tone === "critical" && pct !== null} />
        ))}
      </div>
    );
  }

  const balance = <BalanceNumber balance={balanceAmount} currency={balanceAmount === null ? null : "CNY"} />;
  if (view === "rail") {
    const railLive = displayedFreshness === "live";
    const heading = railLive ? t(isBalance ? "widget.balance" : "widget.remaining") : freshnessLabel;
    const timeLabel = widgetClock(resolveLang(i18n.language));
    const rows = windows.map((window) => {
      const seconds = window.resetAt;
      const expired = widgetResetPassed(seconds, now);
      const time = !expired ? timeLabel(seconds) : null;
      return {
        ...window,
        reset: seconds !== null && time !== null ? { seconds, label: t("widget.resetAt", { time }) } : null,
        expired: live && expired ? t("widget.resetPassed") : null,
      };
    });
    return (
      <div className="dual-rail widget-surface" data-count={rows.length}
        data-resets={rows.some(({ reset, expired }) => reset !== null || expired !== null)} aria-hidden="true">
        <div className={railLive ? "rail-header" : "rail-header rail-header-status"}>
          {state.account_name && (railLive ? <>{state.account_name} · </> : <span className="rail-status-account">{state.account_name}</span>)}
          <span>{heading}</span>
          {isBalance && live && balanceStatus !== "unknown" && !critical && (
            <span className="balance-dot" data-tone={balanceStatus} />
          )}
        </div>
        {isBalance ? (
          <div className="rail-balance">
            {balance}
            {critical && <span className="orbit-hint"><Mark /> {hint}</span>}
          </div>
        ) : rows.map(({ metric: rowMetric, pct, reset, expired, tone }) => (
          <RailRow key={rowMetric} metric={rowMetric} pct={pct} tone={tone}
            highlighted={metric === rowMetric} reset={reset} expired={expired} threshold={state.warn_threshold_pct} />
        ))}
      </div>
    );
  }

  const showAccount = state.multiple_accounts && state.account_name !== "";
  return (
    <div className={showAccount ? "orbit-cluster has-account" : "orbit-cluster"} aria-hidden="true">
      <div className="orbit widget-surface">
        {!isBalance && <OrbitRing pct={center} tone={centralWindow?.tone ?? "unknown"} />}
        <div className="orbit-core">
          {isBalance ? balance : (
            <span className={number && number.length >= 3 ? "orbit-number orbit-number-full" : "orbit-number"}>
              {number ?? "—"}{number !== null && <small>%</small>}
            </span>
          )}
          <span className="orbit-hint">
            {isBalance && live && balanceStatus !== "unknown" && !critical && <span className="balance-dot" data-tone={balanceStatus} />}
            {alertMetric && live && !centerExpired ? (
              <>{label} · <span className="orbit-mark">!{alertMetric}</span></>
            ) : (
              <>{critical && <><span className="orbit-mark">!{alertMetric}</span>{" "}</>}{hint}</>
            )}
          </span>
        </div>
      </div>
      {showAccount && <span className="orbit-account">{state.account_name}</span>}
    </div>
  );
}
