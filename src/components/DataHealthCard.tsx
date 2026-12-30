import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { UsageHistory } from "./UsageHistory";
import type { DataHealth, PanelState } from "../types";
import { openSettings } from "../ipc";
import {
  getDataHealth,
  onLocalUsageUpdated,
  onQuotaUpdated,
  onSettingsChanged,
  refreshNow,
} from "../ipc";
import {
  accountViews,
  localScanRows,
  overallView,
  relativeTime,
  scanStateText,
  unrecognizedBreakdown,
  unassignedView,
  type SourceRow,
  type Tone,
} from "../healthView";

const badge = (tone: Tone) => `health-badge tone-${tone}`;

/** 一行来源：名称 + 状态徽标，下面一行时间与备注。时间没有就不显示，不编 */
function SourceLine({ row }: { row: SourceRow }) {
  const meta = [row.timeText, row.note].filter((part) => part !== null && part !== "");
  return (
    <div className="health-row">
      <div className="health-row-head">
        <span className="health-source">{row.label}</span>
        <span className={badge(row.tone)}>{row.stateText}</span>
      </div>
      {meta.length > 0 && <p className="health-row-meta">{meta.join(" · ")}</p>}
    </div>
  );
}

/** 「数值 标签」小格：未归属 Token 用 */
function Figure({ label, value }: { label: string; value: string }) {
  return (
    <div className="health-figure">
      <span className="health-figure-value">{value}</span>
      <span className="health-figure-label">{label}</span>
    </div>
  );
}

/**
 * 「数据来源与健康状态」卡（设置页）：每个账号适用的来源、上次成功时间、数据还在不在
 * 刷新周期内；本地日志各来源的扫描状态，未归属 Token、未识别日志与统计时段。
 * 数据来自 get_data_health（汇总、脱敏来源标签、错误类别）；quota-updated /
 * local-usage-updated / settings-changed 任一到达即重拉。
 */
export function DataHealthCard({ open, onToggle, onZcode }: {
  open: boolean;
  onToggle: () => void;
  onZcode?: () => void;
}) {
  const { t, i18n } = useTranslation();
  const [historyOpen, setHistoryOpen] = useState(false);
  const [historyRevision, setHistoryRevision] = useState(0);
  const [health, setHealth] = useState<DataHealth | null>(null);
  const historyBytes = health?.history_bytes ?? null;
  const historyUnit = historyBytes !== null && historyBytes >= 1024 ** 3 ? ["GB", 3] as const
    : historyBytes !== null && historyBytes >= 1024 ** 2 ? ["MB", 2] as const : ["KB", 1] as const;
  const historySize = historyBytes === null ? t("usageHistory.unknown")
    : `${new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 1 }).format(historyBytes / 1024 ** historyUnit[1])} ${historyUnit[0]}`;
  const [error, setError] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  // 单调递增请求序号：只有最新一次 getDataHealth 允许写回状态；
  // 乱序返回的旧成功 / 旧失败、折叠或重开前的在途请求一律丢弃
  const requestSeq = useRef(0);
  const lifetime = useRef(0);
  const lastRevision = useRef(0);
  const load = useCallback(async () => {
    const seq = ++requestSeq.current;
    try {
      const next = await getDataHealth();
      if (seq !== requestSeq.current) return;
      setHealth(next);
      setError(null);
    } catch (e) {
      if (seq !== requestSeq.current) return;
      setError(String(e));
    }
  }, []);

  const receive = useCallback((panel: PanelState) => {
    const revision = panel.revision;
    if (revision === undefined) return load();
    if (revision <= lastRevision.current) return;
    lastRevision.current = revision;
    if (!panel.loading) return load();
    // A burst delivered in one turn can only display its newest progress.
    // A later turn must still update immediately, even during a slow refresh.
    const seq = requestSeq.current;
    queueMicrotask(() => {
      if (seq === requestSeq.current && revision === lastRevision.current) void load();
    });
  }, [load]);

  // 展开才拉取（健康快照要读凭证管理器）；折叠时退订并作废在途请求，不在后台空转
  useEffect(() => {
    if (!open) {
      setRefreshing(false);
      return;
    }
    void load();
    const unlistenQuota = onQuotaUpdated(receive);
    const unlistenScan = onLocalUsageUpdated(() => void load(), () => setHistoryRevision((previous) => previous + 1));
    const unlistenSettings = onSettingsChanged(() => void load());
    return () => {
      requestSeq.current += 1;
      lifetime.current += 1;
      unlistenQuota();
      unlistenScan();
      unlistenSettings();
    };
  }, [open, load, receive]);

  const doRefresh = useCallback(async () => {
    const current = lifetime.current;
    setRefreshing(true);
    try {
      // refresh_now 返回时远端结果已提交；本地补扫随后完成并广播 local-usage-updated
      const panel = await refreshNow();
      if (current === lifetime.current) await receive(panel);
    } catch (e) {
      if (current === lifetime.current) setError(String(e));
    } finally {
      if (current === lifetime.current) setRefreshing(false);
    }
  }, [receive]);

  const overall = health === null ? null : overallView(health, t);
  const now = health === null ? 0 : health.now;
  const local = health === null ? null : health.local;
  const zcode = health?.zcode;
  const format = new Intl.NumberFormat(i18n.language);
  const unassigned = local === null ? null : unassignedView(local.unassigned, t);
  // 进程内还没完成过扫描时只有账本累计可报，「本轮」数字不展示（0 不是实测值）
  const scanned = local !== null && local.state !== "never";
  const roundTotal = (round: number, total: number) =>
    scanned
      ? t("dataHealth.lineKinds.roundTotal", { round, total })
      : t("dataHealth.lineKinds.totalOnly", { total });
  const lastScan = local === null ? null : relativeTime(local.last_scan_at, now, t);

  return (
    <section className="scard health-card">
      <button type="button" className="collapse-head" onClick={onToggle} aria-expanded={open}>
        <span className="scard-title">{t("dataHealth.title")}</span>
        {overall !== null && <span className={badge(overall.tone)}>{overall.text}</span>}
        <span className={`chevron${open ? " open" : ""}`}>▸</span>
      </button>
      {open && (
        <>
          <p className="hint-muted">{t("dataHealth.hint")}</p>
          <div className="row-end">
            {refreshing && <span className="hint-muted">{t("dataHealth.refreshing")}</span>}
            <button
              type="button"
              className="btn"
              onClick={() => void doRefresh()}
              disabled={refreshing}
            >
              {t("dataHealth.refresh")}
            </button>
          </div>
          {error !== null && <p className="hint-err">{t("dataHealth.loadError", { error })}</p>}
          {zcode && (zcode.available || zcode.bindings.length > 0 ||
            zcode.assigned_calls > 0 || zcode.unassigned_calls > 0) && (
              <div>
                <button type="button" className="btn" onClick={onZcode ?? (() => void openSettings("zcode-attribution"))}>
                  {t("zcode.title")}
                </button>
                <p className="health-row-meta"><span>{t("zcode.assigned", {
                  calls: format.format(zcode.assigned_calls), tokens: format.format(zcode.assigned_tokens),
                })}</span>{" · "}<span>{t("zcode.unassigned", {
                  calls: format.format(zcode.unassigned_calls), tokens: format.format(zcode.unassigned_tokens),
                })}</span></p>
                {zcode.unassigned_calls > 0 && <p className="hint-muted">{t("zcode.reason")}</p>}
                {!zcode.available && <p className="hint-muted">{t("zcode.sourceMissing")}</p>}
                <p className="hint-muted">{t("zcode.bindingHint")}</p>
              </div>
            )}
          {health === null ? (
            !refreshing && error === null && <p className="hint-muted">{t("settings.loading")}</p>
          ) : (
            <>
              {/* 远端来源：逐账号列出适用的来源与各自状态 */}
              <h3 className="health-subhead">{t("dataHealth.remoteTitle")}</h3>
              {health.accounts.length === 0 && (
                <p className="hint-muted">{t("dataHealth.noAccounts")}</p>
              )}
              {accountViews(health.accounts, t, now).map((account) => (
                <div key={account.key} className="health-account">
                  <div className="health-account-head">
                    <span className="health-account-name">{account.name}</span>
                    <span className="health-provider">{account.providerText}</span>
                    {account.partial && (
                      <span className={badge("warn")}>{t("dataHealth.partialAccount")}</span>
                    )}
                  </div>
                  <div className="health-caps">
                    {t("dataHealth.caps", { caps: account.capsText })}
                  </div>
                  <div className="health-rows">
                    {account.rows.map((row) => (
                      <SourceLine key={row.key} row={row} />
                    ))}
                  </div>
                </div>
              ))}

              {/* 本地日志：整轮状态 + 各来源 */}
              {local !== null && (
                <>
                  <h3 className="health-subhead">
                    {t("dataHealth.localTitle")}
                    <span
                      className={badge(
                        local.state === "partial" ? "err" : local.state === "never" ? "muted" : "ok",
                      )}
                    >
                      {scanStateText(local, t)}
                    </span>
                  </h3>
                  <p className="hint-muted">
                    {lastScan === null
                      ? t("dataHealth.local.neverScanned")
                      : t("dataHealth.local.lastScan", { time: lastScan })}
                    {local.first_scan_at !== null && (
                      <>
                        {" · "}
                        {t("dataHealth.local.since", {
                          time: relativeTime(local.first_scan_at, now, t),
                        })}
                      </>
                    )}
                  </p>
                  {local.state === "partial" && (
                    <p className="hint-err">{t(local.unassigned.ambiguous_pairing ? "localUsage.pairingHint" : "dataHealth.local.partialNote")}</p>
                  )}
                  {local.sources.length > 0 && (
                    <div className="health-rows">
                      {localScanRows(local, t, now).map((row) => (
                        <SourceLine key={row.key} row={row} />
                      ))}
                    </div>
                  )}

                  <div className="health-block">
                    <div className="health-row-head">
                      <span>{t("usageHistory.size")} · {historySize}</span>
                      <button className="btn" type="button" aria-expanded={historyOpen} onClick={() => setHistoryOpen((value) => !value)}>
                        {t("usageHistory.title")}
                      </button>
                    </div>
                    <p className="hint-muted">{t("usageHistory.sizeHint")}</p>
                  </div>
                  {historyOpen && <UsageHistory
                    key={JSON.stringify([historyRevision, health.accounts.map((entry) => entry.account_id)])}
                    accounts={health.accounts.map((entry) => ({ id: entry.account_id, name: entry.account_name }))} />}

                  {/* 未归属 Token：解析成功但对不上任何账号的记录 */}
                  {unassigned !== null && (
                    <div className="health-block">
                      <div className="health-block-title">{t("dataHealth.unassigned.title")}</div>
                      <div className="health-figures">
                        <Figure
                          label={t("dataHealth.unassigned.today")}
                          value={unassigned.todayText}
                        />
                        <Figure
                          label={t("dataHealth.unassigned.week")}
                          value={unassigned.weekText}
                        />
                        <Figure
                          label={t("dataHealth.unassigned.retained")}
                          value={unassigned.retainedText}
                        />
                        <Figure
                          label={t("dataHealth.unassigned.eventsLabel")}
                          value={unassigned.eventsText}
                        />
                      </div>
                      <p className="hint-muted">
                        {unassigned.periodText ?? t("dataHealth.unassigned.empty")}
                        {!unassigned.trusted && !local.unassigned.ambiguous_pairing && ` ${t("dataHealth.unassigned.untrusted")}`}
                      </p>
                      <p className="hint-muted">{t("dataHealth.unassigned.hint")}</p>
                    </div>
                  )}

                  {/* 日志行分类：把「与消耗无关的行」「写入中的残行」「归不到账号的记录」分开说 */}
                  <div className="health-block">
                    <div className="health-block-title">{t("dataHealth.lineKinds.title")}</div>
                    <dl className="health-kinds">
                      <dt>{t("dataHealth.lineKinds.usage")}</dt>
                      <dd>{roundTotal(local.lines.usage, local.lines_total.usage)}</dd>
                      <dt>{t("dataHealth.lineKinds.nonUsage")}</dt>
                      <dd>{roundTotal(local.lines.non_usage, local.lines_total.non_usage)}</dd>
                      <dt>{t("dataHealth.lineKinds.unassignedEvents")}</dt>
                      <dd>
                        {scanned
                          ? t("dataHealth.lineKinds.roundOnly", {
                              round: local.sources.reduce(
                                (sum, source) => sum + source.unassigned_events,
                                0,
                              ),
                            })
                          : t("dataHealth.lineKinds.seeUnassigned")}
                      </dd>
                      <dt>{t("dataHealth.lineKinds.partialTails")}</dt>
                      <dd>
                        {scanned
                          ? t("dataHealth.lineKinds.roundOnly", {
                              round: local.sources.reduce(
                                (sum, source) => sum + source.partial_tails,
                                0,
                              ),
                            })
                          : t("dataHealth.lineKinds.afterScan")}
                      </dd>
                      <dt>{t("dataHealth.lineKinds.duplicates")}</dt>
                      <dd>
                        {roundTotal(local.lines.duplicates, local.lines_total.duplicates)}
                      </dd>
                      <dt>{t("dataHealth.lineKinds.unrecognized")}</dt>
                      <dd>
                        {roundTotal(
                          local.lines.unrecognized,
                          local.lines_total.unrecognized,
                        )}
                      </dd>
                    </dl>
                    <p className="hint-muted">
                      {unrecognizedBreakdown(local.unrecognized_total, t) ??
                        t("dataHealth.unrecognized.none")}
                    </p>
                    <p className="hint-muted">{t("dataHealth.lineKinds.hint")}</p>
                  </div>
                </>
              )}
            </>
          )}
        </>
      )}
    </section>
  );
}
