// Orbit V3 visual entry point. Native layout, drag and snapshot synchronization live here.
import { useCallback, useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { createRoot } from "react-dom/client";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useTranslation } from "react-i18next";
import "./widget.css";
import i18n, { resolveLang } from "./i18n";
import { useTheme } from "./theme";
import type { AppSettings, WidgetState } from "./types";
import { WidgetVisuals, widgetBalanceTitle, widgetBalanceTone, widgetCnyAmount, widgetDisplayFreshness, widgetResetPassed, widgetTime, widgetWindows, widgetWindowTone } from "./components/WidgetVisuals";
import {
  getSettings,
  getWidgetLayout,
  getWidgetState,
  isTauri,
  onSettingsChanged,
  onWidgetCursorActivity,
  onWidgetDragPlacement,
  onWidgetDragReleased,
  onWidgetUpdated,
  openMainPanel,
  widgetStartDrag,
  widgetDragEnded,
  widgetSetExpanded,
} from "./ipc";

/** 拖拽结束判定：onMoved 静止该毫秒数后调 widget_drag_ended（任务书拍板 300ms） */
const DRAG_SETTLE_MS = 300;
const HOVER_EXPAND_MS = 350;
const HOVER_COLLAPSE_MS = 180;
/** 点击 vs 拖拽：mouseup 时屏幕位移小于该像素判点击 */
const CLICK_MAX_DRAG_PX = 5;
/** 交互阶段：idle 静止 / press 按下未动 / drag 拖拽中（贴边判定完成前保持） */
type Phase = "idle" | "press" | "drag";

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
  const [dockEdge, setDockEdge] = useState<string | null>(null);
  const [mode, setMode] = useState<AppSettings["widget_mode"]>("ball");
  const [expanded, setExpanded] = useState(false);
  const [opacity, setOpacity] = useState(1);
  const [phase, setPhase] = useState<Phase>("idle");

  // 拖拽过程状态（ref 直写不触发渲染）：mousedown 记屏幕起点，mouseup 按位移判点击
  const dragStartRef = useRef<{ x: number; y: number } | null>(null);
  const draggingRef = useRef(false);
  const dragSettling = useRef(false);
  const layoutRevision = useRef(0);
  const hoverInFlight = useRef(false);
  const hoverTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const mounted = useRef(true);
  const widgetRef = useRef<HTMLDivElement>(null);
  const settleTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  // 拖拽静止 300ms → 后端判贴边/切形态/落盘；返回值同步本地 dockEdge 并结束拖拽反馈
  const finishDrag = useCallback(function scheduleDragSettlement() {
    if (settleTimerRef.current !== null) {
      clearTimeout(settleTimerRef.current);
    }
    settleTimerRef.current = setTimeout(async () => {
      settleTimerRef.current = null;
      if (!draggingRef.current) return;
      dragSettling.current = true;
      try {
        const placement = await widgetDragEnded();
        if (!mounted.current) return;
        if (placement === null) {
          scheduleDragSettlement();
          return;
        }
        setDockEdge(placement.edge);
        setExpanded(placement.expanded);
      } catch (error) {
        console.warn("Could not settle widget drag", error);
      } finally {
        dragSettling.current = false;
      }
      dragStartRef.current = null;
      draggingRef.current = false;
      if (mounted.current) setPhase("idle");
    }, DRAG_SETTLE_MS);
  }, []);

  // 挂载：首屏数据 + 布局 + 不透明度/语言；订阅 widget-updated 与 settings-changed
  useEffect(() => {
    mounted.current = true;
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
    const initialLayout = layoutRevision.current;
    void getWidgetLayout()
      .then((edge) => {
        if (alive && initialLayout === layoutRevision.current) setDockEdge(edge);
      })
      .catch(() => {});
    const applySettings = (s: AppSettings, fromBroadcast: boolean) => {
      if (!alive || (!fromBroadcast && hasLiveSettings)) return;
      if (fromBroadcast) hasLiveSettings = true;
      setMode(s.widget_mode ?? "ball");
      setOpacity(s.widget_opacity);
      void i18n.changeLanguage(resolveLang(s.language));
    };
    void getSettings().then((s) => applySettings(s, false)).catch(() => {});
    const unSettings = onSettingsChanged((s) => applySettings(s, true));
    return () => {
      alive = false;
      mounted.current = false;
      stopWidget?.();
      unSettings();
      if (settleTimerRef.current !== null) clearTimeout(settleTimerRef.current);
    };
  }, []);

  useEffect(() => {
    if (!preview) return;
    const html = document.documentElement;
    const bg = preview.get("bg");
    html.classList.add("wb-preview");
    if (bg === "light" || bg === "dark" || bg === "grid") html.classList.add(`wb-${bg}`);
  }, []);

  // 窗口事件（仅 Tauri 运行时）：onMoved 拖拽期切换拖拽反馈并重置静止判定
  useEffect(() => {
    if (!isTauri) return;
    const win = getCurrentWindow();
    // onMoved 注册是异步的：注册完成前卸载用 cancelled 标记兜底反注册（同 ipc.ts 模式）
    let unlisten: (() => void) | null = null;
    let cancelled = false;
    const stopRelease = onWidgetDragReleased(() => {
      if (draggingRef.current && !dragSettling.current && !hoverInFlight.current) finishDrag();
    });
    const stopPlacement = onWidgetDragPlacement((placement) => {
      if (settleTimerRef.current !== null) clearTimeout(settleTimerRef.current);
      settleTimerRef.current = null;
      dragSettling.current = false;
      dragStartRef.current = null;
      draggingRef.current = false;
      setDockEdge(placement.edge);
      setExpanded(placement.expanded);
      setPhase("idle");
    });
    void win
      .onMoved(() => {
        if (!draggingRef.current || dragSettling.current || hoverInFlight.current) return;
        finishDrag();
      })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      }).catch(() => {});
    return () => {
      cancelled = true;
      unlisten?.();
      stopRelease();
      stopPlacement();
    };
  }, [finishDrag]);

  /** 按下（左键）：记屏幕起点、进按压态、抓住指针（窗口外也能收到移动/抬起）。
   *  这里**不起**系统拖拽——mousedown 就 startDragging 会把后续交给系统移动循环，
   *  mouseup 再也回不到 webview，点击判不出来（2026-10-02 实机抓到：点击不开面板） */
  const onPointerDown = (e: ReactPointerEvent) => {
    if (e.button !== 0 || draggingRef.current) return;
    // The HWND can resize before React presents the next shape. Hit-test the
    // visible surface in every shape while keeping hover on the full window.
    if (isTauri && !(e.target instanceof Element &&
      e.target.closest(".widget-surface, .widget-strip, .orbit-account, .dock-origin-hit"))) return;
    dragStartRef.current = { x: e.screenX, y: e.screenY };
    setPhase("press");
    try {
      e.currentTarget.setPointerCapture(e.pointerId);
    } catch {
      // 捕获失败不致命：指针基本都在球内活动，光靠普通事件也能触发拖拽
    }
  };

  /** 按住移动：位移越过阈值（5px，同点击判定）才把窗口交给系统拖拽——
   *  给点击留出抖动余量，也保证「按下即拖」与「按下即点」两条路互不打架 */
  const onPointerMove = (e: ReactPointerEvent) => {
    const start = dragStartRef.current;
    if (start === null || e.buttons === 0 || draggingRef.current) return;
    const dx = e.screenX - start.x;
    const dy = e.screenY - start.y;
    if (dx * dx + dy * dy <= CLICK_MAX_DRAG_PX * CLICK_MAX_DRAG_PX) return;
    draggingRef.current = true;
    const revision = ++layoutRevision.current;
    clearTimeout(hoverTimer.current);
    setPhase("drag");
    if (isTauri) {
      void widgetStartDrag().catch(() => {
        if (!draggingRef.current || revision !== layoutRevision.current) return;
        if (settleTimerRef.current !== null) clearTimeout(settleTimerRef.current);
        settleTimerRef.current = null;
        dragStartRef.current = null;
        draggingRef.current = false;
        if (mounted.current) setPhase("idle");
      });
      finishDrag();
    }
  };

  /** 抬起：未起拖拽 = 点击 → 打开主面板；已起拖拽则由 onMoved 静止判定收尾 */
  const onPointerUp = (e: ReactPointerEvent) => {
    const start = dragStartRef.current;
    dragStartRef.current = null;
    if (e.button !== 0 || start === null) return;
    if (draggingRef.current) {
      // The browser preview has no native onMoved event to finish a drag.
      if (preview) {
        draggingRef.current = false;
        setPhase("idle");
      } else {
        finishDrag();
      }
      return;
    }
    // 点击：取消在途的拖拽结束判定，回到静止态并开面板
    if (settleTimerRef.current !== null) {
      clearTimeout(settleTimerRef.current);
      settleTimerRef.current = null;
    }
    setPhase("idle");
    openMainPanel();
  };

  /** 指针取消（系统抢走指针等）：清干净状态，不判点击 */
  const onPointerCancel = () => {
    dragStartRef.current = null;
    if (preview) draggingRef.current = false;
    if (draggingRef.current) finishDrag();
    else setPhase("idle");
  };

  // Keep the event target mounted across shape changes. Serialize commands so
  // each response describes the actual native geometry, even after re-entry.
  useEffect(() => {
    const element = widgetRef.current;
    if (!element) return;
    let intent = 0;
    let active = true;
    const hover = (expand: boolean, delay: number, request: number) => {
      clearTimeout(hoverTimer.current);
      hoverTimer.current = setTimeout(async () => {
        if (draggingRef.current || dragStartRef.current !== null) return;
        if (hoverInFlight.current) {
          hover(expand, HOVER_COLLAPSE_MS, request);
          return;
        }
        hoverInFlight.current = true;
        try {
          const actual = await widgetSetExpanded(expand);
          if (!active) return;
          setExpanded(actual);
          // A resize can deliver a leave before the cursor moves. If the
          // native check rejected it, recheck until a real exit or re-entry.
          if (!expand && actual && request === intent && !draggingRef.current) {
            hover(false, HOVER_COLLAPSE_MS, request);
          }
        } catch {
          // A closing window can drop its IPC reply.
        } finally {
          hoverInFlight.current = false;
        }
      }, delay);
    };
    const enter = () => hover(true, HOVER_EXPAND_MS, ++intent);
    const leave = () => hover(false, HOVER_COLLAPSE_MS, ++intent);
    const stopCursor = onWidgetCursorActivity((interactive) => {
      if (interactive) enter();
      else leave();
    });
    element.addEventListener("pointerenter", enter);
    element.addEventListener("pointerleave", leave);
    return () => {
      active = false;
      clearTimeout(hoverTimer.current);
      stopCursor();
      element.removeEventListener("pointerenter", enter);
      element.removeEventListener("pointerleave", leave);
    };
  }, []);

  const locale = resolveLang(languageState.language);
  useEffect(() => {
    document.documentElement.lang = locale;
  }, [locale]);

  const { five_hour_reset_at: fiveHourReset, weekly_reset_at: weeklyReset } = data;
  useEffect(() => {
    const now = Date.now();
    const deadlines = [fiveHourReset, weeklyReset]
      .filter((seconds): seconds is number => seconds !== null && seconds * 1000 > now);
    if (deadlines.length === 0) return;
    const nextDelay = Math.min(...deadlines) * 1000 - now;
    const timer = setTimeout(() => setResetTick((tick) => tick + 1), Math.min(nextDelay + 1, 2_147_483_647));
    return () => clearTimeout(timer);
  }, [fiveHourReset, weeklyReset, resetTick]);

  const previewShape = preview?.get("shape");
  const view = previewShape === "rail" ? "rail"
    : dockEdge !== null && !expanded ? "dock"
    : mode === "bar" || expanded ? "rail" : "orbit";
  const now = Date.now();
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
    for (const { metric, pct, resetAt } of widgetWindows(data)) {
      const period = t(`widget.period.${metric}`);
      parts.push(pct === null ? t("widget.windowUnknown", { period }) : t("widget.windowRemaining", {
        period, pct: pct > 0 && pct < 1e-20 ? String(pct) : new Intl.NumberFormat(locale, { maximumFractionDigits: 20 }).format(pct),
      }));
      if (widgetWindowTone(data, pct, resetAt, now) === "critical") {
        parts.push(t("widget.windowCritical", { period }));
      }
      if (widgetResetPassed(resetAt, now)) parts.push(t("widget.windowResetPassed", { period }));
      else if (resetAt !== null) {
        const time = widgetTime(resetAt, locale, true);
        if (time !== null) parts.push(t("widget.windowResetAt", { period, time }));
      }
    }
  }
  const updated = widgetTime(data.updated_at, locale, true);
  if (updated !== null) parts.push(t("widget.updatedAt", { time: updated }));
  const tip = parts.filter(Boolean).join(" · ");
  const className = [
    "widget", `view-${view}`, dockEdge && `from-${dockEdge}`, phase !== "idle" && phase,
  ].filter(Boolean).join(" ");

  return (
    <div
      ref={widgetRef}
      className={className}
      style={{ opacity }}
      role="button"
      tabIndex={0}
      aria-label={t("widget.openPanel") + " · " + tip}
      onKeyDown={(e) => {
        if ((e.key === "Enter" || e.key === " ") && !e.repeat) {
          e.preventDefault();
          openMainPanel();
        }
      }}
      title={tip}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={onPointerCancel}
    >
      <div className="widget-stage" key={view}>
        {expanded && dockEdge && <div className="dock-origin-hit" aria-hidden="true" />}
        <WidgetVisuals state={data} view={view} now={now} />
      </div>
    </div>
  );
}

createRoot(document.getElementById("root") as HTMLElement).render(<WidgetApp />);
