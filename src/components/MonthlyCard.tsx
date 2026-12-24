import { useTranslation } from "react-i18next";
import type { MonthlyInfo, QuotaEstimate } from "../types";
import { QuotaStatus } from "./QuotaStatus";
import { resetTimeText } from "./UsageCard";

interface MonthlyCardProps {
  /** 月度总量数据（百分比为"已用"语义，与 UsageCard 的"剩余"语义相反） */
  monthly: MonthlyInfo;
  now?: number;
  estimate?: QuotaEstimate;
  threshold: number;
  cached?: boolean;
}

/** 月度总量卡：大字号总已用百分比 + Kimi/Code 分段进度条 + 分项占比与重置倒计时 */
export function MonthlyCard({ monthly, now, estimate, threshold, cached }: MonthlyCardProps) {
  const { t } = useTranslation();
  // 防御性钳制：分段宽度不为负、合计不超过 100%，避免异常数据撑破进度条
  const total = Math.min(100, Math.max(0, monthly.total_pct));
  const kimi = Math.min(Math.max(0, monthly.kimi_pct), total);
  const code = Math.min(Math.max(0, monthly.code_pct), total - kimi);
  return (
    <div className={`pcard monthly-card${!cached && 100 - total < threshold ? " low" : ""}`}>
      <div className="usage-head">
        <span className="usage-title">{t("monthly.title")}{cached && ` · ${t("assistant.cached")}`}</span>
        <span className="usage-pct">{total.toFixed(1)}%<span className="usage-pct-label">{t("monthly.used")}</span></span>
      </div>
      <div className="progress monthly-progress">
        {monthly.breakdown_unavailable ? <div className="seg-code" style={{ width: `${total}%` }} /> : <>
          <div className="seg-kimi" style={{ width: `${kimi}%` }} />
          <div className="seg-code" style={{ width: `${code}%` }} />
        </>}
      </div>
      <div className="usage-foot">
        <span>
          {monthly.breakdown_unavailable ? t("overview.leftPct", { pct: (100-total).toFixed(1) })
            : `Kimi ${monthly.kimi_pct.toFixed(1)}% · Code ${monthly.code_pct.toFixed(1)}%`}
        </span>
        <span>{resetTimeText(monthly.reset_time, true)}</span>
      </div>
      {!cached && now !== undefined && <QuotaStatus now={now} estimate={estimate?.kind === "monthly" ? estimate : undefined} threshold={threshold} detail={{
        percent_remaining: 100 - total, used: total, remaining: 100 - total, limit: 100,
        reset_time: monthly.reset_time,
      }} />}
    </div>
  );
}
