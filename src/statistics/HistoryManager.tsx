import { useEffect, useState } from "react";
import { applyStatisticsCleanup, getStatisticsPolicy, previewStatisticsCleanup, setStatisticsPolicy } from "../ipc";
import type { Account, RetentionDays, StatisticsCleanupPreview, StatisticsCleanupScope, StatisticsPolicy } from "../types";
import type { Display } from "./display";

interface Props {
  display: Display;
  accounts: Account[];
  onClose: () => void;
  onApplied: () => void;
  onBusy: (pending: boolean) => void;
}

export function HistoryManager({ display, accounts, onClose, onApplied, onBusy }: Props) {
  const { t, number, name, problem } = display;
  const [policy, setPolicy] = useState<StatisticsPolicy | null>(null);
  const [days, setDays] = useState<RetentionDays>(null);
  const [revision, setRevision] = useState(0);
  const [account, setAccount] = useState("");
  const [from, setFrom] = useState("");
  const [through, setThrough] = useState("");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [done, setDone] = useState<"saved" | number | null>(null);
  const [preview, setPreview] = useState<{ scope: StatisticsCleanupScope; result: StatisticsCleanupPreview } | null>(null);
  const [acknowledged, setAcknowledged] = useState(false);

  useEffect(() => {
    let active = true;
    void getStatisticsPolicy().then((data) => {
      if (!active) return;
      setPolicy(data);
      setDays(data.days);
    }, (e) => { if (active) setError(e ?? "error"); });
    return () => { active = false; };
  }, [revision]);

  function reset() {
    setAcknowledged(false);
    setPreview(null);
    setDone(null);
    setError(null);
  }
  async function perform(action: () => Promise<void>) {
    if (pending) return;
    setPending(true);
    onBusy(true);
    setDone(null);
    setError(null);
    try {
      await action();
    } catch (e) {
      reset();
      setError(e ?? "error");
      if (e === "cache_failed") onApplied();
    } finally {
      setPending(false);
      onBusy(false);
    }
  }

  const invalid = !!through && ((!!from && from > through) || (!!policy && through > policy.today));
  const scope: StatisticsCleanupScope = {
    account: account === "*" ? null : account, all_accounts: account === "*", from: from || null, through,
  };
  return (
    <section className="stat-card history-manager" aria-labelledby="history-title">
      <div className="stat-row">
        <h2 id="history-title">{t("manage")}</h2>
        <button type="button" disabled={pending} onClick={onClose}>{t("close")}</button>
      </div>
      <p>{t("safety")}</p>
      {!policy && !error && <p role="status">{t("loading")}</p>}
      {policy && (
        <div className="manage-columns">
          <fieldset disabled={pending || !!preview}>
            <legend>{t("retention")}</legend>
            <p>{t("globalScope")}</p>
            <div className="action-line">
              <select aria-label={t("retention")} value={days ?? ""} onChange={(event) => {
                reset();
                setDays(event.target.value === "" ? null : Number(event.target.value) as RetentionDays);
              }}>
                <option value="">{t("permanent")}</option>
                {[30, 90, 180, 365].map((n) => <option key={n} value={n}>{t("keepDays", { n })}</option>)}
              </select>
              <button type="button" className="primary" disabled={policy.days === days}
                onClick={() => void perform(async () => {
                  const saved = await setStatisticsPolicy(days);
                  setPolicy(saved);
                  setDays(saved.days);
                  setDone("saved");
                })}>{days === null ? t("disable") : t("enable")}</button>
            </div>
          </fieldset>
          <fieldset disabled={pending}>
            <legend>{t("manual")}</legend>
            <p>{t("manualHint")}</p>
            <div className="cleanup-filters">
              <label>{t("account")}
                <select value={account} onChange={(e) => { reset(); setAccount(e.target.value); }}>
                  <option value="" disabled>{t("selectOwner")}</option>
                  {accounts.map((a) => <option key={a.id} value={a.id}>{name("account", a.id)}</option>)}
                  <option value="unassigned">{t("unassigned")}</option>
                  <option value="*">{t("allOwners")}</option>
                </select>
              </label>
              <label>{t("from")}
                <input type="date" value={from} max={through || policy.today} onChange={(e) => { reset(); setFrom(e.target.value); }} />
              </label>
              <label>{t("through")}
                <input type="date" value={through} required max={policy.today} min={from || undefined}
                  onChange={(e) => { reset(); setThrough(e.target.value); }} />
              </label>
            </div>
            {invalid && <p role="alert">{t("invalid")}</p>}
            {!preview ? (
              <button type="button" disabled={!account || !through || invalid} onClick={() => void perform(async () => {
                setPreview({ scope, result: await previewStatisticsCleanup(scope) });
              })}>{t("preview")}</button>
            ) : (
              <div className="cleanup-check" role="group" aria-label={t("previewTitle")}>
                <strong>{preview.scope.all_accounts ? t("allOwners") : name("account", preview.scope.account)}
                  {" · "}{preview.scope.from || t("earliest")} – {preview.scope.through}</strong>
                {preview.result.calls > 0 ? (
                  <>
                    <p>{t("affected", { accounts: number(preview.result.accounts), n: number(preview.result.calls), tokens: number(preview.result.tokens) })}</p>
                    <label className="confirm-check"><input type="checkbox" checked={acknowledged}
                      onChange={(event) => setAcknowledged(event.target.checked)} />{t("irreversible")}</label>
                  </>
                ) : <p>{t("noMatch")}</p>}
                <div className="action-line">
                  <button type="button" onClick={reset}>{t("cancel")}</button>
                  {preview.result.calls > 0 && (
                    <button type="button" className="danger" disabled={!acknowledged}
                      onClick={() => void perform(async () => {
                        const removed = await applyStatisticsCleanup(preview.scope, preview.result.token);
                        reset();
                        setDone(removed);
                        onApplied();
                      })}>{t("confirm")}</button>
                  )}
                </div>
              </div>
            )}
          </fieldset>
        </div>
      )}
      {pending && <p role="status">{t("busy")}</p>}
      {done !== null && <p role="status">{done === "saved" ? t("saved") : t("removed", { n: number(done) })}</p>}
      {error !== null && (
        <div role="alert">{error === "stale" ? t("staleCleanup") : problem(error)}
          {!policy && <button type="button" onClick={() => { reset(); setRevision((n) => n + 1); }}>{t("retry")}</button>}
        </div>
      )}
    </section>
  );
}
