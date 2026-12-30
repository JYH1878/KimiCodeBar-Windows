import { useState } from "react";
import { useTranslation } from "react-i18next";
import { openStatistics } from "../ipc";

/** A launch action only. The dashboard belongs to its own HTML entry. */
export function StatisticsButton({ compact = false }: { compact?: boolean }) {
  const { t } = useTranslation();
  const [pending, setPending] = useState(false);
  const [failed, setFailed] = useState(false);
  async function open() {
    if (pending) return;
    setPending(true);
    setFailed(false);
    try {
      await openStatistics();
    } catch {
      setFailed(true);
    } finally {
      setPending(false);
    }
  }

  return (
    <span className="statistics-launcher">
      <button type="button" className="btn" title={t("statisticsLink.open")}
        aria-label={t("statisticsLink.open")} disabled={pending} onClick={() => void open()}>
        <svg aria-hidden="true" viewBox="0 0 16 16" width="13" height="13" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
          <path d="M3 13V9M8 13V3M13 13V6" />
        </svg>
        {t(compact ? "statisticsLink.short" : "statisticsLink.open")}
      </button>
      {failed && <span role="alert" className="hint-err">{t("statisticsLink.failed")}</span>}
    </span>
  );
}
