import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { Account, ZcodeAttributionStatus, ZcodeBackfillPreview, ZcodeBackfillScope, ZcodeChannel } from "../types";
import { applyZcodeBackfill, previewZcodeBackfill, setZcodeBinding, undoZcodeBackfill } from "../ipc";

const CHANNELS = ["account:bigmodel-individual-coding-plan", "account:bigmodel-start-plan"] as const;

export function ZcodeAttribution({ accounts, status, refresh }: {
  accounts: Account[];
  status: ZcodeAttributionStatus;
  refresh: () => Promise<void>;
}) {
  const { t, i18n } = useTranslation();
  const [channel, setChannel] = useState<ZcodeChannel>(
    status.pending_channels?.[0] ?? status.selected_channel ?? CHANNELS[0],
  );
  const [account, setAccount] = useState("");
  const [editing, setEditing] = useState(false);
  const [backfilling, setBackfilling] = useState(false);
  const [historyAccount, setHistoryAccount] = useState("");
  const [date, setDate] = useState("");
  const [cutoff, setCutoff] = useState("");
  const [startTime, setStartTime] = useState("");
  const [endDate, setEndDate] = useState("");
  const [range, setRange] = useState<"today" | "week" | "month" | "custom">("today");
  const [workflow, setWorkflow] = useState<ZcodeBackfillScope["workflow"]>("all");
  const [preview, setPreview] = useState<{ scope: ZcodeBackfillScope; result: ZcodeBackfillPreview } | null>(null);
  const [undoConfirm, setUndoConfirm] = useState(false);
  const [message, setMessage] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const eligible = accounts.filter((entry) => entry.provider === "glm" && !entry.glm_team);
  const name = (id: string) => eligible.find((entry) => entry.id === id)?.name ?? id;
  const selected = eligible.some((entry) => entry.id === account);
  const canPreview = (range !== "custom" || date !== "") && eligible.some((entry) => entry.id === historyAccount);
  const binding = status?.bindings.find((entry) => entry.channel === channel);
  const format = new Intl.NumberFormat(i18n.language);
  const counts = (calls: number, tokens: number) => ({ calls: format.format(calls), tokens: format.format(tokens) });
  const dateTime = (ms: number) => new Date(ms).toLocaleString(i18n.language);
  const channelTitle = (id: ZcodeChannel) => t(id === CHANNELS[0] ? "zcode.codingPlan" : "zcode.startPlan");
  const errorKey = error === "zcode_preview_changed" ? "zcode.stale" :
    error === "zcode_invalid_scope" ? "zcode.invalid" : "zcode.unavailable";
  const change = (operation: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    setMessage(null);
    void operation().catch((reason: unknown) => setError(String(reason))).finally(() => setBusy(false));
  };

  const previewHistory = () => change(async () => {
    setPreview(null);
    const today = new Date();
    const localDate = (value: Date) => {
      const year = value.getFullYear();
      const month = String(value.getMonth() + 1).padStart(2, "0");
      const day = String(value.getDate()).padStart(2, "0");
      return `${year}-${month}-${day}`;
    };
    const start = new Date(today);
    start.setDate(today.getDate() - ({ today: 0, week: 6, month: 29, custom: 0 }[range]));
    const first = range === "custom" ? date : localDate(start);
    const last = range === "custom" ? endDate || date : localDate(today);
    const scope = {
      channel, account: historyAccount, workflow,
      from_ms: new Date(first + "T" + (startTime || "00:00:00")).getTime(),
      through_ms: new Date(last + "T" + (cutoff || "23:59:59.999")).getTime(),
    };
    if (!Number.isFinite(scope.from_ms) || !Number.isFinite(scope.through_ms) ||
      scope.from_ms > scope.through_ms) throw "zcode_invalid_scope";
    setPreview({ scope, result: await previewZcodeBackfill(scope) });
  });

  return (
    <section id="zcode-attribution" tabIndex={-1} className="zcode-attribution" aria-label={t("zcode.title")}>
      {error && <p role="alert" className="hint-err">{t(errorKey)}</p>}
      {message !== null && <p role="status" className="hint-muted">{t("zcode.updated", { calls: format.format(message) })}</p>}
          {(status.available || status.bindings.length > 0) && (
            <fieldset disabled={busy}>
              <label className="form-row">{t("zcode.channel")}
                <select className="input" value={channel} onChange={(event) => {
                  setChannel(event.target.value as ZcodeChannel);
                  setAccount("");
                  setEditing(false);
                  setBackfilling(false);
                  setPreview(null);
                }}>
                  {CHANNELS.map((id) => <option key={id} value={id}>{channelTitle(id)}</option>)}
                </select>
              </label>
              <p className="health-row-meta">{binding ? t(binding.active ? "zcode.bound" : "zcode.suspended", {
                account: name(binding.account), time: dateTime(binding.since_ms),
              }) : t("zcode.unbound")}</p>
              <div className="row-end">
                {(status.available || binding) && <button className="btn" type="button" aria-expanded={editing}
                  onClick={() => { setEditing(!editing); setAccount(binding?.account ?? ""); }}>
                  {t(binding ? "zcode.openChange" : "zcode.openBind")}
                </button>}
                {((status.available && eligible.length > 0) || status.undo) && <button className="btn" type="button"
                  aria-expanded={backfilling} onClick={() => {
                    setBackfilling(!backfilling);
                    setPreview(null);
                    setUndoConfirm(false);
                  }}>{t("zcode.backfill")}</button>}
              </div>
              {editing && status.available && (
                <label className="form-row">{t("zcode.newAccount")}
                  <select className="input" value={account} onChange={(event) => setAccount(event.target.value)}>
                    <option value="">{t("zcode.chooseAccount")}</option>
                    {eligible.map((entry) => <option key={entry.id} value={entry.id}>{entry.name}</option>)}
                  </select>
                </label>
              )}
              {editing && <div className="row-end">
                {status.available && <button className="btn" type="button" disabled={!selected || (binding?.active && binding.account === account)}
                  onClick={() => change(async () => {
                    await setZcodeBinding(channel, account);
                    setEditing(false);
                    await refresh();
                  })}>{t("zcode.bind")}</button>}
                {binding && <button className="btn" type="button" onClick={() => change(async () => {
                  await setZcodeBinding(channel, null);
                  setAccount("");
                  setEditing(false);
                  await refresh();
                })}>{t("zcode.unbind")}</button>}
              </div>}
            </fieldset>
          )}
          {backfilling && status.available && eligible.length > 0 && (
            <fieldset disabled={busy}>
              <legend>{t("zcode.backfill")}</legend>
              <label className="form-row">{t("zcode.historyAccount")}
                <select className="input" value={historyAccount} onChange={(event) => {
                  setHistoryAccount(event.target.value);
                  setPreview(null);
                }}>
                  <option value="">{t("zcode.chooseAccount")}</option>
                  {eligible.map((entry) => <option key={entry.id} value={entry.id}>{entry.name}</option>)}
                </select>
              </label>
              <label className="form-row">{t("zcode.range")}
                <select className="input" value={range} onChange={(event) => {
                  setRange(event.target.value as typeof range);
                  setStartTime("");
                  setCutoff("");
                  setPreview(null);
                }}>
                  {(["today", "week", "month", "custom"] as const).map((value) =>
                    <option key={value} value={value}>{t(`zcode.ranges.${value}`)}</option>)}
                </select>
              </label>
              {range === "custom" && <>
              <label className="form-row">{t("zcode.date")}
                <input className="input" type="date" value={date} onChange={(event) => { setDate(event.target.value); setPreview(null); }} />
              </label>
              <label className="form-row">{t("zcode.endDate")}
                <input className="input" type="date" min={date} value={endDate} onChange={(event) => {
                  setEndDate(event.target.value); setPreview(null);
                }} />
              </label>
              </>}
              <details>
              <summary>{t("zcode.advanced")}</summary>
              <label className="form-row">{t("zcode.startTime")}
                <input className="input" type="time" step="0.001" value={startTime} onChange={(event) => {
                  setStartTime(event.target.value); setPreview(null);
                }} />
              </label>
              <label className="form-row">{t("zcode.cutoff")}
                <input className="input" type="time" step="0.001" value={cutoff}
                  onChange={(event) => { setCutoff(event.target.value); setPreview(null); }} />
              </label>
              <label className="form-row">{t("zcode.workflowScope")}
                <select className="input" value={workflow} onChange={(event) => {
                  setWorkflow(event.target.value as ZcodeBackfillScope["workflow"]);
                  setPreview(null);
                }}>
                  <option value="all">{t("zcode.all")}</option>
                  <option value="workflow">{t("zcode.workflow")}</option>
                  <option value="ordinary">{t("zcode.ordinary")}</option>
                </select>
              </label>
              </details>
              <div className="row-end">
                <button className="btn" type="button" disabled={!canPreview} onClick={previewHistory}>{t("zcode.preview")}</button>
              </div>
              {preview && (
                <div className="zcode-preview" aria-live="polite">
                  <p>{t("zcode.previewResult", {
                    account: name(preview.scope.account), channel: channelTitle(preview.scope.channel),
                    ...counts(preview.result.calls, preview.result.tokens),
                    workflows: format.format(preview.result.workflow_calls),
                  })}</p>
                  <p>{t("zcode.rangePreview", {
                    from: dateTime(preview.scope.from_ms), through: dateTime(preview.scope.through_ms),
                  })}</p>
                  <p className="hint-muted">{t("zcode.excluded", { calls: format.format(preview.result.unmatched_calls) })}</p>
                  <div className="row-end">
                    <button className="btn" type="button" onClick={() => setPreview(null)}>{t("zcode.cancel")}</button>
                    <button className="btn" type="button" disabled={preview.result.calls === 0}
                      onClick={() => change(async () => {
                        const changed = await applyZcodeBackfill(preview.scope, preview.result.token);
                        setPreview(null);
                        setMessage(changed);
                        await refresh();
                      })}>{t("zcode.confirm")}</button>
                  </div>
                </div>
              )}
            </fieldset>
          )}
          {backfilling && status.undo && (
            <div className="row-end">
              {undoConfirm
                ? <>
                  <button className="btn" type="button" disabled={busy} onClick={() => setUndoConfirm(false)}>{t("zcode.cancel")}</button>
                  <button className="btn" type="button" disabled={busy} onClick={() => change(async () => {
                    if (!status.undo) return;
                    const changed = await undoZcodeBackfill(status.undo);
                    setUndoConfirm(false);
                    setMessage(changed);
                    await refresh();
                  })}>{t("zcode.confirmUndo")}</button>
                </>
                : <button className="btn" type="button" disabled={busy} onClick={() => setUndoConfirm(true)}>{t("zcode.undo")}</button>}
            </div>
          )}
    </section>
  );
}
