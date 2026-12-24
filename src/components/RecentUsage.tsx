import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { getRecentUsage, onLocalUsageUpdated } from "../ipc";
import type { AccountPanel, RecentUsageRow, RecentUsageSnapshot } from "../types";
import { formatTokens, shortModelName } from "./LocalUsageCard";

const names: Record<string, string> = {
  kimi: "Kimi Code", claude: "Claude Code", codex: "Codex", opencode: "OpenCode", zcode: "ZCode",
};

function summarize(rows: RecentUsageRow[], key: "source" | "account" | "model") {
  const sums = new Map<string, { today: number; yesterday: number; week: number }>();
  for (const row of rows) {
    const label = row[key];
    const summary = sums.get(label) ?? { today: 0, yesterday: 0, week: 0 };
    summary.today += row.today;
    summary.yesterday += row.yesterday;
    summary.week += row.week;
    sums.set(label, summary);
  }
  return sums;
}

export function RecentUsage({ mode, accounts, day, onOpen }: {
  mode: "burn" | "tools"; accounts: AccountPanel[]; day: string; onOpen: (id: string) => void;
}) {
  const { t } = useTranslation();
  const [snapshot, setSnapshot] = useState<{ day: string; value: RecentUsageSnapshot }>();
  const [failedDay, setFailedDay] = useState<string>();
  const [expanded, setExpanded] = useState<string>();
  useEffect(() => {
    let current = true;
    let sequence = 0;
    const read = () => {
      const request = ++sequence;
      void getRecentUsage().then((result) => {
        if (!current || sequence !== request) return;
        setSnapshot({ day, value: result });
        setFailedDay(undefined);
      }, () => {
        if (current && sequence === request) setFailedDay(day);
      });
    };
    read();
    const unsubscribe = onLocalUsageUpdated(read);
    return () => { current = false; unsubscribe(); };
  }, [day]);

  if (failedDay === day) return <p role="alert">{t("overview.usageUnavailable")}</p>;
  if (snapshot?.day !== day) return <div className="muted-text" aria-busy="true" data-usage-loading>{t("panel.loading")}</div>;
  const { rows, measured } = snapshot.value;
  const amount = (tokens: number) => tokens === 0 && !measured ? "—" : formatTokens(tokens);
  if (rows.length === 0) return <p className="muted-text">{t(measured ? "overview.noUsage" : "overview.usageUnavailable")}</p>;

  const totals = summarize(rows, mode === "tools" ? "source" : "account");
  const keys = [...totals.keys()];
  const known = accounts.map(({ account }) => account.id);
  const accountName = (id: string) => accounts.find(({ account }) => account.id === id)?.account.name ??
    t(id === "unassigned" ? "usageHistory.unassigned" : "overview.unknownAccount");
  const accountOrder = (ids: string[]) =>
    [...known.filter((id) => ids.includes(id)), ...ids.filter((id) => id !== "unassigned" && !known.includes(id)),
      ...ids.filter((id) => id === "unassigned")];
  const ordered = mode === "tools" ? keys.sort((a, b) => totals.get(b)!.today - totals.get(a)!.today || a.localeCompare(b))
    : accountOrder(keys);
  const selected = rows.filter((row) => row.source === expanded);
  const models = summarize(selected, "model");
  const contributions = summarize(selected, "account");

  return <div className="recent-usage">
    <p className="recent-total">{t("overview.todayTotal", {
      tokens: amount(rows.reduce((sum, row) => sum + row.today, 0)),
    })}
    {!measured && <span className="local-usage-warning" role="img" tabIndex={0}
      aria-label={t("localUsage.partialHint")} title={t("localUsage.partialHint")}> ⓘ</span>}</p>
    {ordered.map((id) => {
      const value = totals.get(id)!;
      const open = expanded === id && mode === "tools";
      const label = mode === "tools" ? names[id] ?? id : accountName(id);
      const title = mode === "tools" || known.includes(id)
        ? <button type="button" className="ov-name recent-usage-title" aria-expanded={mode === "tools" ? open : undefined}
            onClick={() => mode === "tools" ? setExpanded(open ? undefined : id) : onOpen(id)}>{label}</button>
        : <strong className="ov-name">{label}</strong>;
      return <section className="ov-row recent-usage-card" key={id}>
        <div className="ov-row-head">
          {title}
          {mode === "tools" && <span aria-hidden="true" className={`chevron${open ? " open" : ""}`}>▸</span>}
        </div>
        <dl className="recent-columns">
          {(["today", "yesterday", "week"] as const).map((period) => <div key={period}>
            <dt>{t(`overview.period.${period}`)}</dt><dd>{amount(value[period])}</dd>
          </div>)}
        </dl>
        {open && <div className="recent-breakdown">
          <strong>{t("overview.modelsWeek")}</strong>
          <dl>{[...models].sort((a, b) => b[1].week - a[1].week).map(([model, count]) =>
            <div key={model}><dt>{shortModelName(model)}</dt><dd>{formatTokens(count.week)}</dd></div>)}</dl>
          <strong>{t("overview.accountsWeek")}</strong>
          <dl>{accountOrder([...contributions.keys()]).map((account) =>
            <div key={account}><dt>{accountName(account)}</dt><dd>{formatTokens(contributions.get(account)!.week)}</dd></div>)}</dl>
        </div>}
      </section>;
    })}
  </div>;
}
