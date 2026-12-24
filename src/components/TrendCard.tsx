import { useId, useMemo, useState, type KeyboardEvent, type PointerEvent } from "react";
import { useTranslation } from "react-i18next";
import type { HistoryPoint } from "../types";
import "./trend.css";

const DAY = 24 * 3600;
const GAP = 30 * 60;
const WIDTH = 320;
const LEFT = 30;
const RIGHT = 316;
const TOP = 4;
const BOTTOM = 60;
const TICK_HOURS = [0, 6, 12, 18];
const LABEL_GAP = 5;
const AXIS_BASELINE = 12;
const DATE_BASELINE = 26;
const SERIES = [
  { field: "weekly", label: "trend.legend7d", color: "var(--accent)" },
  { field: "monthly", label: "trend.legendMonth", color: "var(--seg-kimi, var(--accent))" },
  { field: "five_hour", label: "trend.legend5h", color: "var(--accent-2)" },
] as const;

type Entry = { kind: "sample"; point: HistoryPoint; time: number }
  | { kind: "gap"; from: number; to: number; time: number };

interface AxisTick {
  x: number;
  label: string;
  midnight: boolean;
}

function localTicks(start: number, end: number) {
  const ticks: { date: Date; time: number; midnight: boolean }[] = [];
  let day = new Date(start * 1000);
  day.setHours(0, 0, 0, 0);
  // 按本地日历取整点，图上仍按实际经过的秒数定位。
  while (day.getTime() / 1000 <= end) {
    for (const hour of TICK_HOURS) {
      const date = new Date(day);
      date.setHours(hour, 0, 0, 0);
      const time = date.getTime() / 1000;
      if (time >= start && time <= end) ticks.push({ date, time, midnight: hour === 0 });
    }
    day = new Date(day.getFullYear(), day.getMonth(), day.getDate() + 1);
  }
  return ticks;
}

// 11px 等宽字的保守宽度估计。文字和绘图区使用同宽 viewBox，窄窗等比缩放。
function labelWidth(label: string): number {
  return Array.from(label).reduce((width, char) => width + (char <= "\x7f" ? 6.6 : 11), 0);
}

function layoutAxisLabels(ticks: AxisTick[], nowLabel: string) {
  const labelEnd = RIGHT - labelWidth(nowLabel) - LABEL_GAP;
  const labels: {
    tick: AxisTick;
    x: number;
    y: number;
    anchor: "start" | "middle" | "end";
    left: number;
    right: number;
  }[] = [];
  // 优先留出跨天标记的位置，靠近“现在”的普通整点可省略。
  const prioritized = [...ticks].sort((a, b) => Number(b.midnight) - Number(a.midnight));
  for (const tick of prioritized) {
    const half = labelWidth(tick.label) / 2;
    if (tick.midnight && (tick.x - half < LEFT || tick.x + half > labelEnd)) {
      const nearLeft = tick.x - half < LEFT;
      // 日期标签靠边时换行，并让文字边缘仍与竖线对齐。
      labels.push({
        tick, x: tick.x, y: DATE_BASELINE, anchor: nearLeft ? "start" : "end",
        left: nearLeft ? tick.x : tick.x - half * 2,
        right: nearLeft ? tick.x + half * 2 : tick.x,
      });
      continue;
    }
    const center = Math.max(LEFT + half, Math.min(tick.x, labelEnd - half));
    if (!tick.midnight && tick.x + half > labelEnd) continue;
    const left = center - half;
    const right = center + half;
    if (labels.some(label => label.y === AXIS_BASELINE && left < label.right + LABEL_GAP && right > label.left - LABEL_GAP)) continue;
    labels.push({ tick, x: center, y: AXIS_BASELINE, anchor: "middle", left, right });
  }
  return labels.sort((a, b) => a.tick.x - b.tick.x);
}

const y = (pct: number) => BOTTOM - (BOTTOM - TOP) * Math.min(100, Math.max(0, pct)) / 100;

export function TrendCard({ points, weekly = true, monthly = false }: {
  points: HistoryPoint[] | null;
  weekly?: boolean;
  monthly?: boolean;
}) {
  const { t, i18n } = useTranslation();
  const uid = useId();
  const [selectedTime, setSelectedTime] = useState<number | null>(null);
  const end = Math.floor(Date.now() / 1000);
  const start = end - DAY;
  const x = (ts: number) => LEFT + (ts - start) / DAY * (RIGHT - LEFT);
  const axisClock = useMemo(() => new Intl.DateTimeFormat(i18n.language, {
    hour: "2-digit", minute: "2-digit", hourCycle: "h23",
  }), [i18n.language]);
  const sampleClock = useMemo(() => new Intl.DateTimeFormat(i18n.language, {
    month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", hourCycle: "h23",
  }), [i18n.language]);
  const enabled = useMemo(() => SERIES.filter(s =>
    s.field === "weekly" ? weekly : s.field === "monthly" ? monthly : true), [weekly, monthly]);
  const samples = useMemo(() => (points ?? []).filter(p => p.t >= start && p.t <= end &&
    enabled.some(s => p[s.field] != null)).sort((a, b) => a.t - b.t), [points, start, end, enabled]);
  const series = enabled.filter(s => samples.some(p => p[s.field] != null));

  const entries = useMemo(() => {
    const list: Entry[] = [];
    function addGap(from: number, to: number) {
      if (to - from > GAP) list.push({ kind: "gap", from, to, time: (from + to) / 2 });
    }
    let previous = start;
    for (const point of samples) {
      addGap(previous, point.t);
      list.push({ kind: "sample", point, time: point.t });
      previous = point.t;
    }
    addGap(previous, end);
    return list;
  }, [samples, start, end]);

  const index = entries.findIndex(entry => entry.time === selectedTime);
  const active = entries[index];
  const sliderEntry = active ?? entries[entries.length - 1];
  const formatPct = (value?: number | null) => value == null ? t("trend.missing") : `${Number(value.toFixed(1))}%`;
  const today = new Date(end * 1000);
  const yesterday = new Date(today);
  yesterday.setDate(yesterday.getDate() - 1);
  const nowLabel = t("trend.axisNow");
  const axisTicks = samples.length < 2 ? [] : localTicks(start, end).map(({ date, time, midnight }) => {
    const clock = axisClock.format(date);
    let label = clock;
    if (midnight) {
      const localDay = date.toDateString();
      if (localDay === today.toDateString()) label = t("trend.axisToday", { time: clock });
      else if (localDay === yesterday.toDateString()) label = t("trend.axisYesterday", { time: clock });
      else label = sampleClock.format(date);
    }
    return { x: x(time), label, midnight };
  });
  const axisLabels = layoutAxisLabels(axisTicks, nowLabel);
  const axisHeight = axisLabels.some(label => label.y === DATE_BASELINE) ? 31 : 18;
  const heading = (entry: Entry) => entry.kind === "gap"
    ? `${sampleClock.format(entry.from * 1000)} – ${sampleClock.format(entry.to * 1000)}`
    : sampleClock.format(entry.time * 1000);
  const detail = (entry: Entry) => entry.kind === "gap" ? [t("trend.gap")]
    : series.map(s => `${t(s.label)} ${formatPct(entry.point[s.field])}`);

  function inspect(event: PointerEvent<HTMLDivElement>) {
    if (event.buttons !== 0 || event.pointerType === "touch") return;
    const bounds = event.currentTarget.getBoundingClientRect();
    const sx = (event.clientX - bounds.left) / bounds.width * WIDTH;
    const time = start + Math.max(0, Math.min(1, (sx - LEFT) / (RIGHT - LEFT))) * DAY;
    const gap = entries.find(entry => entry.kind === "gap" && time >= entry.from && time <= entry.to);
    const nearest = samples.reduce((a, b) => Math.abs(a.t - time) <= Math.abs(b.t - time) ? a : b);
    // Give each real sample a one-pixel hit target at the edge of a gap.
    setSelectedTime(gap && Math.abs(x(nearest.t) - sx) > 1 ? gap.time : nearest.t);
  }
  function navigate(event: KeyboardEvent<HTMLDivElement>) {
    let next = index < 0 ? entries.length - 1 : index;
    switch (event.key) {
      case "ArrowLeft": case "ArrowDown": next--; break;
      case "ArrowRight": case "ArrowUp": next++; break;
      case "Home": next = 0; break;
      case "End": next = entries.length - 1; break;
      case "Escape": setSelectedTime(null); event.stopPropagation(); return;
      default: return;
    }
    event.preventDefault();
    event.stopPropagation();
    setSelectedTime(entries[Math.min(entries.length - 1, Math.max(0, next))].time);
  }

  if (samples.length === 0) return null;
  return (
    <div className="pcard trend-card">
      <div className="usage-head">
        <span className="usage-title">{t("trend.title")}</span>
        <span className="trend-legend">{series.map(s => (
          <span key={s.field} className="trend-legend-item">
            <span className="trend-chip" style={{ background: s.color }} />{t(s.label)}
          </span>
        ))}</span>
      </div>
      {samples.length < 2 ? <p className="trend-empty">{t("trend.empty")}</p> : (
        <>
          <div className="trend-inspector" tabIndex={0} role="slider"
            aria-label={t("trend.ariaLabel")} aria-valuemin={1} aria-valuemax={entries.length}
            aria-valuenow={index < 0 ? entries.length : index + 1}
            aria-valuetext={[heading(sliderEntry), ...detail(sliderEntry)].join(", ")}
            onPointerMove={inspect} onPointerLeave={() => setSelectedTime(null)}
            onFocus={() => setSelectedTime(entries[entries.length - 1].time)}
            onBlur={() => setSelectedTime(null)} onKeyDown={navigate}>
            <svg className="trend-chart" viewBox={`0 0 ${WIDTH} 64`} aria-hidden>
              <defs><pattern id={uid} width="5" height="5" patternUnits="userSpaceOnUse">
                <path d="M-1,1 L1,-1 M0,5 L5,0 M4,6 L6,4" className="trend-hatch" />
              </pattern></defs>
              {entries.map(entry => {
                if (entry.kind !== "gap") return null;
                const width = x(entry.to) - x(entry.from);
                return <g key={entry.time}>
                  <rect x={x(entry.from)} y={TOP} width={width} height={BOTTOM - TOP} fill={`url(#${uid})`} />
                  {width >= 38 && <text className="trend-gap-label" x={x(entry.time)} y={(TOP + BOTTOM) / 2} textAnchor="middle" dominantBaseline="middle">
                    {t("trend.gapShort")}
                  </text>}
                </g>;
              })}
              {[0, 50, 100].map(pct => (
                <g key={pct}>
                  <text className="trend-scale" x={LEFT - 4} y={y(pct)} dy={pct === 100 ? "0.8em" : "0.33em"} textAnchor="end">{pct}%</text>
                  <line className="trend-ref" x1={LEFT} x2={RIGHT} y1={y(pct)} y2={y(pct)} />
                </g>
              ))}
              {axisTicks.filter(tick => tick.midnight).map(tick => (
                <line key={tick.x} className="trend-midnight" x1={tick.x} x2={tick.x} y1={TOP} y2={BOTTOM} />
              ))}
              {series.map(s => {
                const segments: { x: number; y: number }[][] = [];
                let penUp = true;
                for (const entry of entries) {
                  const pct = entry.kind === "sample" ? entry.point[s.field] : null;
                  if (pct == null) { penUp = true; continue; }
                  if (penUp) segments.push([]);
                  segments[segments.length - 1].push({ x: x(entry.time), y: y(pct) });
                  penUp = false;
                }
                const finalSegment = segments[segments.length - 1];
                const last = finalSegment?.[finalSegment.length - 1];
                return <g key={s.field} fill={s.color} stroke={s.color}>{segments.map((segment, i) => (
                  segment.length === 1 ? <circle key={i} cx={segment[0].x} cy={segment[0].y} r="1.5" /> :
                  <polyline key={i} points={segment.map(p => `${p.x.toFixed(2)},${p.y.toFixed(2)}`).join(" ")}
                    fill="none" strokeWidth="1.8" strokeLinejoin="round" strokeLinecap="round" />
                ))}{last && <circle cx={last.x} cy={last.y} r="2.2" stroke="var(--card-bg)" />}</g>;
              })}
              {active?.kind === "sample" && <g>
                <line className="trend-cursor" x1={x(active.time)} x2={x(active.time)} y1={TOP} y2={BOTTOM} />
                {series.map(s => {
                  const value = active.point[s.field];
                  return value == null ? null : <circle key={s.field} cx={x(active.time)} cy={y(value)} r="3" fill={s.color} stroke="var(--card-bg)" />;
                })}
              </g>}
            </svg>
            {active && <div className={`trend-readout ${x(active.time) < 160 ? "at-right" : ""}`} aria-hidden>
              <strong>{heading(active)}</strong>
              <span>{detail(active).join(" · ")}</span>
            </div>}
          </div>
          <svg className="trend-axis" viewBox={`0 0 ${WIDTH} ${axisHeight}`} aria-hidden>
            {axisLabels.map(({ tick, x: labelX, y: labelY, anchor }) => (
              <text key={tick.x} className={tick.midnight ? "trend-axis-day" : undefined}
                x={labelX} y={labelY} textAnchor={anchor}>{tick.label}</text>
            ))}
            <text x={RIGHT} y={AXIS_BASELINE} textAnchor="end">{nowLabel}</text>
          </svg>
        </>
      )}
    </div>
  );
}
