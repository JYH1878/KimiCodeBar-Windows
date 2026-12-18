# KimiCodeBar for Windows

**中文 | [English](README_EN.md)**

[![GitHub release](https://img.shields.io/github/v/release/JYH1878/KimiCodeBar-Windows)](https://github.com/JYH1878/KimiCodeBar-Windows/releases)
[![CI](https://github.com/JYH1878/KimiCodeBar-Windows/actions/workflows/ci.yml/badge.svg)](https://github.com/JYH1878/KimiCodeBar-Windows/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%20%2F%2011-blue)](https://github.com/JYH1878/KimiCodeBar-Windows)

Kimi Code 用量监控的 Windows 系统托盘工具。常驻托盘不打扰，左键一点看额度，快烧完了变红提醒你。

基于 **Tauri 2 + Rust + React** 构建：安装包不到 5 MB，运行内存约 10–20 MB。

> **官网**：[jyh1878.github.io/KimiCodeBar-Windows](https://jyh1878.github.io/KimiCodeBar-Windows/)
>
> 社区版本，非 Kimi 官方出品。
>
> **macOS 用户请移步原版 [xifandev/KimiCodeBar](https://github.com/xifandev/KimiCodeBar)**（由 @xifandev 维护，[官网](https://xifandev.github.io/KimiCodeBar/)）——本项目是经原作者认可的 Windows 社区移植版，两仓库分治、各自独立发版。

## 功能特性

- **系统托盘常驻**：左键弹出用量面板（自动定位到托盘图标上方，失焦收起）；右键菜单（刷新 / 设置 / 退出）
- **双窗口用量**：7 天窗口 + 5 小时窗口的已用百分比、剩余量、重置倒计时
- **桌面悬浮组件**：在设置中选择 Orbit 单轨仪表或紧凑双轨。Orbit 默认显示当前账号最紧张的额度窗口，可指定窗口。双轨显示 5 小时和 7 天剩余额度，余额账号显示金额。向屏幕左、右或顶部工作区边缘拖动可收起，移入展开、移出收起，点击打开面板。支持账号选择、不透明度和全屏自动隐藏，默认关闭。
- **月度总量**：Kimi + Code 每月总用量分列显示（设置中粘贴一次网页 refresh_token，插件自动续期）
- **本地消耗统计**：扫描本地 `wire.jsonl` 会话日志，按天统计 token 消耗（今日/昨日 + 近 7 天柱状图 + 今日分模型占比 + 近 10 分钟输出速率 + 缓存命中率），不依赖 API；多账号各自独立统计（按 CLI 凭证自动归属，支持 `KIMI_CODE_HOME` 多开的全部 `~/.kimi-code-*` 配置目录）；并接入 Claude Code、Codex、OpenCode、ZCode（智谱自家 CLI）的本地日志，按各家配置的 API key 精确归属到已登记账号；同一账号在不同工具挂的多把 key 可在设置页登记为「额外 Key」（每账号最多 5 把）汇总归属——所有 key 只在内存比对，不落盘、不用于任何网络请求；并自动发现本机 WSL 发行版内的 Kimi Code home（读注册表发行版名，扫 `\\wsl.localhost\<distro>\home\*\.kimi-code` 与 `root\.kimi-code`，同规则按凭证归属，无需设置）；GLM 账号同口径统计（Kimi Code 自定义 provider 段的 key 与 ZCode 的 Coding Plan key 均与账号登记 key 匹配归属，升级后自动全量重扫把历史消耗归位）
- **用量趋势**：近 24 小时双线折线图（7 天 / 5 小时）。横轴使用本地时间，悬停或用方向键可查看采样时间及两项已用额度。连续采样间隔超过 30 分钟时以斜纹标出缺口并断开折线。历史记录保存在本地。详情页「今日」后标注官方周额度已用百分比的当日增量（Kimi / GLM）。
- **会员与钱包**：显示会员档位（Andante / Moderato / Allegretto / Allegro）与加油包（Booster）钱包余额、月度用量
- **多账号**：最多 10 个账号，面板左右翻页（像手机桌面）一页一个账号；滚轮 / 拖拽 / 点圆点翻页，末尾「+」快捷添加，设置页集中管理（改名 / 排序 / 删除）。旧版单账号数据自动迁移为「账号 1」，升级无感
- **总览页**：面板第一页「总览」一屏看全所有账号——Kimi / GLM 账号各显示 5 小时 / 7 天两条迷你进度条（已用百分比 + 剩余量 + 重置倒计时），DeepSeek 账号显示人民币余额；低额度账号整行标红；点击任意一行直接跳到该账号详情页，滚轮 / 拖拽 / 圆点翻页照旧。极简模式下自动精简为一行一个账号的关键数字
- **DeepSeek 余额**：使用开放平台 API Key 添加账号。详情页显示总余额、赠金、充值分项和账户状态。金额与告警线统一使用人民币。有效余额低于阈值（默认 ¥5，可调）时触发金额告警。缺少有效人民币金额时显示「人民币余额未知」。账户明确不可用时可独立触发红色告警。
- **GLM Coding Plan 额度**：智谱 GLM Coding Plan 账号可作为新账号类型加入——填开放平台 API Key 后，面板独立一页显示 5 小时 / 每周额度（积分制套餐直接显示积分余量）、套餐档位与重置倒计时；剩余低于阈值同样触发红色告警
- **双模式登录**
  - **方式A · API Key**：手动输入 `sk-kimi-` 前缀的 Key，存入 Windows 凭据管理器
  - **方式B · 账号授权**：OAuth 设备码流程（与 Kimi Code CLI 相同），浏览器一键授权，自动续期
  - 每个账号独立配置；另可粘贴网页 refresh_token 查看该账号的月度总量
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
- **用量导出**：一键导出 CSV/JSON 用量记录，方便报销与复盘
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

> 首次运行可能被 Windows SmartScreen 拦截（应用未购买代码签名证书，属开源软件常见情况）：点击"更多信息"→"仍要运行"即可。

### 下载校验

每个 Release 同时提供 `SHA256SUMS`（覆盖同批 NSIS 安装包与便携 ZIP）。下载安装包或便携包后，可核对文件完整性：

- **PowerShell（无需额外工具）**：在下载目录执行 `Get-FileHash .\KimiCodeBar_1.13.0_x64-setup.exe -Algorithm SHA256`，与 `SHA256SUMS` 中对应文件那一行的 64 位哈希比对（不区分大小写）。
- **Git Bash / WSL**：把下载的包与 `SHA256SUMS` 放在同一目录，运行 `sha256sum -c --ignore-missing SHA256SUMS`，输出 `OK` 即一致。
- **仓库校验脚本**：`node scripts/release-checksums.mjs verify --dir <下载目录> --file KimiCodeBar_1.13.0_x64-setup.exe`（去掉 `--file` 则同时校验安装包与便携 ZIP 双包）。

SHA256 用于核对下载文件与发布页清单一致；正式代码签名待 SignPath 获批后接入，详见 [CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md)。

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

## 常见问题

**`sk-kimi-` 的 Key 和开放平台的 `sk-` Key 是一回事吗？**

不是。Kimi Code（kimi.com/code/console）的 Key 以 `sk-kimi-` 开头；开放平台（platform.moonshot.cn）的 `sk-` Key 用于通用大模型 API，两者不互通。本工具只接受 `sk-kimi-` Key（设置页会校验并提示）。

**会员档位 Andante / Moderato / Allegretto / Allegro 是什么？**

Kimi 会员等级的官方命名（音乐速度记号，由慢到快对应由低到高）。工具按 API 返回原样显示。

**加油包（Booster）是什么？**

Kimi Code 的按量付费钱包：订阅额度用完后，可用预存余额继续按量使用。未开通时卡片显示"未开通"；开通后显示余额与月度已用/限额。

**断网了会怎样？**

面板照常展示最近一次成功查询的缓存数据，顶部出现提示横幅，不会报错或崩溃；网络恢复后自动刷新。

**我的数据会被上传到别处吗？**

不会。所有凭证与配置仅存本机（API Key 在 Windows 凭据管理器，其余在 `%APPDATA%\KimiCodeBar\`）。网络请求只发往：`api.kimi.com`（用量）、`auth.kimi.com`（授权）、`api.deepseek.com`（DeepSeek 余额，仅当配置了 DeepSeek 账号）、`open.bigmodel.cn`（GLM 额度，仅当配置了 GLM 账号）、`api.github.com`（更新检查）。详见 [PRIVACY.md](PRIVACY.md)（隐私政策）与 [CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md)（代码签名政策）。

## 从源码构建

前置：[Rust](https://rustup.rs/)（1.77+）、[Node.js](https://nodejs.org/)（18+；**运行前端单测需 Node 24.15+**，锁定的 `jsdom` 31 在 Node 24 系列要求 ≥24.15，CI 使用 Node 24）

```bash
git clone https://github.com/JYH1878/KimiCodeBar-Windows.git
cd KimiCodeBar-Windows
npm install

npm run tauri dev     # 开发模式（热更新）
npx tauri build       # 产出 NSIS 安装包与便携 exe（src-tauri/target/release/）
```

运行测试：

```bash
npm run lint          # ESLint
npm test              # Vitest：React 组件 + 真实 IPC 封装 + Rust 序列化契约样本
npm run build         # tsc 类型检查 + vite build
cd src-tauri && cargo test
```

## 技术栈

| 层 | 选型 |
|---|---|
| 框架 | Tauri 2（系统托盘、无边框面板、通知、自启、 opener） |
| 后端 | Rust：reqwest（native-tls）、serde、tokio、keyring（Windows 凭据管理器） |
| 前端 | React 18 + TypeScript + Vite，无重型 UI 依赖 |
| 持久化 | JSON 文件（settings / cache）+ Windows 凭据管理器（API Key、网页 refresh_token）+ 本地凭证文件（OAuth） |
| 打包 | NSIS（当前用户安装，免管理员） |

## 工程与质量

- **CI 门禁**：每次 push / PR 自动执行 ESLint、`npm test`（Vitest）、`npm run build`、`cargo fmt --check`、`cargo clippy -D warnings`、`cargo test`（[工作流](.github/workflows/ci.yml)）
- **测试策略**：560+ Rust 单元/集成测试 + 42 项前端组件 / IPC / 契约测试，重点覆盖用量响应的防御性解析（字段缺失、proto3 省略、字段别名、金额单位换算）、刷新故障隔离、本地日志去重与升级保留、OAuth 流程纯逻辑、配置读写回环；真实 API 响应与 Rust serde 序列化脱敏后作为 fixture 常驻回归
- **Dependabot**：每周自动检查 npm / cargo / GitHub Actions 依赖升级并开 PR
- **自动发版**：打 `v*` tag → CI 自动构建 NSIS 安装包、便携 zip 与 `SHA256SUMS` → 生成 Release 草稿，人工确认后发布（[工作流](.github/workflows/release.yml)）

## 参与贡献

欢迎 Issue 与 PR，请先阅读 [CONTRIBUTING.md](CONTRIBUTING.md)；遇到问题时可在应用内导出诊断文件（设置 → 诊断与日志）附到 Issue 中。

## 致谢与相关项目

本项目的行为语义与 API 细节（设备码流程、用量响应解析的边界情况）参考了以下项目：

- [xifandev/KimiCodeBar](https://github.com/xifandev/KimiCodeBar) — macOS 原版（MIT 协议），本项目的灵感来源；其[官网](https://xifandev.github.io/KimiCodeBar/)与仓库描述已将 Windows 下载指向本项目
- [Golden0Voyager/kimi-code-usage](https://github.com/Golden0Voyager/kimi-code-usage) — Kimi Code 用量 CLI（Python）参考

## License

[MIT](LICENSE) © 2026 xifandev, JYH1878

本项目的 Windows 发布包已申请 SignPath Foundation 的免费代码签名（申请中，批准前发布包保持未签名）：
Free code signing provided by SignPath.io, certificate by SignPath Foundation
