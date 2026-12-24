import { useEffect, useRef, useState, type PointerEvent, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { AccountPanel } from "../types";

export function QuotaOverview({ accounts, minimal, sortable, onOpen, onOrder, renderAccount }: {
  accounts: AccountPanel[];
  minimal?: boolean;
  sortable: boolean;
  onOpen: (id: string) => void;
  onOrder: (original: string[], order: string[]) => Promise<void>;
  renderAccount: (panel: AccountPanel, open: () => void) => ReactNode;
}) {
  const { t } = useTranslation();
  const drag = useRef<{
    pointer: number; id: string; original: string[]; handle: boolean;
    x: number; y: number; active: boolean; target: string | null;
  } | null>(null);
  const suppressClick = useRef(false);
  const frame = useRef<number | null>(null);
  const [moving, setMoving] = useState<string | null>(null);
  const saving = useRef(false);
  const [target, setTarget] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  const ids = accounts.map(({ account }) => account.id);

  const move = async (original: string[], from: string, to: string) => {
    if (saving.current || from === to) return;
    const start = original.indexOf(from);
    const end = original.indexOf(to);
    if (start < 0 || end < 0) return;
    const order = [...original];
    order.splice(start, 1);
    order.splice(end, 0, from);
    saving.current = true;
    setFailed(false);
    try {
      await onOrder(original, order);
    } catch {
      setFailed(true);
    } finally {
      saving.current = false;
    }
  };

  // Use pointer capture instead of HTML drops, which Windows WebView2 can intercept.
  function stopScroll() {
    if (frame.current !== null) cancelAnimationFrame(frame.current);
    frame.current = null;
  }

  const identity = JSON.stringify(ids);
  useEffect(() => {
    drag.current = null;
    setMoving(null);
    setTarget(null);
    return stopScroll;
  }, [identity, minimal, sortable]);

  function start(e: PointerEvent<HTMLDivElement>, id: string) {
    if (!sortable || saving.current || ids.length < 2 || e.button !== 0) return;
    if (e.pointerType === "touch" && !e.isPrimary) return;
    const button = (e.target as HTMLElement).closest("button");
    if (!button) return;
    suppressClick.current = false;
    const handle = button.classList.contains("account-order-handle");
    if (handle) e.stopPropagation();
    if (!handle && e.pointerType !== "mouse") return;
    drag.current = { pointer: e.pointerId, id, original: ids, handle,
      x: e.clientX, y: e.clientY, active: false, target: null };
    button.setPointerCapture(e.pointerId);
  }

  function track(e: PointerEvent<HTMLDivElement>) {
    const d = drag.current;
    if (!d || e.pointerId !== d.pointer) return;
    const x = e.clientX, y = e.clientY;
    if (!d.active) {
      const dx = Math.abs(x - d.x), dy = Math.abs(y - d.y);
      if (Math.max(dx, dy) < 6) return;
      if (!d.handle && dx > dy) {
        drag.current = null;
        return; // Horizontal swipes still go to the pager.
      }
      d.active = true;
      suppressClick.current = true;
      setMoving(d.id);
    }
    // Let pointerup reach the pager so it clears its pending swipe.
    if (e.type === "pointermove") e.stopPropagation();
    const list = e.currentTarget.parentElement!;
    const page = list.closest<HTMLElement>(".page");
    stopScroll();
    const update = () => {
      if (drag.current !== d) return;
      const bounds = page?.getBoundingClientRect();
      const inside = !bounds || (y >= bounds.top && y <= bounds.bottom);
      const row = inside && Array.from(list.children).find((item) => {
        const r = item.getBoundingClientRect();
        return x >= r.left && x <= r.right && y >= r.top - 3 && y <= r.bottom + 3;
      });
      d.target = row ? row.getAttribute("data-account") : null;
      setTarget(d.target === d.id ? null : d.target);
      if (!inside || !bounds || !page || e.type !== "pointermove") return;
      const step = y < bounds.top + 28 ? -6 : y > bounds.bottom - 28 ? 6 : 0;
      if (!step) return;
      const previous = page.scrollTop;
      page.scrollTop += step;
      if (previous !== page.scrollTop) frame.current = requestAnimationFrame(update);
    };
    update();
  }

  function finish(e: PointerEvent<HTMLDivElement>) {
    const d = drag.current;
    if (!d || d.pointer !== e.pointerId) return;
    if (d.active && e.type === "pointerup") track(e);
    stopScroll();
    drag.current = null;
    setMoving(null);
    setTarget(null);
    if (e.type === "pointerup" && d.active && d.target) void move(d.original, d.id, d.target);
  }

  return <>
    {failed && <p role="alert" className="hint-err">{t("overview.orderFailed")}</p>}
    <div role="list" className={minimal ? "ov-grid" : "quota-overview-list"}>
      {accounts.map((panel, index) => {
        const { id, name } = panel.account;
        return <div key={id} role="listitem" data-account={id}
          className={`quota-overview-item${target === id ? " drop-target" : ""}${moving === id ? " moving" : ""}`}
          onPointerDown={(e) => start(e, id)} onPointerMove={track}
          onPointerCancel={finish} onLostPointerCapture={finish} onPointerUp={finish}
          onClickCapture={(e) => {
            if (suppressClick.current && e.detail > 0) e.stopPropagation();
            suppressClick.current = false;
          }}>
          {renderAccount(panel, () => onOpen(id))}
          {sortable && accounts.length > 1 && <button type="button" className="account-order-handle"
            aria-keyshortcuts="Alt+ArrowUp Alt+ArrowDown" title={t("overview.reorder", { name })}
            aria-label={t("overview.reorder", { name })}
            onKeyDown={(event) => {
              if (!event.altKey || !["ArrowUp", "ArrowDown"].includes(event.key)) return;
              event.preventDefault();
              const next = ids[index + (event.key === "ArrowUp" ? -1 : 1)];
              if (next) void move(ids, id, next);
            }}>⠿</button>}
        </div>;
      })}
    </div>
  </>;
}
