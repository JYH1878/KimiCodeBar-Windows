import { useId, useMemo, useState, type KeyboardEvent, type PointerEvent, type ReactElement } from "react";
import { useTranslation } from "react-i18next";
import { sampleCount, sampleTime, sampleValue, type History } from "../historyBuffer";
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

type Gap = { from: number; to: number; t: number };
// Actual samples stay in the single IPC buffer. Navigation stores row numbers
// and the few missing intervals, with no per-point object reconstruction.
type Entry = number | Gap;
const EMPTY: History = [];

// Samples are stably time-ordered, with each gap between its neighbours.
// Keep the first row on a timestamp tie, including after a refresh.
function lowerBound(points: History, entries: Entry[], time: number) {
  let lo = 0, hi = entries.length;
  while (lo < hi) {
    const mid = Math.floor((lo + hi) / 2);
    const entry = entries[mid];
    const at = typeof entry === "number" ? sampleTime(points, entry) : entry.t;
    if (at < time) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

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

function plot(history: History, entries: Entry[], series: typeof SERIES[number], start: number, xLabels?: string[]) {
  // Only the SVG output survives. A missing component and a time gap both
  // break the line. Keep unrounded coordinates for singletons and endpoints.
  const segments: ReactElement[] = [];
  const points: string[] = [];
  let cx = 0, cy = 0;
  function flush() {
    if (!points.length) return;
    const key = segments.length;
    segments.push(points.length === 1
      ? <circle key={key} cx={cx} cy={cy} r="1.5" />
      : <polyline key={key} points={points.join(" ")} fill="none" strokeWidth="1.8" strokeLinejoin="round" strokeLinecap="round" />);
    points.length = 0;
  }
  for (let i = 0; i < entries.length; i++) {
    const entry = entries[i];
    if (typeof entry !== "number") {
      flush();
      continue;
    }
    const pct = sampleValue(history, entry, series.field);
    if (pct == null) {
      flush();
      continue;
    }
    cx = LEFT + (sampleTime(history, entry) - start) / DAY * (RIGHT - LEFT);
    cy = y(pct);
    const label = xLabels ? (xLabels[i] ??= cx.toFixed(2)) : cx.toFixed(2);
    points.push(`${label},${cy.toFixed(2)}`);
  }
  flush();
  return <g key={series.field} fill={series.color} stroke={series.color}>
    {segments}{segments.length > 0 && <circle cx={cx} cy={cy} r="2.2" stroke="var(--card-bg)" />}
  </g>;
}

export function TrendCard({ points: input, weekly = true, monthly = false }: {
  points: History | null;
  weekly?: boolean;
  monthly?: boolean;
}) {
  const { t, i18n } = useTranslation();
  const points = input ?? EMPTY;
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
  const { visibleCount, series, entries, gaps } = useMemo(() => {
    const samples: number[] = [];
    let sorted = true;
    const count = sampleCount(points);
    for (let i = 0; i < count; i++) {
      const time = sampleTime(points, i);
      if (time < start || time > end) continue;
      if (enabled.every(s => sampleValue(points, i, s.field) == null)) continue;
      if (samples.length && time < sampleTime(points, samples[samples.length - 1])) sorted = false;
      samples.push(i);
    }
    if (!sorted) samples.sort((a, b) => sampleTime(points, a) - sampleTime(points, b));
    const series = enabled.filter(s => samples.some(i => sampleValue(points, i, s.field) != null));
    // Share the ordered row indices with keyboard and pointer navigation.
    // Only allocate a second list if a gap needs to be inserted.
    let entries: Entry[] = samples;
    const gaps: Gap[] = [];
    function addGap(from: number, to: number, before: number) {
      if (to - from <= GAP) return;
      if (entries === samples) entries = samples.slice(0, before);
      const gap = { from, to, t: (from + to) / 2 };
      gaps.push(gap);
      entries.push(gap);
    }
    let previous = start;
    for (let i = 0; i < samples.length; i++) {
      const row = samples[i];
      const time = sampleTime(points, row);
      addGap(previous, time, i);
      if (entries !== samples) entries.push(row);
      previous = time;
    }
    addGap(previous, end, samples.length);
    return { visibleCount: samples.length, series, entries, gaps };
  }, [points, start, end, enabled]);

  // The legend depends on the visible series and the language, not the cursor.
  const legend = useMemo(() => (
    <div className="usage-head">
      <span className="usage-title">{t("trend.title")}</span>
      <span className="trend-legend">{series.map(s => (
        <span key={s.field} className="trend-legend-item">
          <span className="trend-chip" style={{ background: s.color }} />{t(s.label)}
        </span>
      ))}</span>
    </div>
  ), [series, t]);
  const curves = useMemo(() => {
    if (visibleCount < 2) return null;
    // Only share formatted x coordinates inside this draw, never across
    // clock ticks. Circles still use unrounded coordinates.
    const labels = series.length > 1 ? new Array<string>(entries.length) : undefined;
    return series.map(s => plot(points, entries, s, start, labels));
  }, [points, entries, series, start, visibleCount]);
  const timeOf = (entry: Entry) => typeof entry === "number" ? sampleTime(points, entry) : entry.t;
  const hit = selectedTime === null ? entries.length : lowerBound(points, entries, selectedTime);
  const index = hit < entries.length && timeOf(entries[hit]) === selectedTime ? hit : -1;
  const active = entries[index];
  const sliderEntry = active ?? entries[entries.length - 1];
  const formatPct = (value?: number | null) => value == null ? t("trend.missing") : `${Number(value.toFixed(1))}%`;
  const today = new Date(end * 1000);
  const yesterday = new Date(today);
  yesterday.setDate(yesterday.getDate() - 1);
  const nowLabel = t("trend.axisNow");
  const axisTicks = visibleCount < 2 ? [] : localTicks(start, end).map(({ date, time, midnight }) => {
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
  const heading = (entry: Entry) => typeof entry !== "number"
    ? `${sampleClock.format(entry.from * 1000)} – ${sampleClock.format(entry.to * 1000)}`
    : sampleClock.format(timeOf(entry) * 1000);
  const detail = (entry: Entry) => typeof entry !== "number" ? [t("trend.gap")]
    : series.map(s => `${t(s.label)} ${formatPct(sampleValue(points, entry, s.field))}`);

  function inspect(event: PointerEvent<HTMLDivElement>) {
    if (event.buttons !== 0 || event.pointerType === "touch") return;
    const bounds = event.currentTarget.getBoundingClientRect();
    const sx = (event.clientX - bounds.left) / bounds.width * WIDTH;
    const time = start + Math.max(0, Math.min(1, (sx - LEFT) / (RIGHT - LEFT))) * DAY;
    const gap = gaps.find(entry => time >= entry.from && time <= entry.to);
    const pos = lowerBound(points, entries, time);
    let nearest = Infinity;
    // There cannot be adjacent gaps. Look one extra slot each way for
    // the closest real point, preferring the earlier one on a tie.
    for (let i = Math.max(0, pos - 2); i < Math.min(entries.length, pos + 2); i++) {
      const row = entries[i];
      if (typeof row !== "number") continue;
      const at = sampleTime(points, row);
      if (Math.abs(at - time) < Math.abs(nearest - time)) nearest = at;
      if (at >= time) break;
    }
    // Give each real sample a one-pixel hit target at the edge of a gap.
    setSelectedTime(gap && Math.abs(x(nearest) - sx) > 1 ? gap.t : nearest);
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
    setSelectedTime(timeOf(entries[Math.min(entries.length - 1, Math.max(0, next))]));
  }

  if (visibleCount === 0) return null;
  return (
    <div className="pcard trend-card">
      {legend}
      {visibleCount < 2 ? <p className="trend-empty">{t("trend.empty")}</p> : (
        <>
          <div className="trend-inspector" tabIndex={0} role="slider"
            aria-label={t("trend.ariaLabel")} aria-valuemin={1} aria-valuemax={entries.length}
            aria-valuenow={index < 0 ? entries.length : index + 1}
            aria-valuetext={[heading(sliderEntry), ...detail(sliderEntry)].join(", ")}
            onPointerMove={inspect} onPointerLeave={() => setSelectedTime(null)}
            onFocus={() => setSelectedTime(timeOf(entries[entries.length - 1]))}
            onBlur={() => setSelectedTime(null)} onKeyDown={navigate}>
            <svg className="trend-chart" viewBox={`0 0 ${WIDTH} 64`} aria-hidden>
              <defs><pattern id={uid} width="5" height="5" patternUnits="userSpaceOnUse">
                <path d="M-1,1 L1,-1 M0,5 L5,0 M4,6 L6,4" className="trend-hatch" />
              </pattern></defs>
              {gaps.map(entry => {
                const width = x(entry.to) - x(entry.from);
                return <g key={entry.t}>
                  <rect x={x(entry.from)} y={TOP} width={width} height={BOTTOM - TOP} fill={`url(#${uid})`} />
                  {width >= 38 && <text className="trend-gap-label" x={x(entry.t)} y={(TOP + BOTTOM) / 2} textAnchor="middle" dominantBaseline="middle">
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
              {curves}
              {typeof active === "number" && <g>
                <line className="trend-cursor" x1={x(timeOf(active))} x2={x(timeOf(active))} y1={TOP} y2={BOTTOM} />
                {series.map(s => {
                  const value = sampleValue(points, active, s.field);
                  return value == null ? null : <circle key={s.field} cx={x(timeOf(active))} cy={y(value)} r="3" fill={s.color} stroke="var(--card-bg)" />;
                })}
              </g>}
            </svg>
            {active !== undefined && <div className={`trend-readout ${x(timeOf(active)) < 160 ? "at-right" : ""}`} aria-hidden>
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
