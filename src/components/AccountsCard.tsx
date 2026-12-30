import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { Account, AccountProvider, CredentialStatus, LoginMethod, ZcodeAttributionStatus, ZcodeChannel } from "../types";
import {
  acknowledgeZcodeNotices,
  addAccount,
  deleteAccount,
  getCredentialStatus,
  getZcodeStatus,
  onLocalUsageUpdated,
  onSettingsChanged,
  listAccounts,
  moveAccount,
  renameAccount,
  setAccountLoginMethod,
  setApiKey,
  setWebToken,
  setZcodeBinding,
} from "../ipc";
import { ApiKeySection } from "./ApiKeySection";
import { DeviceLoginSection } from "./DeviceLoginSection";
import { ZcodeAttribution } from "./ZcodeAttribution";
import { WebTokenSection } from "./WebTokenSection";

type PendingLink = { channel: ZcodeChannel; account: Account };

interface AccountsCardProps {
  /** 折叠态（首装无账号时父组件强制展开引导） */
  open: boolean;
  onToggle: () => void;
  /** 定位信号：递增表示收到 settings-navigate("account-add")，
   *  卡片滚动到添加表单并聚焦名称输入框 */
  addFocusTick: number;
  zcodeFocusTick?: number;
  initialAccounts?: Account[];
  onAccountsChanged?: (accounts: Account[]) => void;
}

/** 设置页「账号」管理卡：账号列表（改名/排序/二次确认删除）+ 添加表单 +
 *  按账号的凭证配置区（登录方式 / API Key / OAuth / 网页 token 全部从全局迁入本卡） */
export function AccountsCard({ open, onToggle, addFocusTick, zcodeFocusTick = 0,
  initialAccounts, onAccountsChanged }: AccountsCardProps) {
  const { t } = useTranslation();
  const [accounts, setAccounts] = useState<Account[]>(initialAccounts ?? []);
  const reads = useRef({ initial: initialAccounts, revision: 0 });
  const [zcode, setZcode] = useState<ZcodeAttributionStatus>();
  const [zcodeOpen, setZcodeOpen] = useState(false);
  const zcodeFocusDone = useRef(0);
  const reloadZcode = useCallback(async () => {
    try { setZcode(await getZcodeStatus()); } catch { setZcode(undefined); }
  }, []);
  useEffect(() => {
    void reloadZcode();
    return onLocalUsageUpdated(() => void reloadZcode());
  }, [reloadZcode]);
  useEffect(() => {
    if (zcodeFocusTick !== zcodeFocusDone.current) setZcodeOpen(true);
  }, [zcodeFocusTick]);
  useEffect(() => {
    if (!open || !zcodeOpen || !zcode || zcodeFocusTick === zcodeFocusDone.current) return;
    const section = document.getElementById("zcode-attribution");
    section?.scrollIntoView({ block: "start" });
    section?.focus({ preventScroll: true });
    zcodeFocusDone.current = zcodeFocusTick;
  }, [open, zcodeOpen, zcode, zcodeFocusTick]);
  // 各账号的凭证状态徽标（按账号 id 索引）
  const [statusMap, setStatusMap] = useState<Record<string, CredentialStatus>>({});
  // 展开凭证配置区的账号 id；null = 全部收起
  const [expandedId, setExpandedId] = useState<string | null>(null);
  // 改名进行中的账号 id 与输入值
  const [renaming, setRenaming] = useState<{ id: string; value: string } | null>(null);
  // 二次确认删除：第一次点删除记下 id，行内出现确认/取消
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const [rowError, setRowError] = useState<string | null>(null);

  // ---- 添加表单 ----
  const [newName, setNewName] = useState("");
  const [newProvider, setNewProvider] = useState<AccountProvider>("kimi");
  const [newMethod, setNewMethod] = useState<LoginMethod>("api_key");
  const [newKey, setNewKey] = useState("");
  const [newWebToken, setNewWebToken] = useState("");
  const [linkZcode, setLinkZcode] = useState(false);
  const [linkPlan, setLinkPlan] = useState<ZcodeChannel | "">("");
  const [failedLink, setFailedLink] = useState<(PendingLink & { conflict: boolean }) | null>(null);
  const [creating, setCreating] = useState(false);
  const [addError, setAddError] = useState<string | null>(null);
  const [addOk, setAddOk] = useState<string | null>(null);
  // 新建 OAuth 账号后自动发起设备码授权（绑定新账号；一次性）
  const [autoStartOAuthFor, setAutoStartOAuthFor] = useState<string | null>(null);

  const addFormRef = useRef<HTMLDivElement>(null);
  const nameInputRef = useRef<HTMLInputElement>(null);

  /** Reuse the settings page's first list. Later edits refresh the card and
   * both settings selectors from the same snapshot, including an empty list. */
  const reload = useCallback(async (initial?: Account[]) => {
    const revision = ++reads.current.revision;
    try {
      const list = initial ?? await listAccounts();
      if (revision !== reads.current.revision) return;
      if (!initial) {
        setAccounts(list);
        onAccountsChanged?.(list);
      }
      const entries = await Promise.all(
        list.map(async (a) => {
          try {
            return [a.id, await getCredentialStatus(a.id)] as const;
          } catch {
            return null;
          }
        }),
      );
      if (revision !== reads.current.revision) return;
      const map: Record<string, CredentialStatus> = {};
      for (const e of entries) if (e !== null) map[e[0]] = e[1];
      setStatusMap(map);
    } catch {
      // 列表拉取失败不打断设置页，下次操作时再试
    }
  }, [onAccountsChanged]);

  /** 单账号凭证状态重拉（该账号凭证变更后调用） */
  const reloadStatus = useCallback(async (accountId: string) => {
    try {
      const status = await getCredentialStatus(accountId);
      setStatusMap((m) => ({ ...m, [accountId]: status }));
    } catch {
      // 失败不打断，下次操作时再试
    }
  }, []);

  useEffect(() => {
    const batch = reads.current;
    void reload(batch.initial);
    batch.initial = undefined;
    const stop = onSettingsChanged(() => void reload());
    return () => {
      batch.revision++;
      stop?.();
    };
  }, [reload]);

  // 面板「+」定位到添加表单：滚动 + 聚焦名称输入
  useEffect(() => {
    if (addFocusTick === 0) return;
    addFormRef.current?.scrollIntoView({ behavior: "smooth", block: "start" });
    nameInputRef.current?.focus();
  }, [addFocusTick]);

  /** 改名提交（失焦/回车）：空名后端报错原样展示 */
  const commitRename = async () => {
    if (renaming === null) return;
    const { id, value } = renaming;
    setRenaming(null);
    setRowError(null);
    try {
      await renameAccount(id, value);
      await reload();
    } catch (e) {
      setRowError(String(e));
    }
  };

  const move = async (id: string, direction: number) => {
    setRowError(null);
    try {
      await moveAccount(id, direction);
      await reload();
    } catch (e) {
      setRowError(String(e));
    }
  };

  /** 二次确认的第二步：真正删除（该账号凭证/缓存/历史由后端一并清除） */
  const confirmDelete = async (id: string) => {
    setDeletingId(null);
    setRowError(null);
    try {
      await deleteAccount(id);
      if (expandedId === id) setExpandedId(null);
      await reload();
    } catch (e) {
      setRowError(String(e));
    }
  };

  /** 切换某账号的登录方式（立即持久化，该账号下次刷新生效） */
  const switchMethod = async (id: string, method: LoginMethod) => {
    setRowError(null);
    try {
      await setAccountLoginMethod(id, method);
      await reload();
    } catch (e) {
      setRowError(String(e));
    }
  };

  const linkNewAccount = async ({ channel, account }: PendingLink) => {
    try {
      await setZcodeBinding(channel, account.id, true);
      setFailedLink(null);
      setAddOk(t("zcode.linkedNew", { name: account.name }));
    } catch (error) {
      setFailedLink({ channel, account, conflict: String(error) === "zcode_binding_conflict" });
    }
    await reloadZcode();
  };

  const retryLink = async (link: PendingLink) => {
    setCreating(true);
    setAddOk(null);
    await linkNewAccount(link);
    setCreating(false);
  };

  const wantsLink = newProvider === "glm" && linkZcode;
  const incompleteLink = wantsLink && (!linkPlan || !newKey.trim() || !zcode?.available || failedLink !== null);

  /** 添加账号：建账号 → 存登录方式 → 按需存 API Key / 网页 token。
   *  DeepSeek / GLM 账号只有 API Key 一种凭证（固定 login_method=api_key，无网页 token）。
   *  账号建好后凭证保存失败不回滚账号（列表照常刷新，错误原样展示，可在配置区补配） */
  const create = async () => {
    if (creating || incompleteLink) return;
    setCreating(true);
    setAddError(null);
    setAddOk(null);
    let account: Account;
    try {
      account = await addAccount(newName.trim() === "" ? undefined : newName.trim(), newProvider);
      await setAccountLoginMethod(account.id, newProvider === "kimi" ? newMethod : "api_key");
    } catch (e) {
      setAddError(String(e));
      setCreating(false);
      return;
    }
    // 方式A 且填了 Key：随创建一并保存（不填则创建后在该账号配置区再配）；
    // 可选的月度总量 refresh_token：填了就校验保存（在线校验失败抛中文错误，仅 Kimi 账号）
    let credError: string | null = null;
    try {
      if ((newProvider !== "kimi" || newMethod === "api_key") && newKey.trim() !== "") {
        await setApiKey(account.id, newKey.trim());
      }
      if (newProvider === "kimi" && newWebToken.trim() !== "") {
        await setWebToken(account.id, newWebToken.trim());
      }
    } catch (e) {
      credError = String(e);
    }
    setNewName("");
    setNewKey("");
    setNewWebToken("");
    setLinkZcode(false);
    setLinkPlan("");
    setExpandedId(account.id);
    // OAuth 账号：连贯引导，自动发起设备码授权
    setAutoStartOAuthFor(newProvider === "kimi" && newMethod === "oauth" ? account.id : null);
    await reload();
    if (credError !== null) {
      setAddError(t("accounts.createdButCredFailed", { name: account.name, error: credError }));
    } else {
      setAddOk(t("accounts.created", { name: account.name }));
      if (wantsLink && linkPlan && account.provider === "glm" && !account.glm_team) {
        await linkNewAccount({ channel: linkPlan, account });
      }
    }
    setCreating(false);
  };

  const atCap = accounts.length >= 10;
  const pendingChannels = zcode?.pending_channels;
  const pending = (pendingChannels?.length ?? 0) > 0;
  const dismissNotice = async () => {
    try {
      await acknowledgeZcodeNotices();
      setZcode((value) => value && { ...value, pending_channels: [] });
    } catch {
      setRowError(t("zcode.unavailable"));
    }
  };
  useEffect(() => {
    if (open && zcodeOpen && pending) void acknowledgeZcodeNotices()
      .then(() => setZcode((value) => value && { ...value, pending_channels: [] }))
      .catch(() => {});
  }, [open, zcodeOpen, pending]);

  return (
    <section className="scard">
      <button type="button" className="collapse-head" onClick={onToggle} aria-expanded={open}>
        <span className="scard-title">{t("accounts.title")}</span>
        {pending && <span className="association-dot" role="img" aria-label={t("zcode.newDiscovery")} />}
        <span className="muted-text">{t("accounts.count", { count: accounts.length })}</span>
        <span className={`chevron${open ? " open" : ""}`}>▸</span>
      </button>
      {open && (
        <>
          {pending && !zcodeOpen && <div className="row-end">
            <span>{t("zcode.newDiscovery")}</span>
            <button type="button" className="btn" onClick={() => void dismissNotice()}>{t("zcode.ignoreDiscovery")}</button>
          </div>}
          {rowError !== null && <p className="hint-err">{rowError}</p>}
          {accounts.length === 0 && <p className="hint-muted">{t("accounts.empty")}</p>}

          {/* 账号列表：行内改名 / 上移下移 / 二次确认删除；点击行头展开凭证配置区 */}
          {accounts.map((a, i) => {
            const status = statusMap[a.id];
            const expanded = expandedId === a.id;
            return (
              <div key={a.id} className={`account-row${expanded ? " expanded" : ""}`}>
                <div className="account-head" onClick={() => setExpandedId(expanded ? null : a.id)}>
                  {renaming?.id === a.id ? (
                    <input
                      className="input grow"
                      value={renaming.value}
                      autoFocus
                      onClick={(e) => e.stopPropagation()}
                      onChange={(e) => setRenaming({ id: a.id, value: e.target.value })}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") void commitRename();
                        if (e.key === "Escape") setRenaming(null);
                      }}
                      onBlur={() => void commitRename()}
                    />
                  ) : (
                    <span className="account-name">{a.name}</span>
                  )}
                  {a.provider === "deepseek" && <span className="badge">DeepSeek</span>}
                  {a.provider !== "deepseek" && <span className="badge">{a.provider === "glm" ? "GLM" : "Kimi"}</span>}
                  {status?.api_key_configured && <span className="badge">Key</span>}
                  {status?.oauth_configured && <span className="badge">OAuth</span>}
                  {status?.web_token_configured && <span className="badge">{t("accounts.monthlyBadge")}</span>}
                  <span className="account-actions" onClick={(e) => e.stopPropagation()}>
                    {deletingId === a.id ? (
                      <>
                        <span className="hint-err">{t("accounts.deleteConfirm", { name: a.name })}</span>
                        <button type="button" className="btn danger" onClick={() => void confirmDelete(a.id)}>
                          {t("accounts.confirmDelete")}
                        </button>
                        <button type="button" className="btn" onClick={() => setDeletingId(null)}>
                          {t("accounts.cancel")}
                        </button>
                      </>
                    ) : (
                      <>
                        <button
                          type="button"
                          className="btn icon-btn"
                          title={t("accounts.rename")}
                          onClick={() => setRenaming({ id: a.id, value: a.name })}
                        >
                          ✎
                        </button>
                        <button
                          type="button"
                          className="btn icon-btn"
                          title={t("accounts.moveUp")}
                          disabled={i === 0}
                          onClick={() => void move(a.id, -1)}
                        >
                          ↑
                        </button>
                        <button
                          type="button"
                          className="btn icon-btn"
                          title={t("accounts.moveDown")}
                          disabled={i === accounts.length - 1}
                          onClick={() => void move(a.id, 1)}
                        >
                          ↓
                        </button>
                        <button
                          type="button"
                          className="btn danger"
                          onClick={() => setDeletingId(a.id)}
                        >
                          {t("accounts.delete")}
                        </button>
                      </>
                    )}
                  </span>
                  <span className={`chevron${expanded ? " open" : ""}`}>▸</span>
                </div>

                {/* 凭证配置区（该账号）：Kimi = 登录方式单选 + 对应配置区 + 月度总量；
                    DeepSeek / GLM 只有 API Key 一种凭证，直接给 Key 配置区 */}
                {expanded && (
                  <div className="account-body">
                    {a.provider !== "kimi" ? (
                      <ApiKeySection
                        accountId={a.id}
                        provider={a.provider}
                        status={status ?? null}
                        onChanged={() => void reloadStatus(a.id)}
                        account={a}
                        onAccountChanged={() => void reload()}
                      />
                    ) : (
                      <>
                        <label className={`radio-row${a.login_method !== "oauth" ? " active" : ""}`}>
                          <input
                            type="radio"
                            name={`login-method-${a.id}`}
                            checked={a.login_method !== "oauth"}
                            onChange={() => void switchMethod(a.id, "api_key")}
                          />
                          <span>{t("settings.loginMethod.apiKey")}</span>
                        </label>
                        <label className={`radio-row${a.login_method === "oauth" ? " active" : ""}`}>
                          <input
                            type="radio"
                            name={`login-method-${a.id}`}
                            checked={a.login_method === "oauth"}
                            onChange={() => void switchMethod(a.id, "oauth")}
                          />
                          <span>{t("settings.loginMethod.oauth")}</span>
                        </label>
                        {a.login_method === "oauth" ? (
                          <DeviceLoginSection
                            accountId={a.id}
                            oauthConfigured={status?.oauth_configured ?? false}
                            onChanged={() => void reloadStatus(a.id)}
                            autoStart={autoStartOAuthFor === a.id}
                          />
                        ) : (
                          <ApiKeySection
                            accountId={a.id}
                            status={status ?? null}
                            onChanged={() => void reloadStatus(a.id)}
                          />
                        )}
                        <WebTokenSection
                          accountId={a.id}
                          configured={status?.web_token_configured ?? false}
                          onChanged={() => void reloadStatus(a.id)}
                          bare
                        />
                      </>
                    )}
                  </div>
                )}
              </div>
            );
          })}

          {zcode && (zcode.available || zcode.bindings.length > 0 || zcodeOpen) && (
            <div className="account-links">
              <button type="button" className="collapse-head" aria-expanded={zcodeOpen}
                onClick={() => setZcodeOpen((value) => !value)}>
                <span className="scard-title">{t("zcode.title")}</span>
                <span aria-hidden="true" className={`chevron${zcodeOpen ? " open" : ""}`}>▸</span>
              </button>
              {zcodeOpen && <ZcodeAttribution accounts={accounts} status={zcode} refresh={reloadZcode} />}
            </div>
          )}

          {/* 添加表单（面板「+」定位锚点 id="account-add"） */}
          <div className="account-add" id="account-add" ref={addFormRef}>
            <p className="sub-title">{t("accounts.addTitle")}</p>
            {atCap ? (
              <p className="hint-muted">{t("accounts.maxReached")}</p>
            ) : (
              <>
                <input
                  className="input"
                  ref={nameInputRef}
                  placeholder={t("accounts.namePlaceholder")}
                  value={newName}
                  onChange={(e) => setNewName(e.target.value)}
                />
                {/* 提供商单选（默认 Kimi）：DeepSeek / GLM 只有 API Key，选后隐藏登录方式与网页 token */}
                <div className="add-method-row">
                  <label className={`radio-row${newProvider === "kimi" ? " active" : ""}`}>
                    <input
                      type="radio"
                      name="add-provider"
                      checked={newProvider === "kimi"}
                      onChange={() => setNewProvider("kimi")}
                    />
                    <span>Kimi</span>
                  </label>
                  <label className={`radio-row${newProvider === "deepseek" ? " active" : ""}`}>
                    <input
                      type="radio"
                      name="add-provider"
                      checked={newProvider === "deepseek"}
                      onChange={() => setNewProvider("deepseek")}
                    />
                    <span>DeepSeek</span>
                  </label>
                  <label className={`radio-row${newProvider === "glm" ? " active" : ""}`}>
                    <input
                      type="radio"
                      name="add-provider"
                      checked={newProvider === "glm"}
                      onChange={() => setNewProvider("glm")}
                    />
                    <span>GLM</span>
                  </label>
                </div>
                {newProvider === "kimi" && (
                  <div className="add-method-row">
                    <label className={`radio-row${newMethod === "api_key" ? " active" : ""}`}>
                      <input
                        type="radio"
                        name="add-login-method"
                        checked={newMethod === "api_key"}
                        onChange={() => setNewMethod("api_key")}
                      />
                      <span>{t("settings.loginMethod.apiKey")}</span>
                    </label>
                    <label className={`radio-row${newMethod === "oauth" ? " active" : ""}`}>
                      <input
                        type="radio"
                        name="add-login-method"
                        checked={newMethod === "oauth"}
                        onChange={() => setNewMethod("oauth")}
                      />
                      <span>{t("settings.loginMethod.oauth")}</span>
                    </label>
                  </div>
                )}
                {newProvider !== "kimi" || newMethod === "api_key" ? (
                  <input
                    className="input"
                    type="password"
                    placeholder={
                      newProvider === "deepseek" ? "sk-…" : newProvider === "glm" ? t("accounts.glmKeyPlaceholder") : "sk-kimi-…"
                    }
                    value={newKey}
                    onChange={(e) => setNewKey(e.target.value)}
                    spellCheck={false}
                    autoComplete="off"
                  />
                ) : (
                  <p className="hint-muted">{t("accounts.oauthHint")}</p>
                )}
                {newProvider === "kimi" && (
                  <textarea
                    className="input textarea"
                    rows={2}
                    placeholder={t("accounts.webTokenPlaceholder")}
                    value={newWebToken}
                    onChange={(e) => setNewWebToken(e.target.value)}
                    spellCheck={false}
                    autoComplete="off"
                  />
                )}
                {newProvider === "glm" && (zcode?.available || wantsLink) && <>
                  <label className="form-row">
                    {t("zcode.linkNew")}
                    <input type="checkbox" checked={linkZcode} disabled={creating || failedLink !== null}
                      onChange={(event) => {
                        setLinkZcode(event.target.checked);
                        setLinkPlan("");
                      }} />
                  </label>
                  {wantsLink && <label className="form-row">{t("zcode.linkPlan")}
                    <select className="input" value={linkPlan} disabled={creating}
                      onChange={(event) => setLinkPlan(event.target.value as ZcodeChannel | "")}>
                      <option value="">{t("zcode.choosePlan")}</option>
                      <option value="account:bigmodel-individual-coding-plan">{t("zcode.codingPlan")}</option>
                      <option value="account:bigmodel-start-plan">{t("zcode.startPlan")}</option>
                    </select>
                  </label>}
                  {wantsLink && !zcode?.available && <p className="hint-err">{t("zcode.sourceMissing")}</p>}
                </>}
                {addError !== null && <p className="hint-err">{addError}</p>}
                {addOk !== null && <p className="hint-ok">{addOk}</p>}
                <div className="row-end">
                  <button type="button" className="btn primary" onClick={() => void create()} disabled={creating || incompleteLink}>
                    {creating ? t("accounts.creating") : t("accounts.create")}
                  </button>
                </div>
              </>
            )}
          </div>
          {failedLink && <div className="account-add">
            <p role="alert" className="hint-err">{t(failedLink.conflict ? "zcode.linkConflict" : "zcode.linkFailed",
              { name: failedLink.account.name })}</p>
            <div className="row-end">
              <button type="button" className="btn" disabled={creating} onClick={() => setFailedLink(null)}>
                {t("zcode.cancel")}
              </button>
              <button type="button" className="btn" disabled={creating} onClick={() => void retryLink(failedLink)}>
                {t("zcode.retryLink")}
              </button>
            </div>
          </div>}
        </>
      )}
    </section>
  );
}
