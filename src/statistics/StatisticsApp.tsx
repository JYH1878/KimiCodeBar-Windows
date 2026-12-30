import { useCallback, useEffect, useState } from "react";
import { Tuanzi } from "../components/Tuanzi";
import i18n, { resolveLang } from "../i18n";
import { getInitialSettings, getStatistics, getStatisticsChoices, listAccounts, onLocalUsageUpdated, onQuotaUpdated, onSettingsChanged } from "../ipc";
import { useTheme } from "../theme";
import type { Account, AppSettings, StatisticsDimension, StatisticsFilter, StatisticsOverview } from "../types";
import { Charts, Ranking, Summary } from "./Charts";
import { Details } from "./Details";
import { dimensions, initialFilter, tools, useDisplay, type ChangeFilter, type Display } from "./display";
import { HistoryManager } from "./HistoryManager";

interface FilterProps {
  display: Display;
  change: ChangeFilter;
  remember: (ids: (string | null)[]) => void;
  filter: StatisticsFilter;
  report: StatisticsOverview | null;
}

function DimensionSelect({ display, change, filter, report, kind, remember }: FilterProps & { kind: StatisticsDimension }) {
  const { t, name, problem } = display;
  const current = filter[kind];
  const [choices, setChoices] = useState(report?.facets[kind]);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<unknown>(null);
  async function more() {
    if (!choices || !report || pending) return;
    setPending(true);
    setError(null);
    try {
      const next = await getStatisticsChoices(filter, report.snapshot, kind, choices.entries.length);
      if (kind === "project" || kind === "account") remember(next.entries.map((e) => e.value));
      setChoices({ entries: [...choices.entries, ...next.entries], more: next.more });
    } catch (e) {
      setError(e ?? "error");
    } finally {
      setPending(false);
    }
  }
  return (
    <div className="select-group">
      <label>
        <span>{t(kind)}</span>
        <select value={current ?? ""} aria-label={t(kind)}
          onChange={(e) => change({ [kind]: e.target.value || null })}>
          <option value="">{t("all")}</option>
          {current && !choices?.entries.some((item) => item.value === current) &&
            <option value={current}>{name(kind, current)}</option>}
          {choices?.entries.map((item) =>
            <option key={item.value} value={item.value}>{name(kind, item.value, item.name)}</option>)}
        </select>
      </label>
      {choices?.more && (
        <button type="button" disabled={pending} onClick={() => void more()}>{pending ? t("busy") : t("more")}</button>
      )}
      {error !== null && <p role="alert">{problem(error)}</p>}
    </div>
  );
}

function Filters(props: FilterProps & { reset: () => void }) {
  const { display: { t }, filter, change, reset } = props;
  return (
    <div className="filters" role="group" aria-label={t("filters")}>
      <div className="stat-row">
        <div className="period-tabs" role="group" aria-label={t("range")}>
          {([1, 7, 30, 90] as const).map((days) => (
            <button key={days} type="button" aria-pressed={filter.days === days && !filter.day}
              onClick={() => change({ days, day: null })}>
              {days === 1 ? t("today") : t("recent", { n: days })}
            </button>
          ))}
        </div>
        {filter.day && <button type="button" className="day-chip" title={t("clearDay")} onClick={() => change({ day: null })}>
          {t("dayOnly", { day: filter.day })} ×
        </button>}
        <button type="button" className="reset-button" onClick={reset}>{t("reset")}</button>
      </div>
      <div className="filter-grid">
        {dimensions.map((kind) => <DimensionSelect key={kind + (props.report?.snapshot.key ?? "")} {...props} kind={kind} />)}
      </div>
    </div>
  );
}

function Rules({ display }: { display: Display }) {
  const { t } = display;
  return (
    <section className="stat-card rules" id="source-rules" aria-label={t("counts")}>
      <p>{t("scopeNote")}</p>
      <dl>
        {(["kimi", "claude", "codex", "opencode", "zcode"] as const).map((key, i) => (
          <div key={key}>
            <dt>{tools[key]}</dt>
            <dd>{t(["rulesKimi", "rulesClaude", "rulesCodex", "rulesOpen", "rulesZ"][i])}</dd>
          </div>
        ))}
      </dl>
      <p>{t("zeroNote")}</p>
    </section>
  );
}

function usePreferences(refresh: () => void) {
  useTheme();
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [failed, setFailed] = useState(false);
  const [revision, setRevision] = useState(0);
  useEffect(() => {
    let active = true;
    let changed = false;
    let lastRevision = 0;
    let request = 0;
    let names: Account[] | null = null;
    const setNames = (items: Account[]) => {
      if (!active) return;
      if (names?.some((old) => !items.some((a) => a.id === old.id))) refresh();
      if (!names || names.length !== items.length ||
        names.some((a, i) => a.id !== items[i]?.id || a.name !== items[i]?.name)) {
        names = items;
        setAccounts(items);
      }
    };
    const update = (settings: AppSettings) => {
      if (!active) return;
      const lang = resolveLang(settings.language);
      document.documentElement.lang = lang;
      void i18n.changeLanguage(lang);
    };
    const loadNames = () => {
      const sequence = ++request;
      void listAccounts().then(
        (data) => { if (active && sequence === request) setNames(data); },
        () => { if (active && sequence === request) setFailed(true); },
      );
    };
    setFailed(false);
    const unlisten = onSettingsChanged((settings) => { changed = true; update(settings); loadNames(); });
    // Account edits are broadcast with the panel snapshot. An account
    // removal also clears its history, so discard the visible old report.
    const stopAccounts = onQuotaUpdated((panel) => {
      if (!active || panel.loading) return;
      if (panel.revision !== undefined) {
        if (panel.revision <= lastRevision) return;
        lastRevision = panel.revision;
      }
      ++request;
      setNames(panel.accounts.map((entry) => entry.account));
    });
    void getInitialSettings().then((settings) => { if (!changed) update(settings); },
      () => { if (active && !changed) setFailed(true); });
    loadNames();
    return () => { active = false; unlisten(); stopAccounts(); };
  }, [revision, refresh]);
  return { accounts, failed, retry: () => setRevision((n) => n + 1) };
}

interface Query { filter: StatisticsFilter }
type Outcome = { request: Query; report: StatisticsOverview; ids: Set<string | null> } | { request: Query; error: unknown };

function useReport() {
  const [request, submit] = useState<Query>({ filter: initialFilter });
  const [result, setResult] = useState<Outcome | null>(null);
  // Release the old report and its disambiguation set at the same time as
  // the controls change, even if the replacement query takes a long time.
  const setRequest = useCallback((next: Query | ((prev: Query) => Query)) => {
    setResult(null);
    submit(next);
  }, []);
  const change: ChangeFilter = (patch) => setRequest((prev) => ({ filter: { ...prev.filter, ...patch } }));
  const refresh = useCallback(() => setRequest((prev) => ({ ...prev })), [setRequest]);
  // A newly discovered collision changes labels in all three controls.
  // Late pages from a previous request cannot change the new report.
  const remember = useCallback((ids: (string | null)[]) => {
    setResult((prev) => {
      if (prev?.request !== request || !("ids" in prev) || ids.every((id) => prev.ids.has(id))) return prev;
      return { ...prev, ids: new Set([...prev.ids, ...ids]) };
    });
  }, [request]);

  useEffect(() => {
    let active = true;
    // A strict-mode mount/unmount pair must not issue two heavy reads.
    queueMicrotask(() => {
      if (!active) return;
      void getStatistics(request.filter).then(
        (report) => {
          if (!active) return;
          const ids = new Set([
            ...report.facets.project.entries.map((e) => e.value),
            ...report.facets.account.entries.map((e) => e.value),
            ...report.page.calls.flatMap((c) => [c.project, c.account]),
          ]);
          setResult({ request, report, ids });
        },
        (error) => { if (active) setResult({ request, error }); },
      );
    });
    return () => { active = false; };
  }, [request]);

  useEffect(() => {
    let timer: ReturnType<typeof setTimeout>;
    let lastDay = new Date().toDateString();
    const rollover = () => {
      lastDay = new Date().toDateString();
      // A pinned date can have aged outside its parent range overnight.
      setRequest((prev) => ({ filter: { ...prev.filter, day: null } }));
    };
    const schedule = () => {
      const next = new Date();
      next.setHours(24, 0, 0, 100);
      timer = setTimeout(() => { rollover(); schedule(); }, Math.max(1, next.getTime() - Date.now()));
    };
    const visible = () => {
      if (!document.hidden && lastDay !== new Date().toDateString()) {
        clearTimeout(timer);
        rollover();
        schedule();
      }
    };
    schedule();
    document.addEventListener("visibilitychange", visible);
    const unlisten = onLocalUsageUpdated(refresh);
    return () => {
      unlisten();
      document.removeEventListener("visibilitychange", visible);
      clearTimeout(timer);
    };
  }, [refresh, setRequest]);
  const outcome = result?.request === request ? result : null;
  return { outcome, filter: request.filter, change, refresh, remember, reset: () => setRequest({ filter: initialFilter }) };
}

export function StatisticsApp() {
  const { outcome, filter, change, refresh, remember, reset } = useReport();
  const { accounts, failed, retry } = usePreferences(refresh);
  const report = outcome && "report" in outcome ? outcome.report : null;
  const display = useDisplay(accounts, outcome && "ids" in outcome ? outcome.ids : null);
  const { t, problem } = display;
  const [manage, setManage] = useState(false);
  const [rules, setRules] = useState(false);
  const [managing, setManaging] = useState(false);
  useEffect(() => { document.title = t("title") + " · KimiCodeBar"; }, [t]);

  return (
    <main className="statistics">
      <header className="stat-row">
        <div className="brand-block">
          <Tuanzi className="stat-mark" />
          <div>
            <h1>{t("title")}</h1>
            <small>KimiCodeBar · {t("local")} · {t("timeBasis")}
              {report && " · " + t("asOf", { time: display.timestamp(report.snapshot.at_ms) })}
            </small>
          </div>
        </div>
        <div className="action-line">
          <button type="button" aria-expanded={rules} aria-controls="source-rules" onClick={() => setRules(!rules)}>{t("counts")}</button>
          <button type="button" disabled={managing} aria-expanded={manage} onClick={() => setManage(!manage)}>{t("manage")}</button>
          <button type="button" className="primary" onClick={refresh}>{t("refresh")}</button>
        </div>
      </header>
      {failed && <div role="alert">{t("metadataError")} <button type="button" onClick={retry}>{t("retry")}</button></div>}
      {rules && <Rules display={display} />}
      {manage && <HistoryManager display={display} accounts={accounts} onClose={() => setManage(false)} onApplied={refresh} onBusy={setManaging} />}
      <Filters display={display} change={change} filter={filter} report={report} reset={reset} remember={remember} />
      {!outcome && <p className="stat-card load-state" role="status">{t("loading")}</p>}
      {outcome && "error" in outcome && (
        <div className="stat-card load-state" role="alert">
          {problem(outcome.error)} <button type="button" onClick={refresh}>{t("retry")}</button>
        </div>
      )}
      {report && (
        <>
          <Summary display={display} report={report} />
          {report.current.calls === 0 && (
            <div className="stat-card empty-state" role="status">
              <h2>{t("empty")}</h2>
              <p>{t(report.current.coverage === "zero" ? "zeroHint" : "emptyHint")}</p>
            </div>
          )}
          <Charts display={display} report={report} change={change} key={"charts-" + report.snapshot.key} />
          {report.current.calls > 0 && (
            <div className="rankings">
              <Ranking kind="project" entries={report.facets.project.entries} display={display} change={change} />
              <Ranking kind="model" entries={report.facets.model.entries} display={display} change={change} />
            </div>
          )}
          <Details key={report.snapshot.key} display={display} report={report} filter={filter} change={change} refresh={refresh} remember={remember} />
        </>
      )}
    </main>
  );
}
