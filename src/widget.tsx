import { useEffect, useState, type CSSProperties } from "react";
import { createRoot } from "react-dom/client";
import { useTranslation } from "react-i18next";
import "./widget.css";
import i18n, { resolveLang } from "./i18n";
import { useTheme } from "./theme";
import type { AppSettings, WidgetState } from "./types";
import { WidgetVisuals, widgetBalanceTitle, widgetBalanceTone, widgetClock, widgetCnyAmount, widgetDisplayFreshness, widgetResetPassed, widgetWindows, widgetWindowTone } from "./components/WidgetVisuals";
import { getInitialSettings, getWidgetState, isTauri, onSettingsChanged, onWidgetUpdated } from "./ipc";
import { useWidgetInteraction } from "./widgetInteraction";

const INITIAL_STATE: WidgetState = {
  has_data: false,
  account_name: "",
  account_kind: "quota",
  multiple_accounts: false,
  freshness: "loading",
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

const preview = import.meta.env.DEV && !isTauri ? new URLSearchParams(window.location.search) : null;

/** 悬浮球主组件（widget.html 入口） */
function WidgetApp() {
  const { t, i18n: languageState } = useTranslation();
  useTheme();
  const [data, setData] = useState(INITIAL_STATE);
  const [resetTick, setResetTick] = useState(0);
  const [opacity, setOpacity] = useState(1);
  const { layout, pressed, refreshing, handlers } = useWidgetInteraction();

  // 挂载：首屏数据 + 布局 + 不透明度/语言；订阅 widget-updated 与 settings-changed
  useEffect(() => {
    let alive = true;
    let hasLiveWidget = false;
    let hasLiveSettings = false;
    let stopWidget: (() => void) | undefined;
    const readInitialWidget = () => {
      if (!alive) return;
      void getWidgetState().then((snapshot) => {
        if (alive && !hasLiveWidget) setData(snapshot);
      }).catch(() => {
        if (alive && !hasLiveWidget) setData({ ...INITIAL_STATE, freshness: "empty" });
      });
    };
    void onWidgetUpdated((snapshot) => {
      if (!alive) return;
      hasLiveWidget = true;
      setData(snapshot);
    }).then((stop) => {
      if (!alive) stop();
      else {
        stopWidget = stop;
        readInitialWidget();
      }
    }, readInitialWidget);
    const applySettings = (s: AppSettings, fromBroadcast: boolean) => {
      if (!alive || (!fromBroadcast && hasLiveSettings)) return;
      if (fromBroadcast) hasLiveSettings = true;
      setOpacity(s.widget_opacity);
      void i18n.changeLanguage(resolveLang(s.language));
    };
    void getInitialSettings().then((s) => applySettings(s, false)).catch(() => {});
    const unSettings = onSettingsChanged((s) => applySettings(s, true));
    return () => {
      alive = false;
      stopWidget?.();
      unSettings();
    };
  }, []);

  useEffect(() => {
    if (!preview) return;
    const html = document.documentElement;
    const bg = preview.get("bg");
    html.classList.add("wb-preview");
    if (bg === "light" || bg === "dark" || bg === "grid") html.classList.add(`wb-${bg}`);
  }, []);

  const locale = resolveLang(languageState.language);
  useEffect(() => {
    document.documentElement.lang = locale;
  }, [locale]);

  const { five_hour_reset_at: fiveHourReset, weekly_reset_at: weeklyReset, monthly_reset_at: monthlyReset } = data;
  useEffect(() => {
    const now = Date.now();
    const deadlines = [fiveHourReset, weeklyReset, monthlyReset]
      .filter((seconds): seconds is number => seconds != null && seconds * 1000 > now);
    if (deadlines.length === 0) return;
    const nextDelay = Math.min(...deadlines) * 1000 - now;
    const timer = setTimeout(() => setResetTick((tick) => tick + 1), Math.min(nextDelay + 1, 2_147_483_647));
    return () => clearTimeout(timer);
  }, [fiveHourReset, weeklyReset, monthlyReset, resetTick]);

  if (!layout) return null;
  const { edge, phase, mode, strip, offset } = layout;
  const details = phase === "details" || layout.from_details;
  const showStrip = edge && (phase === "strip" || phase === "dragging" || phase === "revealing" || phase === "docking");
  const view = phase === "strip" ? "dock" : details || mode === "bar" ? "rail" : "orbit";
  const now = Date.now();
  const timeLabel = widgetClock(locale, true);
  const parts = [
    data.account_name,
    t(`widget.freshness.${widgetDisplayFreshness(data, now)}`),
  ];
  if (data.freshness === "offline" && data.has_data) parts.push(t("widget.freshness.cached"));
  if (data.freshness === "offline") parts.push(t("widget.connectionFailed"));
  if (data.account_kind === "balance") {
    const amount = widgetCnyAmount(data);
    parts.push(amount === null ? t("widget.balanceUnknown")
      : t("widget.tipBalance", { amount: widgetBalanceTitle(amount, "CNY") }));
    if (widgetBalanceTone(data) === "critical") {
      parts.push(t(data.balance_status === "unavailable" ? "widget.balanceUnavailable" : "widget.lowBalance"));
    }
  } else if (data.has_data || view === "dock") {
    let percent: Intl.NumberFormat | undefined;
    for (const { metric, pct, resetAt } of widgetWindows(data)) {
      const period = t(`widget.period.${metric}`);
      percent ??= new Intl.NumberFormat(locale, { maximumFractionDigits: 20 });
      parts.push(pct === null ? t("widget.windowUnknown", { period }) : t("widget.windowRemaining", {
        period, pct: pct > 0 && pct < 1e-20 ? String(pct) : percent.format(pct),
      }));
      if (widgetWindowTone(data, pct, resetAt, now) === "critical") {
        parts.push(t("widget.windowCritical", { period }));
      }
      if (widgetResetPassed(resetAt, now)) parts.push(t("widget.windowResetPassed", { period }));
      else if (resetAt !== null) {
        const time = timeLabel(resetAt);
        if (time !== null) parts.push(t("widget.windowResetAt", { period, time }));
      }
    }
  }
  const updated = timeLabel(data.updated_at);
  if (updated !== null) parts.push(t("widget.updatedAt", { time: updated }));
  const tip = parts.filter(Boolean).join(" · ");
  const className = [
    "widget", `view-${view}`, edge && `from-${edge}`, pressed && "press",
    mode === "bar" && !details && "compact-bar",
  ].filter(Boolean).join(" ");
  const style = {
    opacity,
    "--offset-x": `${offset?.[0] ?? 0}px`,
    "--offset-y": `${offset?.[1] ?? 0}px`,
  } as CSSProperties;
  const stripPosition = { left: strip?.[0] ?? 0, top: strip?.[1] ?? 0 };

  return (
    <div
      className={className}
      data-phase={phase}
      style={style}
      role="button"
      tabIndex={0}
      aria-label={t("widget.actions") + " · " + tip}
      aria-busy={refreshing}
      aria-haspopup="menu"
      aria-keyshortcuts="Enter Space Shift+F10"
      title={tip}
      {...handlers}
    >
      <div className="widget-stage">
        {edge && phase !== "strip" && phase !== "dragging" && (
          <div className="dock-origin-hit" style={stripPosition} aria-hidden="true" />
        )}
        {view !== "dock" && (
          <div className="widget-body">
            <WidgetVisuals state={data} view={view} now={now} />
          </div>
        )}
        {showStrip && (
          <div className="edge-strip" style={stripPosition}>
            <WidgetVisuals state={data} view="dock" now={now} />
          </div>
        )}
      </div>
    </div>
  );
}

createRoot(document.getElementById("root") as HTMLElement).render(<WidgetApp />);
