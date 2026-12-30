import { useMemo, useState, type CSSProperties, type KeyboardEvent } from "react";
import type { StatisticsDay, StatisticsEntry, StatisticsOverview, StatisticsPeriod } from "../types";
import { counters, type ChangeFilter, type Display } from "./display";

interface OverviewProps {
  display: Display;
  report: StatisticsOverview;
}

function reliable(period: StatisticsPeriod) {
  return period.coverage === "recorded" || period.coverage === "zero";
}

export function Summary({ display, report }: OverviewProps) {
  const { t, number } = display;
  const { current, previous, days } = report;
  const lastScan = days[days.length - 1]?.last_scan_ms;
  const change = () => {
    if (!reliable(current) || !reliable(previous) || previous.tokens === null || current.tokens === null) {
      return t("unavailableDelta");
    }
    if (previous.tokens === 0) return t("zeroBase");
    const percent = (current.tokens / previous.tokens - 1) * 100;
    return t("change", { change: (percent > 0 ? "+" : "") + percent.toFixed(1) + "%" });
  };
  return (
    <section className="stat-card summary-card" aria-label={t("summary")}>
      <div className="summary-main">
        <div>
          <h2>{t("total")} <span className="period-status">{current.ongoing ? t("ongoing") : t("finished")}</span></h2>
          <strong className="big-number">{number(current.tokens)}</strong>
          <p>{current.from} – {current.through} · {t("callsCount", { n: number(current.calls) })}</p>
        </div>
        <div>
          <h2>{t("previous")}</h2>
          <strong>{number(previous.tokens)} <small>{t(previous.coverage)}</small></strong>
          <p>{previous.from} – {previous.through}</p>
          <p>{change()}</p>
        </div>
        <div>
          <h2>{t("coverage")}</h2>
          <strong className={"data-" + current.coverage}>{t(current.coverage)}</strong>
          <p>{t("coveredDays", { n: current.covered_days, total: days.length })}</p>
          {lastScan != null && <p>{t("lastScan", { time: display.timestamp(lastScan) })}</p>}
        </div>
      </div>
      <div className="counter-grid" role="group" aria-label={t("breakdown")}>
        {counters.map((field) => {
          const part = current.parts[field];
          return (
            <div key={field}>
              <h3>{t(field)}</h3>
              <strong>{number(part.tokens)}</strong>
              <small>{part.known === 0 ? t("unknown") : t("reported", { n: number(part.known), total: number(current.calls) })}</small>
            </div>
          );
        })}
      </div>
      <p className="source-note">{t("inputHint")} {!reliable(current) && t("partialHint")}</p>
    </section>
  );
}

function dayLabel(day: StatisticsDay, display: Display) {
  const { t, number } = display;
  return t("dayLabel", {
    day: day.day, value: day.tokens === null ? t("unknown") : number(day.tokens) + " Token",
    state: t(day.coverage), calls: t("callsCount", { n: number(day.calls) }),
  });
}

interface ChartProps extends OverviewProps { change: ChangeFilter }

function navigate(event: KeyboardEvent<HTMLButtonElement>, index: number, count: number, vertical: number) {
  const offsets: Record<string, number> = {
    ArrowLeft: -1, ArrowRight: 1, ArrowUp: -vertical, ArrowDown: vertical,
    Home: -index, End: count - 1 - index,
  };
  if (!Object.prototype.hasOwnProperty.call(offsets, event.key)) return;
  event.preventDefault();
  const next = Math.min(count - 1, Math.max(0, index + offsets[event.key]));
  event.currentTarget.parentElement?.querySelectorAll("button")[next]?.focus();
}

export function Charts({ report, display, change }: ChartProps) {
  const { days } = report;
  const { t, shortDay, number, weekdays } = display;
  const [active, setActive] = useState(days.length - 1);
  // Bars, the heat map and the live readout use the same localized text.
  // Moving between days only changes which entry is active.
  const labels = useMemo(() => days.map(day => dayLabel(day, display)), [days, display]);
  const max = Math.max(...days.map((d) => d.tokens ?? 0), 0);
  const heatStart = (new Date(days[0].day + "T00:00:00Z").getUTCDay() + 6) % 7;
  const compact = days.length <= 7;
  const firstOfWeeks = days.filter((_, i) => i === 0 || (i + heatStart) % 7 === 0);
  function control(d: StatisticsDay, i: number, step: number) {
    const label = labels[i];
    return {
      key: d.day,
      title: label,
      "aria-label": label,
      "data-coverage": d.coverage,
      tabIndex: i === active ? 0 : -1,
      onKeyDown: (e: KeyboardEvent<HTMLButtonElement>) => navigate(e, i, days.length, step),
      onFocus: () => setActive(i),
      onMouseEnter: () => setActive(i),
      onClick: () => change({ day: d.day }),
    };
  }
  return (
    <section className="stat-card charts-card" aria-label={t("chooseDate")}>
      <div className="chart-layout">
        <div>
          <div className="stat-row">
            <h2 id="trend-heading">{t("trend")}</h2>
            <small>{t("chartHint")}</small>
          </div>
          <div className="axis">{max > 0 ? t("peak", { value: number(max) }) : "—"}</div>
          <div className="bars" role="group" aria-labelledby="trend-heading">
            {days.map((d, i) => {
              const { key, ...props } = control(d, i, 1);
              return (
                <button key={key} type="button" {...props}
                  data-active={i === active} className="bar-hit"
                  style={{ "--amount": (d.tokens && max ? d.tokens / max * 100 : 0) + "%" } as CSSProperties}>
                  {d.tokens !== null && d.tokens > 0 ? <span className="bar-fill" />
                    : <span className="day-symbol">{d.coverage === "zero" ? "0" : d.coverage === "partial" ? "?" : "–"}</span>}
                </button>
              );
            })}
          </div>
          <div className="axis-labels" aria-hidden="true">
            {days.filter((_, i) => days.length === 1 || i === 0 || i === days.length - 1 ||
              (i === Math.floor((days.length - 1) / 2) && days.length > 2)).map((d) => (
                <span key={d.day}>{shortDay(d.day)}</span>
              ))}
          </div>
        </div>
        <div>
          <div className="stat-row">
            <h2 id="heat-heading">{t("heat")}</h2>
            <small className="heat-scale">{t("low")}{[1,2,3,4].map((level) => <i key={level} data-level={level} />)}{t("high")}</small>
          </div>
          <div className={compact ? "calendar compact" : "calendar"}>
            {!compact && (
              <div className="week-starts" aria-hidden="true">
                {firstOfWeeks.map((d) => <span key={d.day}>{d.day.slice(5).replace("-", "/")}</span>)}
              </div>
            )}
            <div className="week-names" aria-hidden="true">{weekdays.map((label) => <span key={label}>{label}</span>)}</div>
            <div className={"heat-grid" + (compact ? " small-range" : "")} role="group" aria-labelledby="heat-heading">
              {days.map((d, i) => {
                const { key, ...props } = control(d, i, 7);
                const level = d.tokens && max ? Math.ceil(d.tokens / max * 4) : 0;
                return (
                  <button key={key} type="button" {...props} data-level={level} data-active={i === active}
                    style={i === 0 ? { gridColumnStart: heatStart + 1 } : undefined}>
                    {d.coverage === "zero" ? "0" : d.tokens === null ? d.coverage === "partial" ? "?" : "–" :
                      compact ? d.day.slice(-2) : ""}
                  </button>
                );
              })}
            </div>
          </div>
        </div>
      </div>
      <div className="chart-notes">
        <span className="inspect-day">{labels[active] ?? labels[days.length - 1]}</span>
        <div className="legend">
          {(["recorded", "zero", "partial", "missing"] as const).map((status) =>
            <span key={status}><i data-coverage={status} />{t(status)}</span>)}
        </div>
      </div>
    </section>
  );
}

export function Ranking({ kind, entries, display, change }: {
  kind: "project" | "model";
  entries: StatisticsEntry[];
  display: Display;
  change: ChangeFilter;
}) {
  const { t, number, name } = display;
  const top = entries.slice(0, 6);
  const peak = top[0]?.tokens || 1;
  return (
    <section className="stat-card rank-card" aria-labelledby={kind + "-heading"}>
      <div className="stat-row">
        <h2 id={kind + "-heading"}>{t(kind === "project" ? "projectRank" : "modelRank")}</h2>
        <small>{t("top", { n: top.length })}</small>
      </div>
      <ol>
        {top.map((row, index) => {
          const label = name(kind, row.value, row.name);
          return (
            <li key={row.value}>
              <button type="button" title={label} aria-label={t("drill", { kind: t(kind), value: label })}
                onClick={() => change({ [kind]: row.value })}>
                <span className="ordinal">{index + 1}</span>
                <span className="rank-content"><span>{label}</span>
                  <span className="rank-track"><i style={{ width: ((row.tokens ?? 0) / peak) * 100 + "%" }} /></span>
                </span>
                <span className="rank-count">{number(row.tokens)}<small>{t("callsCount", { n: number(row.calls) })}</small></span>
              </button>
            </li>
          );
        })}
      </ol>
    </section>
  );
}
