import { useTranslation } from "react-i18next";
import type { DeepSeekBalance } from "../types";

export function isCnyCurrency(currency: string): boolean {
  const code = currency.trim().toUpperCase();
  return code === "CNY" || code === "RMB";
}

/** 与 Rust valid_cny_amount 一致：旧缓存只保留可辨认的非零人民币金额。 */
export function validCnyAmount(balance: DeepSeekBalance): number | null {
  const reported = balance.total_balance_reported ?? balance.total_balance !== 0;
  return isCnyCurrency(balance.currency) && reported && Number.isFinite(balance.total_balance)
    ? balance.total_balance : null;
}

/** 人民币金额格式化；外币、非有限数值一律不展示为金额。 */
export function formatMoney(currency: string, amount: number): string | null {
  return isCnyCurrency(currency) && Number.isFinite(amount) ? `¥${amount.toFixed(2)}` : null;
}

/** epoch 秒 → 本地时间 HH:mm:ss（与 panel.tsx 底栏一致） */
function formatTime(epochSec: number): string {
  const d = new Date(epochSec * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

interface DeepSeekBalanceCardProps {
  balance: DeepSeekBalance;
  /** 上次成功刷新时间（epoch 秒）；null 表示暂无 */
  fetchedAt: number | null;
  /** 低余额（低于阈值或不可用）：金额标红 */
  low: boolean;
}

/** DeepSeek 账号的余额卡：总余额 + 赠金/充值分项 + 币种 + 状态 + 更新时间（GOAL 拍板只此一张卡） */
export function DeepSeekBalanceCard({ balance, fetchedAt, low }: DeepSeekBalanceCardProps) {
  const { t } = useTranslation();
  const amount = validCnyAmount(balance);
  const unknown = t("deepseek.cnyUnknown");
  const detailAmount = (value: number) => amount === null ? unknown : formatMoney("CNY", value) ?? unknown;
  return (
    <div className={`pcard balance-card${low ? " low" : ""}`}>
      <div className="usage-head">
        <span className="usage-title">{t("deepseek.title")}</span>
        <span className={`usage-pct${low ? " low-text" : ""}${amount === null ? " balance-cny-unknown" : ""}`}>
          {amount === null ? unknown : formatMoney("CNY", amount)}
        </span>
      </div>
      <div className="balance-rows">
        <div className="balance-row">
          <span>{t("deepseek.granted")}</span>
          <span>{detailAmount(balance.granted_balance)}</span>
        </div>
        <div className="balance-row">
          <span>{t("deepseek.toppedUp")}</span>
          <span>{detailAmount(balance.topped_up_balance)}</span>
        </div>
        <div className="balance-row">
          <span>{t("deepseek.currency")}</span>
          <span>{isCnyCurrency(balance.currency) ? "CNY" : unknown}</span>
        </div>
        <div className="balance-row">
          <span>{t("deepseek.status")}</span>
          <span>{balance.availability_reported !== true ? t("deepseek.statusUnknown") : balance.is_available ? t("deepseek.statusOk") : t("deepseek.statusUnavailable")}</span>
        </div>
        <div className="balance-row">
          <span>{t("deepseek.updatedAt")}</span>
          <span>{fetchedAt !== null ? formatTime(fetchedAt) : t("panel.noData")}</span>
        </div>
      </div>
    </div>
  );
}
