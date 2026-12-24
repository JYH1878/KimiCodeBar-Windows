import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { Account, AccountProvider, CredentialStatus } from "../types";
import { addAccountExtraKey, clearApiKey, openExternalUrl, removeAccountExtraKey, setAccountGlmTeam, setApiKey } from "../ipc";

/** API Key 控制台地址（kimi.com/code 专用，与开放平台不通用） */
const CONSOLE_URL = "https://www.kimi.com/code/console";
/** DeepSeek 开放平台 API Key 地址 */
const DEEPSEEK_KEYS_URL = "https://platform.deepseek.com/api_keys";
/** GLM Coding Plan（智谱开放平台）API Key 地址 */
const GLM_PERSONAL_KEYS = "https://bigmodel.cn/coding-plan/personal/overview";
const GLM_TEAM_KEYS = "https://bigmodel.cn/coding-plan?z_plan=team";

/** 眼睛图标：当前为明文，点击隐藏 */
function EyeIcon() {
  return (
    <svg
      width="15"
      height="15"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z" />
      <circle cx="12" cy="12" r="3" />
    </svg>
  );
}

/** 闭眼图标：当前为密文，点击显示明文 */
function EyeOffIcon() {
  return (
    <svg
      width="15"
      height="15"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d="M17.94 17.94A10.07 10.07 0 0 1 12 20c-7 0-11-8-11-8a18.45 18.45 0 0 1 5.06-5.94" />
      <path d="M9.9 4.24A9.12 9.12 0 0 1 12 4c7 0 11 8 11 8a18.5 18.5 0 0 1-2.16 3.19" />
      <path d="M14.12 14.12a3 3 0 1 1-4.24-4.24" />
      <line x1="1" y1="1" x2="23" y2="23" />
    </svg>
  );
}

interface ApiKeySectionProps {
  /** 目标账号 id（凭证按账号隔离） */
  accountId: string;
  /** 提供商（默认 kimi）：DeepSeek 切换占位符 / 获取链接 / 提示文案 */
  provider?: AccountProvider;
  /** 凭证状态（尚未加载完时为 null） */
  status: CredentialStatus | null;
  /** 保存/清除成功后回调，父组件重新拉取凭证状态 */
  onChanged: () => void;
  /** 账号本体（GLM 团队套餐设置需要读 glm_team/glm_org/glm_project；仅 GLM 账号传入） */
  account?: Account;
  /** 账号字段变更后回调（团队套餐保存成功），父组件重拉账号列表 */
  onAccountChanged?: () => void;
}

/** 设置页"方式A：API Key"分区（按账号配置）；DeepSeek 账号复用本组件（占位符与链接不同）；
 *  GLM 账号额外挂团队套餐设置（issue #61：开关 + 组织/项目 ID） */
export function ApiKeySection({ accountId, provider = "kimi", status, onChanged, account, onAccountChanged }: ApiKeySectionProps) {
  const { t } = useTranslation();
  const [keyInput, setKeyInput] = useState("");
  const [showKey, setShowKey] = useState(false);
  const [busy, setBusy] = useState(false);
  const [okMsg, setOkMsg] = useState<string | null>(null);
  const [errMsg, setErrMsg] = useState<string | null>(null);
  // 额外 API Key（本地消耗归属用）区：独立 busy/提示，与主 key 区互不干扰
  const [extraInput, setExtraInput] = useState("");
  const [extraBusy, setExtraBusy] = useState(false);
  const [extraOk, setExtraOk] = useState<string | null>(null);
  const [extraErr, setExtraErr] = useState<string | null>(null);
  // GLM 团队套餐（issue #61）：开关 + 组织/项目 ID，本地编辑态跟随 account 同步
  const [teamOn, setTeamOn] = useState(false);
  const [orgInput, setOrgInput] = useState("");
  const [projectInput, setProjectInput] = useState("");
  const [teamBusy, setTeamBusy] = useState(false);
  const [teamOk, setTeamOk] = useState<string | null>(null);
  const [teamErr, setTeamErr] = useState<string | null>(null);
  useEffect(() => {
    setTeamOn(account?.glm_team ?? false);
    setOrgInput(account?.glm_org ?? "");
    setProjectInput(account?.glm_project ?? "");
  }, [account?.glm_team, account?.glm_org, account?.glm_project]);

  const configured = status?.api_key_configured ?? false;
  const masked = status?.api_key_masked ?? null;
  const extraMasked = status?.api_key_extra_masked ?? [];
  const isDeepSeek = provider === "deepseek";
  const isGlm = provider === "glm";

  const save = async () => {
    const key = keyInput.trim();
    if (key === "") {
      setErrMsg(t("apiKey.errEmpty"));
      setOkMsg(null);
      return;
    }
    setBusy(true);
    setErrMsg(null);
    setOkMsg(null);
    try {
      await setApiKey(accountId, key);
      setKeyInput("");
      setOkMsg(t("apiKey.saved"));
      onChanged();
    } catch (e) {
      // 后端中文报错原样展示
      setErrMsg(String(e));
    } finally {
      setBusy(false);
    }
  };

  const clear = async () => {
    setBusy(true);
    setErrMsg(null);
    setOkMsg(null);
    try {
      await clearApiKey(accountId);
      setOkMsg(t("apiKey.cleared"));
      onChanged();
    } catch (e) {
      setErrMsg(String(e));
    } finally {
      setBusy(false);
    }
  };

  const addExtra = async () => {
    const key = extraInput.trim();
    if (key === "") {
      setExtraErr(t("apiKey.errEmpty"));
      setExtraOk(null);
      return;
    }
    setExtraBusy(true);
    setExtraErr(null);
    setExtraOk(null);
    try {
      await addAccountExtraKey(accountId, key);
      setExtraInput("");
      setExtraOk(t("apiKey.extraAdded"));
      onChanged();
    } catch (e) {
      // 后端中文报错原样展示
      setExtraErr(String(e));
    } finally {
      setExtraBusy(false);
    }
  };

  const removeExtra = async (maskedKey: string) => {
    setExtraBusy(true);
    setExtraErr(null);
    setExtraOk(null);
    try {
      await removeAccountExtraKey(accountId, maskedKey);
      setExtraOk(t("apiKey.extraRemoved"));
      onChanged();
    } catch (e) {
      setExtraErr(String(e));
    } finally {
      setExtraBusy(false);
    }
  };

  /** 保存 GLM 团队套餐设置：开但两 ID 缺一 / ID 含非法字符时后端报错原样展示 */
  const saveTeam = async () => {
    setTeamBusy(true);
    setTeamErr(null);
    setTeamOk(null);
    try {
      await setAccountGlmTeam(accountId, teamOn, orgInput, projectInput);
      setTeamOk(t("glmTeam.saved"));
      onAccountChanged?.();
    } catch (e) {
      setTeamErr(String(e));
    } finally {
      setTeamBusy(false);
    }
  };

  return (
    <div className="login-body">
      {configured && masked !== null && (
        <div className="cred-row">
          <span className="mono-text">{masked}</span>
          <span className="badge">{t("apiKey.configured")}</span>
        </div>
      )}
      <div className="input-row">
        <input
          className="input grow"
          type={showKey ? "text" : "password"}
          placeholder={isDeepSeek ? "sk-…" : isGlm ? t("apiKey.glmPlaceholder") : "sk-kimi-…"}
          value={keyInput}
          onChange={(e) => setKeyInput(e.target.value)}
          spellCheck={false}
          autoComplete="off"
        />
        <button
          type="button"
          className="btn icon-btn"
          onClick={() => setShowKey((v) => !v)}
          title={showKey ? t("apiKey.hideKey") : t("apiKey.showKey")}
        >
          {showKey ? <EyeOffIcon /> : <EyeIcon />}
        </button>
      </div>
      <p className="hint-muted">
        {isDeepSeek ? t("apiKey.deepseekHint") : isGlm ? t("apiKey.glmHint") : t("apiKey.hint")}
        <br />
        <button
          type="button"
          className="link"
          onClick={() =>
            void openExternalUrl(isDeepSeek ? DEEPSEEK_KEYS_URL : isGlm
              ? (teamOn ? GLM_TEAM_KEYS : GLM_PERSONAL_KEYS) : CONSOLE_URL)
          }
        >
          {isDeepSeek ? t("apiKey.deepseekGetKey") : isGlm ? t("apiKey.glmGetKey") : t("apiKey.getKey")}
        </button>
      </p>
      {errMsg !== null && <p className="hint-err">{errMsg}</p>}
      {okMsg !== null && <p className="hint-ok">{okMsg}</p>}
      <div className="row-end">
        <button
          type="button"
          className="btn danger"
          onClick={() => void clear()}
          disabled={busy || !configured}
        >
          {t("apiKey.clear")}
        </button>
        <button
          type="button"
          className="btn primary"
          onClick={() => void save()}
          disabled={busy || keyInput.trim() === ""}
        >
          {t("apiKey.save")}
        </button>
      </div>
      {/* 额外 API Key（三种 provider 通用）：同一账号在不同工具挂的多把 Key 都登记到这里，
          本地 token 消耗汇总到本账号；只参与归属比对，不参与额度/余额查询 */}
      <div className="extra-keys">
        <p className="hint-muted">{t("apiKey.extraHint")}</p>
        {extraMasked.map((maskedKey) => (
          <div className="cred-row" key={maskedKey}>
            <span className="mono-text">{maskedKey}</span>
            <button
              type="button"
              className="btn danger"
              onClick={() => void removeExtra(maskedKey)}
              disabled={extraBusy}
            >
              {t("apiKey.extraRemove")}
            </button>
          </div>
        ))}
        <div className="input-row">
          <input
            className="input grow"
            type="password"
            placeholder={isDeepSeek ? "sk-…" : isGlm ? t("apiKey.glmPlaceholder") : "sk-kimi-…"}
            value={extraInput}
            onChange={(e) => setExtraInput(e.target.value)}
            spellCheck={false}
            autoComplete="off"
          />
          <button
            type="button"
            className="btn primary"
            onClick={() => void addExtra()}
            disabled={extraBusy || extraInput.trim() === ""}
          >
            {t("apiKey.extraAdd")}
          </button>
        </div>
        {extraErr !== null && <p className="hint-err">{extraErr}</p>}
        {extraOk !== null && <p className="hint-ok">{extraOk}</p>}
      </div>
      {/* GLM 团队套餐（issue #61）：开关 + 组织/项目 ID，仅 GLM 账号可见 */}
      {isGlm && account && (
        <div className="extra-keys">
          <label className="cred-row">
            <input type="checkbox" checked={teamOn} onChange={(e) => setTeamOn(e.target.checked)} />
            <span>{t("glmTeam.toggle")}</span>
          </label>
          <label className="form-row">
            <span>{t("glmTeam.org")}</span>
            <input
              className="input grow"
              type="text"
              placeholder={t("glmTeam.orgPlaceholder")}
              value={orgInput}
              onChange={(e) => setOrgInput(e.target.value)}
              spellCheck={false}
              autoComplete="off"
              disabled={!teamOn}
            />
          </label>
          <label className="form-row">
            <span>{t("glmTeam.project")}</span>
            <input
              className="input grow"
              type="text"
              placeholder={t("glmTeam.projectPlaceholder")}
              value={projectInput}
              onChange={(e) => setProjectInput(e.target.value)}
              spellCheck={false}
              autoComplete="off"
              disabled={!teamOn}
            />
          </label>
          <p className="hint-muted">{t("glmTeam.hint")}</p>
          {teamErr !== null && <p className="hint-err">{teamErr}</p>}
          {teamOk !== null && <p className="hint-ok">{teamOk}</p>}
          <div className="row-end">
            <button
              type="button"
              className="btn primary"
              onClick={() => void saveTeam()}
              disabled={teamBusy}
            >
              {t("glmTeam.save")}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
