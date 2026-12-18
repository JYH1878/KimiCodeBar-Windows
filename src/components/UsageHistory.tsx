import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { queryUsageHistory } from "../ipc";
import type { UsageHistoryPage, UsageHistorySession, UsageHistorySource } from "../types";

const SOURCES: Record<UsageHistorySource, string> = {
  kimi: "Kimi Code",
  claude: "Claude Code",
  codex: "Codex",
  opencode: "OpenCode",
  zcode: "ZCode",
};

const PAGE_SIZE = 30;

export function UsageHistory({ accounts }: { accounts: { id: string; name: string }[] }) {
  const { t, i18n } = useTranslation();
  const [account, setAccount] = useState("");
  const [source, setSource] = useState<UsageHistorySource | "">("");
  const [from, setFrom] = useState("");
  const [to, setTo] = useState("");
  const [selected, setSelected] = useState<UsageHistorySession | null>(null);
  const [related, setRelated] = useState<{ session?: string; workflow?: string } | null>(null);
  const [offset, setOffset] = useState(0);
  const [page, setPage] = useState<UsageHistoryPage | null>(null);
  const [error, setError] = useState(false);
  const numbers = new Intl.NumberFormat(i18n.language);
  const dates = new Intl.DateTimeFormat(i18n.language, { dateStyle: "short", timeStyle: "short" });
  const invalidDates = from !== "" && to !== "" && from > to;

  useEffect(() => {
    if (invalidDates) return;
    let current = true;
    void queryUsageHistory({
      account: selected?.account ?? (account || undefined),
      source: selected?.source ?? (source || undefined),
      from: from || undefined,
      to: to || undefined,
      session: selected === null ? undefined : (selected.session ?? ""),
      related_session: selected === null ? related?.session : undefined,
      workflow: selected === null ? related?.workflow : undefined,
      offset,
    }).then(
      (next) => { if (current) setPage(next); },
      () => { if (current) setError(true); },
    );
    return () => { current = false; };
  }, [account, source, from, to, selected, related, offset, invalidDates]);

  function move(nextOffset: number, nextSession = selected) {
    setPage(null);
    setError(false);
    setOffset(nextOffset);
    setSelected(nextSession);
  }

  function showRelated(target: { session?: string; workflow?: string }) {
    if (selected === null) return;
    setAccount(selected.account);
    setSource(selected.source);
    setFrom("");
    setTo("");
    setRelated(target);
    move(0, null);
  }

  function accountName(id: string) {
    return accounts.find((entry) => entry.id === id)?.name ?? t("usageHistory.unassigned");
  }

  const unknown = t("usageHistory.unknown");
  const sessionName = (id: string | null) => id?.slice(0, 10) ?? unknown;
  const amount = (n: number | null) => n === null ? unknown : numbers.format(n);
  const empty = page !== null && page.sessions.length === 0 && page.calls.length === 0;

  return (
    <div className="health-block usage-history">
      {selected === null && related !== null && (
        <button className="btn" type="button" onClick={() => { setRelated(null); move(0); }}>
          {t("usageHistory.clearRelated")}
        </button>
      )}
      {selected === null ? (
        <div className="usage-history-filters">
          <label>{t("usageHistory.account")}
            <select value={account} onChange={(event) => {
              setAccount(event.target.value);
              move(0);
            }}>
              <option value="">{t("usageHistory.all")}</option>
              <option value="unassigned">{t("usageHistory.unassigned")}</option>
              {accounts.map((entry) => <option key={entry.id} value={entry.id}>{entry.name}</option>)}
            </select>
          </label>
          <label>{t("usageHistory.source")}
            <select value={source} onChange={(event) => {
              setSource(event.target.value as UsageHistorySource | "");
              move(0);
            }}>
              <option value="">{t("usageHistory.all")}</option>
              {Object.entries(SOURCES).map(([id, name]) => <option key={id} value={id}>{name}</option>)}
            </select>
          </label>
          <label>{t("usageHistory.from")}
            <input type="date" value={from} onChange={(event) => {
              setFrom(event.target.value);
              move(0);
            }} />
          </label>
          <label>{t("usageHistory.to")}
            <input type="date" value={to} onChange={(event) => {
              setTo(event.target.value);
              move(0);
            }} />
          </label>
        </div>
      ) : (
        <>
          <button className="btn" type="button" onClick={() => move(0, null)}>{t("usageHistory.back")}</button>
          <h4>{SOURCES[selected.source]} · {sessionName(selected.session)} · {accountName(selected.account)}</h4>
          <p>{t("usageHistory.own")} · {amount(selected.tokens)}</p>
          {selected.parent !== null && (
            <button className="btn" type="button" onClick={() => showRelated({ session: selected.parent ?? undefined })}>
              {t("usageHistory.parent")} · {sessionName(selected.parent)}
            </button>
          )}
          {selected.workflow !== null && (
            <button className="btn" type="button" onClick={() => showRelated({ workflow: selected.workflow ?? undefined })}>
              {t("usageHistory.workflow")}
            </button>
          )}
        </>
      )}
      {invalidDates ? <p className="hint-err">{t("usageHistory.invalidDates")}</p>
        : error ? <p role="alert" className="hint-err">{t("usageHistory.error")}</p>
        : page === null ? <p role="status" className="hint-muted">{t("settings.loading")}</p>
        : empty ? <p className="hint-muted">{t("usageHistory.empty")}</p>
        : (
          <div className="health-rows">
            {page.sessions.map((row) => (
              <button
                className="health-row usage-history-session"
                type="button"
                key={JSON.stringify([row.account, row.source, row.session])}
                onClick={() => move(0, row)}
              >
                <span className="health-row-head">
                  <strong>{SOURCES[row.source]} · {sessionName(row.session)}</strong>
                  <span>{amount(row.tokens)}</span>
                </span>
                <span className="health-row-meta">
                  {dates.format(row.latest)} · {accountName(row.account)}
                  {row.parent !== null && ` · ${t("usageHistory.child")}`}
                  {row.workflow !== null && ` · ${t("usageHistory.workflow")}`}
                </span>
              </button>
            ))}
            {page.calls.map((call, index) => (
              <div className="health-row" key={offset + index}>
                <div className="health-row-head">
                  <strong className="usage-history-model">{call.model === "unknown" ? unknown : call.model}</strong>
                  <span>{amount(call.tokens)}</span>
                </div>
                <p className="health-row-meta">
                  {dates.format(call.time)} · {t("usageHistory.input")} {amount(call.input)} · {t("usageHistory.output")} {amount(call.output)} · {t("usageHistory.cache")} {amount(call.cache)}
                </p>
              </div>
            ))}
          </div>
        )}
      {(offset > 0 || page?.more) && (
        <div className="row-end usage-history-nav">
          <button className="btn" type="button" disabled={offset === 0} onClick={() => move(offset - PAGE_SIZE)}>
            {t("usageHistory.previous")}
          </button>
          <button className="btn" type="button" disabled={!page?.more} onClick={() => move(offset + PAGE_SIZE)}>
            {t("usageHistory.next")}
          </button>
        </div>
      )}
    </div>
  );
}
