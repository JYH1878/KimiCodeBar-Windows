# 隐私政策 / Privacy Policy

## 一句话结论

KimiCodeBar 不收集、不上传任何统计或遥测数据。你的所有凭证与用量数据只存在于这台电脑上。

## 数据存哪里（全部本机）

| 数据 | 位置 |
|---|---|
| API Key（Kimi / DeepSeek / GLM 主 Key + 额外 Key） | Windows 凭据管理器（槽位 `api_key/<账号id>` / `api_key_extra/<账号id>`） |
| OAuth 登录凭证 | `%APPDATA%\KimiCodeBar\` 下 DPAPI 加密文件（仅当前 Windows 用户可解） |
| 网页 refresh_token / kimi-auth | Windows 凭据管理器 |
| 设置、用量缓存、额度历史、扫描缓存和 Token 历史账本 | `%APPDATA%\KimiCodeBar\` |
| 额度助手 | 同一目录下的 `quota-windows-<账号id>.json` 保存近期采样，`quota-notices-<账号id>.json` 保存提醒去重和恢复状态 |
| 运行日志 | `%APPDATA%\KimiCodeBar\logs\`（按天滚动，不含任何凭证明文） |

删除账号时，应用会清理账号凭据、缓存和可查询的历史明细，并保留用于防止旧记录再次入账的脱敏标识。各编程工具的原始日志由相应工具管理。

## 网络请求

- `api.kimi.com` — Kimi 用量查询
- `www.kimi.com` — 会员与月度用量查询
- `auth.kimi.com` — OAuth 授权 / token 续期
- `api.deepseek.com` — DeepSeek 余额（仅当配置了 DeepSeek 账号）
- `open.bigmodel.cn` — GLM Coding Plan 额度（仅当配置了 GLM 账号）
- `api.github.com` / `github.com` — 更新检查（版本号比对）与打开 Releases 下载页
- `ghfast.top` — GitHub 直连和 API 检查失败时用于查询最新版本

## 本地消耗统计

- 应用读取 Kimi Code、Claude Code、Codex、OpenCode 和 ZCode 的会话日志或本地数据库。来源也可包括运行中的 WSL 发行版及用户配置的额外扫描目录。归属匹配在本机内存中完成。
- `scan-state.json` 保存扫描进度和近期汇总。`scan-state.history.sqlite` 长期保存已入账的用量、时间、模型、账号归属、脱敏的会话标识及去重依据。账本不保存聊天正文、代码、完整文件路径或密钥。
- 执行 ZCode 历史补记时，有可补记的调用才会在写入前备份整个本地账本。备份位于 `%APPDATA%\KimiCodeBar\scan-state.zcode-backup-<随机标识>.sqlite`，可能包含其他账号的用量。撤销补记或删除账号后，已有备份仍保留创建时的数据。
- 清理源日志或重建扫描缓存后，已入账的明细仍可查询。首次导入前已丢失的调用无法凭历史合计逐笔恢复。

## 诊断导出

设置页的「诊断与日志」导出由你手动触发：内容是脱敏后的配置状态、运行日志与最近一次 API 响应样例，不含任何 Key / token 明文。导出文件只在你本机生成，是否分享由你决定。

---

## English Summary

KimiCodeBar stores usage records locally and sends no telemetry. It reads logs and local databases from supported tools, including configured scan directories. The SQLite ledger retains token counts, timestamps, model and account references, pseudonymous session identifiers and deduplication data after source logs are removed. It excludes conversation text, code, full paths and credentials. Removing an account clears its visible history and retains de-identified markers to prevent reimport.

Quota samples and notification state are stored locally per account. Before applying a nonempty ZCode backfill, the app saves a snapshot of the entire local ledger in `%APPDATA%\KimiCodeBar\`. Snapshots can include usage from other accounts and retain their original contents after a backfill is undone or an account is removed.

Credentials are stored in Windows Credential Manager or protected locally with DPAPI. The app contacts configured providers for authentication and plan or balance information. Update checks use GitHub with ghfast.top as a fallback. Diagnostic exports are initiated by the user and saved locally.
