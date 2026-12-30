# KimiCodeBar for Windows

**中文 | [English](README_EN.md)**

[![GitHub release](https://img.shields.io/github/v/release/JYH1878/KimiCodeBar-Windows)](https://github.com/JYH1878/KimiCodeBar-Windows/releases)
[![CI](https://github.com/JYH1878/KimiCodeBar-Windows/actions/workflows/ci.yml/badge.svg)](https://github.com/JYH1878/KimiCodeBar-Windows/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%20%2F%2011-blue)](https://github.com/JYH1878/KimiCodeBar-Windows)

Kimi Code 用量监控的 Windows 系统托盘工具。常驻托盘不打扰，左键一点看额度，快烧完了变红提醒你。

基于 **Tauri 2 + Rust + React** 构建。打开「用量统计」可查看近 90 天的本地 Token 消耗，按项目和模型查找调用明细。

> **官网**：[jyh1878.github.io/KimiCodeBar-Windows](https://jyh1878.github.io/KimiCodeBar-Windows/)
>
> 社区版本，非 Kimi 官方出品。
>
> **macOS 用户请移步原版 [xifandev/KimiCodeBar](https://github.com/xifandev/KimiCodeBar)**（由 @xifandev 维护，[官网](https://xifandev.github.io/KimiCodeBar/)）——本项目是经原作者认可的 Windows 社区移植版，两仓库分治、各自独立发版。

## 功能特性

- **系统托盘常驻**：左键弹出用量面板（自动定位到托盘图标上方，失焦收起）；右键菜单（刷新 / 设置 / 退出）
- **套餐额度**　Kimi 个人账号显示滚动 5 小时和共享月度额度。[新老个人套餐均已取消周限额](https://www.kimi.com/code/docs/kimi-code/membership.html)。只有确认存在的企业周限额才显示。
- **桌面悬浮组件**：在设置中开启，选择 Orbit 单轨仪表或紧凑横条。Orbit 默认显示当前账号最紧张的额度窗口，也可指定周期。横条只显示当前套餐可用的窗口，余额账号显示金额。指定的周期不可用时，Orbit 自动显示剩余比例最低的窗口。支持选择账号、不透明度、置顶和全屏自动隐藏。
  - 单击刷新用量，双击打开面板。右键可以切换自动贴边、置顶、打开组件设置或本次隐藏。重新保存设置或重启程序即可恢复。
  - 拖到工作区左、右或上边缘，看到半透明组件和细条后松手即可贴边，松手前拉回可取消。鼠标移入细条唤回原来的球或横条，停在主体上查看详情，移开 2 秒后自动收起。
- **月度总量**　优先显示 Code 接口提供的共享月度总用量，并在有可靠分项时列出 Kimi 与 Code 各自占比。缺少月度读数时，可在设置中添加同一账号的网页授权。
- **本地 Token 统计**：按账号查看今日、昨日、近 7 天趋势和模型用量。支持 Kimi Code、Claude Code、Codex、OpenCode 和 ZCode，包括可识别的子代理与工作流调用。支持多个 Kimi Code 目录和运行中的 WSL 发行版。可在设置中为每个账号登记最多 5 把额外 Key，供本地归属匹配。
- **消耗明细**：打开「设置 → 数据来源与健康状态 → 消耗明细」，按账号、工具或日期筛选，点击会话查看逐笔用量。已入账的记录在原始日志清理后仍可查询。首次导入依赖当时可读取的日志。
- **ZCode 会员账号归属**：在「设置 → 账号管理」确认 ZCode 登录身份，并分别关联个人 Coding Plan 和 Start Plan。切换同一套餐的登录账号前先解除关联。可按今日、近 7 天、近 30 天或自定义日期范围预览、补记及撤销可核实的未归属调用。
- **用量趋势**　近 24 小时的折线只显示适用窗口的真实采样。横轴使用本地时间，可悬停或用方向键查看。超过 30 分钟的采样缺口以斜纹标出。只有具备周限额的账号才显示今日占用的周额度。
- **会员与钱包**　显示会员档位、加油包（Booster）余额和月度用量。
- **多账号**：最多 10 个账号，面板左右翻页（像手机桌面）一页一个账号；滚轮 / 拖拽 / 点圆点翻页，末尾「+」快捷添加，设置页集中管理（改名 / 排序 / 删除）。旧版单账号数据自动迁移为「账号 1」，升级无感
- **额度状态**　5 小时窗口有足够采样时，按近期速度估算重置前的触限风险。周和月额度距重置至少 24 小时时，可按剩余时间均摊查看日均可用量。这个数值只作参考，每天不会单独重置。悬停或键盘聚焦可查看依据。额度分析、通知策略和免打扰可分别设置，关闭预测后仍可接收实际低额提醒。
- **托盘首页**：额度总览、账号消耗和工具消耗并列展示。拖动额度总览的排序手柄，或聚焦后按 Alt + 上下方向键调整账号顺序。工具页使用同一份去重账本，并展示今日、昨日和近 7 天的本地消耗。
- **总览页**　按账号查看剩余百分比、重置时间或人民币余额。低额账号标红，点击可打开详情。极简模式保留关键读数，支持滚轮、拖拽和圆点翻页。
- **DeepSeek 余额**：使用开放平台 API Key 添加账号。详情页显示总余额、赠金、充值分项和账户状态。金额与告警线统一使用人民币。有效余额低于阈值（默认 ¥5，可调）时触发金额告警。缺少有效人民币金额时显示「人民币余额未知」。账户明确不可用时可独立触发红色告警。
- **GLM Coding Plan**　显示 5 小时和每周额度、套餐档位与重置时间。积分制套餐可查看积分余量。按[个人或团队套餐选择对应 Key](https://docs.bigmodel.cn/cn/coding-plan/notice/api-key-management)，团队账号另需组织和项目 ID。
- **双模式登录**
  - **方式A · API Key**：手动输入 `sk-kimi-` 前缀的 Key，存入 Windows 凭据管理器
  - **方式B · 账号授权**：OAuth 设备码流程（与 Kimi Code CLI 相同），浏览器一键授权，自动续期
  - 每个账号的凭据独立配置。可选的网页授权用于补充月度用量和会员名称。
- **自适应刷新**：默认每 5 分钟轮询（1–60 分钟可调）；检测到本地会话活跃（近 10 分钟有新 token 消耗）时自动加密到 1 分钟、闲置回落，设置页可切换"自适应 / 固定"（默认自适应）
- **低额度预警**：任一账号任一时间窗剩余低于阈值（默认 20%，可调）时托盘图标变红，并推送系统通知（带账号名，可关闭）；拉取失败的账号不误报
- **离线可用**：最近一次查询结果本地缓存，断网时照常展示，不报错不崩溃
- **自动更新**：静默检查 GitHub Releases，有新版本时面板出现更新徽标，点击直达下载页
- **全局热键**：任意界面一键唤起/收起面板（如 `Ctrl+Shift+K`，设置页按组合键直接录制，默认关闭）
- **CLI 模式**：`kimicodebar.exe --status` 输出配额 JSON，可接入脚本与 CI/CD（退出码 0/1/2）
- **中英双语**：界面、通知、托盘提示全覆盖（跟随系统 / 中文 / English）
- **浅色 / 深色主题**：跟随系统或手动切换
- **面板背景**：支持预设渐变、Windows 原生磨砂玻璃、自定义图片（PNG / JPG / WebP，≤10 MB）。系统无法提供磨砂效果时显示实色。
- **面板吉祥物**：底栏左角的蓝团子矢量动画（眨眼 + 眼珠左右看），深浅主题自动适配，纯装饰不抢戏
- **用量统计中心** 从托盘面板或设置打开独立窗口，查看近 90 天的 Token 消耗、项目和模型排行，并导出筛选后的全部调用。原有额度报告和会话明细仍可使用。
- **诊断与日志**：按天滚动运行日志（不含任何凭证）+ 一键导出脱敏诊断文件
- **开机自启**：可选，设置里一键开关

## 界面预览

<p>
  <img src="docs/screenshots/tray-detail.png" width="230" alt="额度详情与趋势">
  <img src="docs/screenshots/tray-overview.png" width="230" alt="多账号额度总览">
  <img src="docs/screenshots/widget-settings.png" width="330" alt="桌面悬浮组件设置">
</p>

截图使用演示数据。

## 安装

**方式一 · 安装包（推荐）**：到 [Releases](https://github.com/JYH1878/KimiCodeBar-Windows/releases) 下载 `KimiCodeBar_x.x.x_x64-setup.exe`，双击安装——当前用户安装，**无需管理员权限**，装完出现在开始菜单。

**方式二 · 便携版**：下载 `KimiCodeBar_x.x.x_x64-portable.zip`，解压到任意目录直接运行 `kimicodebar.exe`，不写注册表。注意配置与缓存仍存于 `%APPDATA%\KimiCodeBar\`（如需随目录携带，可设置环境变量 `KIMICODEBAR_CONFIG_DIR` 指向自定义目录）。

**方式三 · Scoop**：`scoop bucket add kimicodebar https://github.com/JYH1878/scoop-bucket` 后 `scoop install kimicodebar/kimicodebar`（装的便携版，配置仍在 `%APPDATA%\KimiCodeBar\`；以后 `scoop update kimicodebar` 一键升级）。

**方式四 · winget**：`winget install JYH1878.KimiCodeBar`（装的安装包版，当前用户安装免管理员；以后 `winget upgrade JYH1878.KimiCodeBar` 一键升级）。

首次启动后图标常驻系统托盘（可能在"隐藏的图标"折叠区，拖出来即可）。

系统要求：Windows 10 1809+ / Windows 11；依赖 WebView2 运行时（Windows 11 已预装，缺失时安装包会引导安装）。

> 当前 Windows 发布包尚未签名，首次运行时 Windows SmartScreen 可能提示风险。请从官方发布页下载，并在运行前核对文件摘要。

### 下载校验

在 GitHub 发布页找到下载的文件，点击文件名右侧的复制按钮获取完整的 SHA-256。在下载目录打开 PowerShell，运行以下命令（便携版请换成对应的 ZIP 文件名）。

```powershell
Get-FileHash -LiteralPath .\KimiCodeBar_1.15.0_x64-setup.exe -Algorithm SHA256
```

将结果与 GitHub 显示的 64 位哈希值比对，忽略大小写和 `sha256:` 前缀。正式代码签名待 SignPath 获批后接入，详见 [CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md)。

## 使用指南

### 首次配置（二选一）

**方式A · API Key**
1. 打开 [kimi.com/code/console](https://www.kimi.com/code/console) 创建 API Key（以 `sk-kimi-` 开头）
2. 托盘右键 → 设置 → 选择"方式A"→ 粘贴 Key → 保存

**方式B · 账号授权**
1. 托盘右键 → 设置 → 选择"方式B"→ 点击"开始授权登录"
2. 点击"打开浏览器授权"，在网页里确认授权码
3. 授权成功后自动登录，token 到期自动续期

### 日常使用

- **看用量**：左键单击托盘图标
- **手动刷新**：面板上的刷新按钮，或托盘右键 → 刷新
- **调设置**：刷新间隔、告警阈值、告警开关、开机自启均在设置页

### 查看和管理本地用量

在托盘面板底部点 **统计**，或在设置顶部点 **用量统计**。独立窗口首次打开时创建，再次打开会复用。关闭窗口会释放页面。数据取自本机已去重的 SQLite 账本，刷新统计只重读账本。

- 默认查看近 7 天，也可选今日、近 30 天和近 90 天。日期按当前本地自然日划分，包含今天。对比区间是紧邻的前一等长周期，今天尚未结束会标为进行中。
- 可同时筛选项目、Agent、模型、账号和数据源。点击排行、明细中的名称或图表中的日期可下钻。用 Tab 进入图表，方向键查看日期，Enter 选中。点击 **重置筛选** 回到默认视图。
- 项目用安全短名和目录摘要区分，同名项目可以分开查看。Agent 是工具内的角色或脱敏标识，数据源是记录这次调用的工具。无法可靠匹配账号的调用列为未归属。
- 已记录的数值只反映已入账的调用。**—** 表示未知。没有日志、扫描间断、读取失败、清理过的时段或缺少归属证据时，不把空白当成零。确认零消耗要求可用来源在当天最初 15 分钟内开始持续覆盖，扫描间隔不超过 15 分钟，且未发生读取缺口。今天以最近有效扫描为准。覆盖不足或前期为零时不显示变化率。

| 来源 | 调用总量与缓存的关系 |
|---|---|
| Kimi Code | 未缓存输入、输出、缓存读取、缓存写入四项相加。流式速度采样不重复入账。 |
| Claude Code | 四项相加。同一请求的流式分片按每项最大值合并。 |
| Codex | 输入已含缓存读取，输出已含推理。总量只加输入与输出。优先单轮数据，缺失时按累计差分。缓存写入未知。 |
| OpenCode | 四项加单列推理，按已完成消息处理数据库副本和修订。 |
| ZCode | 输入已含缓存读写，总量只加输入与输出。可配对的数据库、rollout、SDK 记录按同一次调用处理。 |

混合来源的分项口径不同，不能直接相加还原总量。每个分项显示有数据的调用数。升级后首次扫描会重新核对仍可读取的源日志。已丢失的字段保持未知。

**导出** 在调用明细处选择 CSV 或 JSON，保存到 `%APPDATA%\KimiCodeBar\exports\`。导出覆盖本次筛选的全部页。时间为 Unix 毫秒，CSV 为带 BOM 的 UTF-8，未知值分别用空单元格或 JSON 的 `null` 表示。账本发生变化时，请刷新后重新导出。

**历史管理** 默认永久保留。主动选择 30、90、180 或 365 天并启用后，从下次扫描开始，清理所有账号及未归属记录中早于保留窗口的明细，今天算第 1 天。手动清理需单独指定账号范围和日期，预览影响后勾选并确认。清理不可撤销，原始日志、额度历史、既有导出和备份不受影响。改回永久保留不会恢复已清理的数据。详见[隐私说明](PRIVACY.md)。

## 常见问题

**`sk-kimi-` 的 Key 和开放平台的 `sk-` Key 是一回事吗？**

不是。Kimi Code（kimi.com/code/console）的 Key 以 `sk-kimi-` 开头；开放平台（platform.moonshot.cn）的 `sk-` Key 用于通用大模型 API，两者不互通。本工具只接受 `sk-kimi-` Key（设置页会校验并提示）。

**会员档位 Andante / Moderato / Allegretto / Allegro 是什么？**

这些是 Kimi 的老套餐名称。新套餐使用 Go、Plus、Pro、Max 等名称。工具优先显示订阅返回的正式档名，缺少档名时兼容可识别的旧等级。不同套餐的权益以[官方说明](https://www.kimi.com/help/kimi-code/benefits)为准。

**加油包（Booster）是什么？**

Kimi Code 的按量付费钱包：订阅额度用完后，可用预存余额继续按量使用。未开通时卡片显示"未开通"；开通后显示余额与月度已用/限额。

**断网了会怎样？**

面板照常展示最近一次成功查询的缓存数据，顶部出现提示横幅，不会报错或崩溃；网络恢复后自动刷新。

**我的数据会被上传到别处吗？**

本地用量记录保存在你的电脑上。凭据存储、服务请求和诊断导出详见 [隐私政策](PRIVACY.md)。

## 从源码构建

开发和测试建议使用 [Rust stable](https://rustup.rs/) 和 [Node.js 24.15+](https://nodejs.org/)。CI 使用 Node 24，前端测试依赖的 `jsdom` 31 在此系列要求至少 24.15。

```bash
git clone https://github.com/JYH1878/KimiCodeBar-Windows.git
cd KimiCodeBar-Windows
npm install
```

安装依赖后，按需要选择一条命令。

| 用途 | 命令 | 结果 |
|---|---|---|
| 本地开发 | `npm run tauri dev` | 启动支持热更新的托盘应用 |
| 构建应用和安装包 | `npx tauri build` | 在 `src-tauri/target/release/` 生成主程序，在其 `bundle/nsis/` 子目录生成安装包 |
| 仅构建主程序 | `npm run build:exe` | 生成 `src-tauri/target/release/kimicodebar.exe`。Cargo 使用离线模式，需提前缓存 Rust 依赖 |

## 技术栈

| 层 | 选型 |
|---|---|
| 框架 | Tauri 2（系统托盘、无边框面板、通知、自启、 opener） |
| 后端 | Rust：reqwest（native-tls）、serde、tokio、keyring（Windows 凭据管理器） |
| 前端 | React 18 + TypeScript + Vite，无重型 UI 依赖 |
| 持久化 | SQLite（Token 历史账本）+ JSON（设置、额度历史与扫描缓存）+ Windows 凭据管理器（API Key、网页 refresh_token）+ 本地凭证文件（OAuth） |
| 打包 | NSIS（当前用户安装，免管理员） |

## 工程与质量

- **自动检查**　推送到 `main` 或提交 PR 时，[CI](.github/workflows/ci.yml) 会运行 `npm run lint`（ESLint 和仓库配置检查）、前端构建与测试、Rust 格式检查、Clippy 和 Rust 测试。详见[本地检查命令](CONTRIBUTING.md)和[运行结果](https://github.com/JYH1878/KimiCodeBar-Windows/actions/workflows/ci.yml)。
- **仓库配置**　[配置测试](scripts/repository.test.mjs)检查版本号和锁文件是否一致、发布包是否上传为草稿、GitHub Actions 是否固定到具体提交，以及 Windows 图标和官网外部资源的完整性标记是否符合要求。
- **回归测试**　Rust 单元与集成测试覆盖接口解析、刷新故障隔离、本地日志去重、升级迁移和全屏判定。Vitest 使用 Rust 序列化样本验证前端组件、IPC 封装和类型契约。
- **Dependabot**：每周自动检查 npm / cargo / GitHub Actions 依赖升级并开 PR
- **发版**　推送 `v*` 标签后，[发布工作流](.github/workflows/release.yml)先核对标签与项目版本，再构建并校验 NSIS 安装包和便携 ZIP。两份文件都上传到发布草稿，供维护者确认后发布。

## 参与贡献

欢迎 Issue 与 PR，请先阅读 [CONTRIBUTING.md](CONTRIBUTING.md)；遇到问题时可在应用内导出诊断文件（设置 → 诊断与日志）附到 Issue 中。

## 致谢与相关项目

本项目的行为语义与 API 细节（设备码流程、用量响应解析的边界情况）参考了以下项目：

- [xifandev/KimiCodeBar](https://github.com/xifandev/KimiCodeBar) — macOS 原版（MIT 协议），本项目的灵感来源；其[官网](https://xifandev.github.io/KimiCodeBar/)与仓库描述已将 Windows 下载指向本项目
- [Golden0Voyager/kimi-code-usage](https://github.com/Golden0Voyager/kimi-code-usage) — Kimi Code 用量 CLI（Python）参考

## License

[MIT](LICENSE) © 2026 xifandev, JYH1878
