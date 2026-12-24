import { useCallback, useEffect, useRef, useState } from "react";
import type { KeyboardEvent, MouseEvent, PointerEvent } from "react";
import {
  getWidgetLayout, isTauri, onWidgetLayout, openMainPanel, refreshNow, widgetMenu, widgetStartDrag,
} from "./ipc";
import type { WidgetLayout } from "./types";

const DOUBLE_CLICK_MS = 200;
const DRAG_THRESHOLD = 5;

type Point = { x: number; y: number };
type Press = Point & { pointerId: number; double: boolean };

function near(from: Point, e: PointerEvent) {
  return (e.screenX - from.x) ** 2 + (e.screenY - from.y) ** 2 <= DRAG_THRESHOLD ** 2;
}

/** Only used in a plain Vite preview. Windows drives the real hover clock
 * from physical hit testing, never from resize-induced DOM leave events. */
function previewLayout(layout: WidgetLayout, phase: WidgetLayout["phase"]): WidgetLayout {
  const { mode, edge } = layout;
  const details = phase === "details" || (phase === "docking" && layout.phase === "details");
  const width = details ? 176 : mode === "ball" ? 96 : 192;
  const height = details ? 108 : mode === "ball" ? 96 : 88;
  return {
    ...layout, phase, from_details: details && phase === "docking",
    strip: !edge ? null : phase === "strip" ? [0, 0] : edge === "top"
      ? [(width - 88) / 2, 0] : [edge === "right" ? width - 12 : 0, (height - 88) / 2],
  };
}

export function useWidgetInteraction() {
  const [layout, setLayout] = useState<WidgetLayout | null>(null);
  const [pressed, setPressed] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const latest = useRef(-1);
  const press = useRef<Press | null>(null);
  const drag = useRef(false);
  const refreshingRef = useRef(false);
  const single = useRef<(Point & { timer: ReturnType<typeof setTimeout> }) | null>(null);
  const previewTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  // The drag reply, layout event and startup read may all arrive out of order.
  const accept = useCallback((next: WidgetLayout) => {
    if (next.revision <= latest.current) return;
    latest.current = next.revision;
    drag.current = next.phase === "dragging";
    setLayout(next);
  }, []);

  useEffect(() => {
    let alive = true;
    let stop: (() => void) | undefined;
    let retry: ReturnType<typeof setTimeout> | undefined;
    const connect = async () => {
      if (!stop) {
        try {
          const unlisten = await onWidgetLayout(next => { if (alive) accept(next); });
          if (!alive) return unlisten();
          stop = unlisten;
        } catch {
          // Still try to draw the current state while the listener reconnects.
        }
      }
      if (!alive) return;
      try {
        const current = await getWidgetLayout();
        if (alive) accept(current);
        if (stop) return;
      } catch {
        // An interrupted startup read must not leave the transparent window empty.
      }
      if (alive) retry = setTimeout(connect, 1000);
    };
    void connect();
    return () => {
      alive = false;
      stop?.();
      clearTimeout(retry);
      clearTimeout(single.current?.timer);
      clearTimeout(previewTimer.current);
    };
  }, [accept]);

  const refresh = () => {
    if (refreshingRef.current) return;
    refreshingRef.current = true;
    setRefreshing(true);
    void refreshNow().catch(() => {}).finally(() => {
      refreshingRef.current = false;
      setRefreshing(false);
    });
  };

  const cancelSingle = () => {
    clearTimeout(single.current?.timer);
    single.current = null;
  };

  const showMenu = () => {
    if (drag.current) return;
    cancelSingle();
    void widgetMenu().catch(() => {});
  };

  const onPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 || drag.current || press.current) return;
    if (!(e.target instanceof Element && e.target.closest(".widget-surface, .widget-strip, .orbit-account, .dock-origin-hit"))) return;
    const double = single.current !== null && near(single.current, e);
    if (single.current) {
      cancelSingle();
      if (!double) refresh();
    }
    press.current = { x: e.screenX, y: e.screenY, pointerId: e.pointerId, double };
    setPressed(true);
    try { e.currentTarget.setPointerCapture(e.pointerId); } catch { /* Pointer already left the WebView. */ }
  };

  const onPointerMove = (e: PointerEvent<HTMLDivElement>) => {
    const start = press.current;
    if (!start || e.pointerId !== start.pointerId || !(e.buttons & 1) || near(start, e)) return;
    // ReleaseCapture in the native move loop may send pointercancel before the
    // IPC reply. Consume the press before handing the gesture to Windows.
    press.current = null;
    setPressed(false);
    if (!isTauri) return;
    drag.current = true;
    const initial = latest.current;
    void widgetStartDrag().then(accept, () => {
      if (initial === latest.current) drag.current = false;
    });
  };

  const onPointerUp = (e: PointerEvent<HTMLDivElement>) => {
    const start = press.current;
    if (e.button !== 0 || !start || e.pointerId !== start.pointerId) return;
    press.current = null;
    setPressed(false);
    if (drag.current || !near(start, e)) return;
    if (start.double) {
      openMainPanel();
    } else {
      single.current = {
        x: e.screenX, y: e.screenY,
        timer: setTimeout(() => { single.current = null; refresh(); }, DOUBLE_CLICK_MS),
      };
    }
  };

  const onPointerCancel = (e: PointerEvent<HTMLDivElement>) => {
    if (!press.current || (e.pointerId && press.current.pointerId !== e.pointerId)) return;
    press.current = null;
    setPressed(false);
  };
  const onContextMenu = (e: MouseEvent) => {
    e.preventDefault();
    showMenu();
  };
  const onKeyDown = (e: KeyboardEvent) => {
    if (e.repeat || drag.current) return;
    if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) {
      e.preventDefault();
      showMenu();
    } else if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      cancelSingle();
      if (e.key === "Enter") openMainPanel();
      else refresh();
    }
  };

  const previewHover = (enter: boolean) => {
    if (!layout || isTauri) return;
    clearTimeout(previewTimer.current);
    const change = (phase: WidgetLayout["phase"]) => setLayout(curr => curr && previewLayout(curr, phase));
    if (enter) {
      if (layout.phase === "strip" || layout.phase === "docking") {
        change("revealing");
        previewTimer.current = setTimeout(() => change("compact"), 500);
      } else {
        previewTimer.current = setTimeout(() => change("details"), 300);
      }
    } else {
      previewTimer.current = setTimeout(() => {
        if (!layout.edge) return change("compact");
        change("docking");
        previewTimer.current = setTimeout(() => change("strip"), 500);
      }, 2000);
    }
  };

  return {
    layout, pressed, refreshing,
    handlers: {
      onPointerDown, onPointerMove, onPointerUp, onPointerCancel, onContextMenu, onKeyDown,
      onLostPointerCapture: onPointerCancel,
      ...(isTauri ? {} : { onPointerEnter: () => previewHover(true), onPointerLeave: () => previewHover(false) }),
    },
  };
}
