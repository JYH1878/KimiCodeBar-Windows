import { useState } from "react";
import { exportStatistics, getStatisticsPage } from "../ipc";
import type { StatisticsFilter, StatisticsFormat, StatisticsOverview, StatisticsReceipt } from "../types";
import { counters, type ChangeFilter, type Display } from "./display";

interface Props {
  display: Display;
  filter: StatisticsFilter;
  report: StatisticsOverview;
  change: ChangeFilter;
  refresh: () => void;
  remember: (ids: (string | null)[]) => void;
}

function ExportActions({ display, report, filter, refresh }: Props) {
  const { t, number, problem } = display;
  const [pending, setPending] = useState<StatisticsFormat | null>(null);
  const [receipt, setReceipt] = useState<StatisticsReceipt | null>(null);
  const [failure, setFailure] = useState<{ error: unknown; format: StatisticsFormat } | null>(null);
  async function save(format: StatisticsFormat) {
    if (pending) return;
    setPending(format);
    setReceipt(null);
    setFailure(null);
    try {
      setReceipt(await exportStatistics(filter, report.snapshot, format));
    } catch (error) {
      setFailure({ error, format });
    } finally {
      setPending(null);
    }
  }
  return (
    <div className="export-actions" role="group" aria-label={t("exportAll")}>
      <div className="action-line">
        <small>{t("exportAll")}</small>
        {(["csv", "json"] as const).map((format) =>
          <button type="button" key={format} disabled={pending !== null}
            onClick={() => void save(format)}>{pending === format ? t("busy") : t("export", { format: format.toUpperCase() })}</button>)}
      </div>
      {failure && <div role="alert">{problem(failure.error, "exportError")}
        <button type="button" onClick={() => failure.error === "stale" ? refresh() : void save(failure.format)}>
          {failure.error === "stale" ? t("refresh") : t("retry")}
        </button>
      </div>}
      {receipt && <p role="status">{t("exported", { n: number(receipt.calls), file: "%APPDATA%\\KimiCodeBar\\exports\\" + receipt.file })}</p>}
    </div>
  );
}

// The parent keys this subtree by the ledger snapshot. A delayed page or
// export completion can only update its own snapshot, never a new filter.
export function Details(props: Props) {
  const { display, filter, report, change, refresh } = props;
  const { number, t, name, problem } = display;
  const [page, setPage] = useState(report.page);
  const [pending, setPending] = useState(false);
  const [failure, setFailure] = useState<{ offset: number; error: unknown } | null>(null);
  const pageSize = report.page.calls.length;
  async function move(offset: number) {
    if (pending) return;
    setPending(true);
    setFailure(null);
    try {
      const next = await getStatisticsPage(filter, report.snapshot, offset);
      props.remember(next.calls.flatMap((c) => [c.project, c.account]));
      setPage(next);
    } catch (error) {
      setFailure({ offset, error });
    } finally {
      setPending(false);
    }
  }

  const missing = t("unknown"), included = t("included");
  return (
    <section className="stat-card call-card" aria-labelledby="call-heading">
      <div className="stat-row">
        <h2 id="call-heading">{t("detail")}</h2>
        <ExportActions {...props} />
      </div>
      {failure && <div role="alert">{problem(failure.error)}
        <button type="button" onClick={() => failure.error === "stale" ? refresh() : void move(failure.offset)}>
          {failure.error === "stale" ? t("refresh") : t("retry")}
        </button>
      </div>}
      {page.calls.length > 0 && (
        <>
          <div className="call-scroll" tabIndex={0} aria-label={t("detail")} role="region">
            <table aria-busy={pending}>
              <thead><tr>
                <th scope="col">{t("time")}</th>
                <th scope="col">{t("project")} / {t("agent")}</th>
                <th scope="col">{t("model")} / {t("source")}</th>
                <th scope="col">{t("account")}</th>
                <th scope="col">{t("total")}</th>
                {counters.map((key) => <th key={key} scope="col">{t(key)}</th>)}
              </tr></thead>
              <tbody>
                {page.calls.map((call, index) => (
                  <tr key={page.offset + index}>
                    <td><time dateTime={new Date(call.time).toISOString()}>{display.timestamp(call.time)}</time></td>
                    <td>
                      <button type="button" className="cell-link" onClick={() => change({ project: call.project ?? "unknown" })}>
                        {name("project", call.project, call.project_name)}
                      </button>
                      <button type="button" className="cell-link secondary" onClick={() => change({ agent: call.agent ?? "unknown" })}>
                        {name("agent", call.agent)}
                      </button>
                    </td>
                    <td>
                      <button type="button" className="cell-link" onClick={() => change({ model: call.model })}>
                        {name("model", call.model)}
                      </button>
                      <button type="button" className="cell-link secondary" onClick={() => change({ source: call.source })}>
                        {name("source", call.source)}
                      </button>
                    </td>
                    <td><button type="button" className="cell-link" onClick={() => change({ account: call.account })}>
                      {name("account", call.account)}
                    </button></td>
                    <td><strong>{number(call.tokens)}</strong>{!call.complete && <small>{t("incompleteCall")}</small>}</td>
                    {counters.map((key) => (
                      <td key={key} title={call[key] === null ? missing : undefined}>
                        {number(call[key])}
                        {key === "input" && call.cache_in_input && <small>{included}</small>}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          <div className="stat-row page-controls">
            <span role="status">{pending ? t("pageLoading") : t("pageCount", {
              start: number(page.offset + 1), end: number(page.offset + page.calls.length), n: number(report.current.calls),
            })}</span>
            <div className="action-line">
              <button type="button" disabled={pending || page.offset === 0} onClick={() => void move(Math.max(0, page.offset - pageSize))}>{t("prevPage")}</button>
              <button type="button" disabled={pending || !page.more} onClick={() => void move(page.offset + page.calls.length)}>{t("nextPage")}</button>
            </div>
          </div>
        </>
      )}
    </section>
  );
}
