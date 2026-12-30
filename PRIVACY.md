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
- 清理源日志或重建扫描缓存后，已入账且未主动清理的明细仍可查询。首次导入前已丢失的调用无法凭历史合计逐笔恢复。
- 用量统计中心复用同一账本，增加项目摘要、安全项目短名、Agent 角色或脱敏标识、可取得的输入、输出、缓存读取、缓存写入和单列推理量，以及按日扫描覆盖依据。完整工作目录仅在内存中用于生成标识。扫描缓存仍需保存来源日志文件的续读位置。统计功能不增加网络采集、登录、遥测或外部分析服务。
- 使用统计中心后，SQLite 可在同目录使用 `-wal` 和 `-shm` 附属文件，使统计读取与扫描写入并行。统计查询按需执行，首次升级只重新解析既有扫描范围内仍可读取的日志。
- 历史默认永久保留。主动启用后，保留策略随账本保存，每次扫描按本地自然日清理超期调用。手动清理由用户另选账号和日期，预览并二次确认。清理会移除可查询明细、相应分项及修订缓存，保留用于防重导的散列标识、必要的配对依据与受影响日期范围，避免把清理过的时段误报为零。清理不保证磁盘取证级擦除，也不会改动源日志、额度历史、既有导出文件或 ZCode 备份。

## 用量统计导出

仅在你点击导出后，应用才会在 `%APPDATA%\KimiCodeBar\exports\` 写入当前筛选的 CSV 或 JSON。包含时间、数据源、账号标识、安全项目短名与摘要、Agent 标识、模型和可用计数，不导出会话正文、密钥或完整项目路径。账号名称不写入文件。短名、时间和稳定标识仍可能用于关联项目或账号，分享前请检查。

## 诊断导出

设置页的「诊断与日志」导出由你手动触发：内容是脱敏后的配置状态、运行日志与最近一次 API 响应样例，不含任何 Key / token 明文。导出文件只在你本机生成，是否分享由你决定。

---

## English Summary

KimiCodeBar stores usage records locally and sends no telemetry. It reads logs and local databases from supported tools, including configured scan directories. The SQLite ledger retains token counts, timestamps, model and account references, pseudonymous session identifiers and deduplication data after source logs are removed. It excludes conversation text, code, full paths and credentials. Removing an account clears its visible history and retains de-identified markers to prevent reimport.

Quota samples and notification state are stored locally per account. Before applying a nonempty ZCode backfill, the app saves a snapshot of the entire local ledger in `%APPDATA%\KimiCodeBar\`. Snapshots can include usage from other accounts and retain their original contents after a backfill is undone or an account is removed.

The on-demand statistics window uses the same ledger, including local SQLite WAL and shared-memory side files. It adds project fingerprints and safe short labels, agent roles or pseudonyms, available token counters and daily scan coverage. Full working directories are used in memory to form project identifiers. The scan cache retains log locations for incremental reading. No additional network collection is introduced.

History is kept forever by default. An explicitly enabled retention period applies to every account at scan time. Manual cleanup requires a separate account and date selection, a preview and confirmation. Affected details and cached contributions are cleared. Pseudonymous replay markers, matching evidence and affected day intervals remain to prevent reimport and false zero reports. Cleanup does not guarantee forensic erasure. Source logs, quota history, existing backups and exports are unaffected.

CSV and JSON exports are created only on request in `%APPDATA%\KimiCodeBar\exports\`. They contain filtered calls with timestamps, account identifiers, sources, project fingerprints and short names, agent labels, models and counters. Account display names, credentials, conversation text and full project paths are excluded. Inspect files before sharing because names, times and stable identifiers can still link activity.

Credentials are stored in Windows Credential Manager or protected locally with DPAPI. The app contacts configured providers for authentication and plan or balance information. Update checks use GitHub with ghfast.top as a fallback. Diagnostic exports are initiated by the user and saved locally.
