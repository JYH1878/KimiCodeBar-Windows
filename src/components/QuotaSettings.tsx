import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { Account, QuotaEvent, QuotaNoticePolicy, QuotaPreferences } from "../types";

export function defaultQuotaPreferences(): QuotaPreferences {
  return { analysis: true, defaults: {}, quiet: null, accounts: {} };
}

const events: QuotaEvent[] = ["low", "reset", "recovered", "risk"];
const toTime = (minute: number) => `${String(Math.floor(minute / 60)).padStart(2, "0")}:${String(minute % 60).padStart(2, "0")}`;
const toMinutes = (time: string) => {
  const [hours, minutes] = time.split(":").map(Number);
  return hours * 60 + minutes;
};

export function QuotaSettings({ value, accounts, legacy, onChange }: {
  value: QuotaPreferences; accounts: Account[]; legacy: boolean; onChange: (value: QuotaPreferences) => void;
}) {
  const { t } = useTranslation();
  const [selected, setSelected] = useState("");
  const account = accounts.find(({ id }) => id === selected);
  const current = account ? value.accounts[account.id] ?? {} : value.defaults;
  const quiet = value.quiet;
  const setPolicy = (next: QuotaNoticePolicy) => {
    onChange(account ? { ...value, accounts: { ...value.accounts, [account.id]: next } } : { ...value, defaults: next });
  };
  return (
    <section className="quota-settings" aria-labelledby="quota-settings-heading">
      <h3 className="scard-title" id="quota-settings-heading">{t("assistant.settings")}</h3>
      <label className="form-row">
        {t("assistant.analysis")}
        <input type="checkbox" checked={value.analysis}
          onChange={(event) => onChange({ ...value, analysis: event.target.checked })} />
      </label>
      <p className="hint-muted">{t("assistant.analysisHelp")}</p>
      <label className="form-row">
        {t("assistant.policyFor")}
        <select className="input" value={account?.id ?? ""} onChange={(event) => setSelected(event.target.value)}>
          <option value="">{t("assistant.defaults")}</option>
          {accounts.map(({ id, name }) => <option key={id} value={id}>{name}</option>)}
        </select>
      </label>
      {events.map((event) => {
        const fallback = (event === "low" || event === "reset") && legacy && account?.provider !== "deepseek";
        const inherited = account ? value.defaults[event] ?? fallback : fallback;
        const option = current[event] == null ? "inherit" : current[event] ? "on" : "off";
        return (
          <label className="form-row" key={event}>
            {t(`assistant.event.${event}`)}
            <select className="input" value={option} onChange={(change) => {
              const setting = change.target.value;
              setPolicy({ ...current, [event]: setting === "inherit" ? null : setting === "on" });
            }}>
              <option value="inherit">{t(account ? "assistant.inherit" : "assistant.defaultSetting", { state: t(inherited ? "assistant.on" : "assistant.off") })}</option>
              <option value="on">{t("assistant.on")}</option>
              <option value="off">{t("assistant.off")}</option>
            </select>
          </label>
        );
      })}
      <label className="form-row">
        {t("assistant.quiet")}
        <input type="checkbox" checked={quiet !== null}
          onChange={(event) => onChange({ ...value, quiet: event.target.checked ? { start: 1320, end: 420 } : null })} />
      </label>
      {quiet && (
        <>
          {(["start", "end"] as const).map((edge) => (
            <label className="form-row" key={edge}>
              {t(`assistant.quiet_${edge}`)}
              <input type="time" className="input" value={toTime(quiet[edge])} onChange={(event) => {
                const time = event.target.value;
                if (time) onChange({ ...value, quiet: { ...quiet, [edge]: toMinutes(time) } });
              }} />
            </label>
          ))}
          <p className="hint-muted">{t("assistant.quietHelp")}</p>
        </>
      )}
    </section>
  );
}
