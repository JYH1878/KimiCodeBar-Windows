# KimiCodeBar for Windows

**[中文](README.md) | English**

[![GitHub release](https://img.shields.io/github/v/release/JYH1878/KimiCodeBar-Windows)](https://github.com/JYH1878/KimiCodeBar-Windows/releases)
[![CI](https://github.com/JYH1878/KimiCodeBar-Windows/actions/workflows/ci.yml/badge.svg)](https://github.com/JYH1878/KimiCodeBar-Windows/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%20%2F%2011-blue)](https://github.com/JYH1878/KimiCodeBar-Windows)

A Windows system tray monitor for Kimi Code usage quotas. Sits quietly in the tray; one left-click shows your quota, and it turns red to warn you before you run out.

Built with **Tauri 2 + Rust + React**. Open **Usage statistics** to explore up to 90 days of local token usage and inspect calls by project or model. **Bilingual UI (Chinese / English)** since v0.4.0.

> Community project, not an official Kimi product.
>
> **Official site**: [jyh1878.github.io/KimiCodeBar-Windows](https://jyh1878.github.io/KimiCodeBar-Windows/)
>
> **On macOS? Use the original [xifandev/KimiCodeBar](https://github.com/xifandev/KimiCodeBar)** (maintained by @xifandev, [official site](https://xifandev.github.io/KimiCodeBar/)) — this repo is the author-endorsed community port for Windows; the two repos are maintained and released independently.

## Features

- **System tray app**: left-click pops up the usage panel (positioned above the tray icon, auto-hides on focus loss); right-click menu (Refresh / Settings / Exit)
- **Plan limits** Personal Kimi accounts show the rolling 5-hour window and shared monthly allowance. [Both legacy and new personal plans have no weekly limit](https://www.kimi.com/en/help/kimi-code/benefits). A verified business workspace can still have a weekly limit.
- **Floating widget**: enable Orbit or the compact bar in Settings. Orbit shows the tightest quota window by default and can be pinned to a specific period. The bar shows the available windows. If a pinned window is unavailable, Orbit falls back to the lowest remaining percentage. Balance accounts show the amount. Choose an account, adjust opacity, keep the widget on top or hide it during full-screen apps.
  - Click to refresh usage or double-click to open the panel. Right-click to toggle docking or always-on-top, open widget settings or hide the widget until you save settings again or restart the app.
  - Drag to the left, right or top edge of the work area. Release when the widget dims and a strip appears, or drag back to cancel. Move onto the strip to bring back the orb or bar, then hover over it for details. The widget folds away 2 seconds after you leave.
- **Membership and wallet** View your subscription name, Booster balance and monthly spending.
- **Monthly usage** The panel prefers the shared total reported by Code and shows Kimi and Code separately when a breakdown is available. An optional web login for the same account can supply missing monthly data.
- **Local token stats**: See usage by account for today and yesterday, the seven-day trend and the model breakdown. Supports Kimi Code, Claude Code, Codex, OpenCode and ZCode, including identifiable subagent and workflow calls. Multiple Kimi Code homes and running WSL distributions are supported. Register up to five extra keys per account in Settings for local attribution.
- **Usage details**: Open Settings → Data sources & health → Usage details. Filter by account, tool or date and select a session to see individual calls. Recorded usage survives source log cleanup. The first import depends on the logs still available.
- **ZCode membership attribution**: In Settings → Account management, verify the ZCode login and link Personal Coding Plan and Start Plan separately. Unlink before switching users on the same plan. Preview, assign and undo verified unassigned calls for today, the last 7 or 30 days, or a custom date range.
- **Usage trend chart** View recorded usage for the last 24 hours in local time. Hover or use the arrow keys to inspect samples. Gaps longer than 30 minutes are hatched. Only accounts with a weekly limit show the share used today.
- **Light / dark theme**: follows the system or switch manually
- **Panel background**: choose a preset gradient, native Windows frosted glass, or a custom image (PNG / JPG / WebP, up to 10 MB). The app uses a solid background when the Windows effect is unavailable.
- **Panel mascot**: an animated blue dumpling (vector SVG) in the bottom-left corner of the panel — blinks and glances around, adapts to light/dark themes; purely decorative
- **Multi-account**: up to 10 accounts, one per panel page with a phone-style horizontal pager (wheel / drag / dot navigation, plus a trailing "+" for quick add); manage accounts in Settings (rename / reorder / delete). Legacy single-account data migrates to "Account 1" automatically on upgrade
- **Quota status** Recent activity can trigger a 5-hour forecast when you may reach the limit before reset. With at least 24 hours left, weekly and monthly allowances show how much you could use per day if spread evenly until reset. This reference does not reset daily. Hover or focus for details. Forecasts, notifications and quiet hours are independent, so low-quota alerts can stay on when forecasts are off.
- **Tray overview**: Switch between quota, account usage and tool usage. Drag a reorder handle or focus it and press Alt + Up/Down to move an account. Both usage views use the same deduplicated ledger for today, yesterday and the last 7 days.
- **Overview** See the remaining quota and reset time or CNY balance for each account. Low accounts appear in red. Click a row for details, or use the wheel, swipes and page dots. Minimal mode keeps the key readings.
- **DeepSeek balance**: Add an account with a DeepSeek platform API key. The detail page shows the total balance, granted and topped-up amounts, and account status. Amounts and alert thresholds use CNY. A valid balance below the threshold (default ¥5, adjustable) triggers an amount alert. If a valid CNY amount is unavailable, the app shows the balance as unknown. An account reported as unavailable can trigger a red alert independently.
- **GLM Coding Plan** See your 5-hour and weekly quotas, credit balances, plan tier and reset time. Use the [key for your personal or team plan](https://docs.bigmodel.cn/cn/coding-plan/notice/api-key-management). Team accounts also need the organization and project IDs.
- **Two sign-in methods**
  - **API Key**: paste a `sk-kimi-` key, stored in Windows Credential Manager
  - **Account authorization**: OAuth device flow (same as the Kimi Code CLI), one-click browser authorization with automatic token refresh
  - Configure credentials per account. An optional web login can supply monthly usage and the plan name.
- **Adaptive refresh**: polls every 5 minutes by default (1–60 min configurable); tightens to 1-minute polling while a local Kimi session is active (new token usage within the last 10 minutes) and relaxes back when idle — switchable to fixed mode in Settings (adaptive by default)
- **Low-quota alerts**: the tray icon turns red and a system notification fires (naming the account) when any account's window drops below the threshold (default 20%, configurable); failed fetches never trigger a false alert
- **Works offline**: last successful result is cached locally and shown without errors when the network is down
- **Auto update**: silently checks GitHub Releases; an update badge appears in the panel when a new version is available
- **Global hotkey**: summon/dismiss the panel anywhere (e.g. `Ctrl+Shift+K`, record it by pressing the combo in Settings, off by default)
- **CLI mode**: `kimicodebar.exe --status` prints quota JSON for scripts and CI (exit codes 0/1/2)
- **Usage statistics** Open a separate dashboard from the tray panel or Settings. Explore up to 90 days of tokens, rank projects and models, and export all filtered calls. Existing quota reports and session details remain available.
- **Launch at login**: optional, one toggle in Settings

## Screenshots

<p>
  <img src="docs/screenshots/tray-detail.png" width="230" alt="Quota detail and trend">
  <img src="docs/screenshots/tray-overview.png" width="230" alt="Multi-account quota overview">
  <img src="docs/screenshots/widget-settings.png" width="330" alt="Floating widget settings">
</p>

Screenshots use demo data and show the light theme. Dark theme and English are available in Settings.

## Install

**Option 1 · Installer (recommended)**: download `KimiCodeBar_x.x.x_x64-setup.exe` from [Releases](https://github.com/JYH1878/KimiCodeBar-Windows/releases) and run it — per-user install, **no admin rights required**, appears in the Start Menu.

**Option 2 · Portable**: download `KimiCodeBar_x.x.x_x64-portable.zip`, extract anywhere and run `kimicodebar.exe`. No registry writes. Note: settings and cache still live in `%APPDATA%\KimiCodeBar\` (set the `KIMICODEBAR_CONFIG_DIR` environment variable to relocate them).

**Option 3 · Scoop**: `scoop bucket add kimicodebar https://github.com/JYH1878/scoop-bucket`, then `scoop install kimicodebar/kimicodebar` (installs the portable build; config still lives in `%APPDATA%\KimiCodeBar\`; upgrade later with `scoop update kimicodebar`).

**Option 4 · winget**: `winget install JYH1878.KimiCodeBar` (installs the installer build — per-user, no admin rights; upgrade later with `winget upgrade JYH1878.KimiCodeBar`).

On first launch the icon sits in the system tray (possibly inside the "hidden icons" overflow — drag it out).

Requirements: Windows 10 1809+ / Windows 11; WebView2 Runtime (preinstalled on Windows 11; the installer will prompt if missing).

> The current Windows release is unsigned. Windows SmartScreen may display a warning on first run. Download from the project release page and verify the file digest before running it.

### Download verification

Copy the full SHA-256 digest beside the matching asset on the GitHub release page. Run this command in your download folder, substituting the ZIP filename for the portable edition.

```powershell
Get-FileHash -LiteralPath .\KimiCodeBar_1.15.0_x64-setup.exe -Algorithm SHA256
```

Compare the 64 hexadecimal digits, ignoring case and the `sha256:` prefix. Authenticode code signing is pending SignPath approval — see [CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md).

## Usage

### First-time setup (choose one)

**Option A · API Key**
1. Create an API key at [kimi.com/code/console](https://www.kimi.com/code/console) (starts with `sk-kimi-`)
2. Tray right-click → Settings → Method A → paste the key → Save

**Option B · Account authorization**
1. Tray right-click → Settings → Method B → "Start authorization"
2. Click "Open browser to authorize" and confirm the code on the web page
3. Signed in — tokens refresh automatically

### Daily use

- **Check quota**: left-click the tray icon
- **Manual refresh**: the refresh button on the panel, or tray right-click → Refresh
- **Settings**: refresh interval, alert threshold, alert toggle, launch at login, global hotkey, language

### Explore and manage local usage

Select **Usage** in the tray panel or **Usage statistics** in Settings. The resizable window is created on demand, reused while open and destroyed on close. Refresh reads the deduplicated local SQLite ledger.

- The default is the last 7 days. Today, 30 days and 90 days are also available. The period includes today in your local time zone and is compared with the preceding period of equal length. An unfinished day is marked in progress.
- Combine project, agent, model, account and source filters. Select a ranking, a detail label or a date to drill down. Tab into a chart, use arrow keys to inspect days and press Enter to select one. **Reset filters** returns to the default view.
- A short safe label and a fingerprint distinguish projects with the same name. Agent identifies a role or pseudonymous worker within a tool. Source identifies the tool that recorded the call. Unmatched accounts appear as unassigned.
- Figures cover booked calls only. A dash means unknown. Missing logs, scan gaps, read failures, cleanup and incomplete attribution can leave gaps. Confirmed zero requires a readable source in the first 15 minutes of the day, no gaps over 15 minutes and no read failures. Today is covered through the last valid scan. Percentage change is omitted for incomplete coverage and zero baselines.

| Source | How totals and caches are counted |
|---|---|
| Kimi Code | Add uncached input, output, cache reads and writes. Streaming speed samples do not add calls. |
| Claude Code | Add the same four counters. Streaming fragments of one request use the maximum of each counter. |
| Codex | Input includes cached reads and output includes reasoning. Add input and output only. Prefer per-turn data, then cumulative deltas. Cache writes are unknown. |
| OpenCode | Add the four counters and separately reported reasoning. Completed messages are deduplicated and revised across copies. |
| ZCode | Input includes cache reads and writes. Add input and output only. Matched database, rollout and SDK records count once. |

Counters from different sources cannot be summed to reconstruct the overall total. Each counter shows how many calls reported it. The first scan after upgrading rechecks surviving logs. Unrecoverable fields stay unknown.

**Export** saves all matching calls across every page to `%APPDATA%\KimiCodeBar\exports\`. Times are Unix milliseconds. CSV uses UTF-8 with a BOM and empty cells for unknown values. JSON uses `null`. Refresh before exporting if the ledger has changed.

**History** keeps records forever by default. After you explicitly enable a 30, 90, 180 or 365 day period, the next scan clears older calls for all accounts, including unassigned calls. Today is day one. For manual cleanup, select a separate account scope and date range, review the preview and confirm. Cleanup is irreversible. Source logs, quota history, prior exports and backups remain intact. Switching back to permanent retention cannot restore cleared data. See the [privacy policy](PRIVACY.md).

### CLI mode

```bash
kimicodebar.exe --status          # prints quota JSON using stored credentials
set KIMI_API_KEY=sk-kimi-xxx && kimicodebar.exe --status   # CI/scripts via env var
```

Exit codes: `0` success, `1` network/API error, `2` no credential. Errors go to stderr as JSON; stdout stays clean for scripting.

## FAQ

**Is a `sk-kimi-` key the same as an `sk-` key from the open platform?**

No. Kimi Code keys (kimi.com/code/console) start with `sk-kimi-`; the open platform (platform.moonshot.cn) issues `sk-` keys for the general LLM API. They are not interchangeable. This app only accepts `sk-kimi-` keys (validated in Settings).

**What are the Andante / Moderato / Allegretto / Allegro tiers?**

These names belong to legacy Kimi plans. New plans include Go, Plus, Pro and Max. The app prefers the official subscription title and falls back to recognized legacy tiers. See [Kimi Code membership benefits](https://www.kimi.com/en/help/kimi-code/benefits).

**What is Booster?**

Kimi Code's pay-as-you-go wallet: when your subscription quota runs out, a prepaid balance can keep you going. The card shows "Not activated" if you haven't enabled it; otherwise it shows balance and monthly usage/limit.

**What happens offline?**

The panel shows the last cached result with a non-blocking banner — no errors, no crashes. It refreshes automatically once the network is back.

**Is my data uploaded anywhere?**

Local usage records stay on your computer. See the [privacy policy](PRIVACY.md) for credential storage, service requests and diagnostic exports.

## Build from source

Use [Rust stable](https://rustup.rs/) and [Node.js 24.15 or later](https://nodejs.org/) for development and tests. CI uses Node 24. The frontend test suite uses `jsdom` 31, which requires at least 24.15 on that release line.

```bash
git clone https://github.com/JYH1878/KimiCodeBar-Windows.git
cd KimiCodeBar-Windows
npm install
```

After installing dependencies, choose the command for your task.

| Task | Command | Result |
|---|---|---|
| Develop locally | `npm run tauri dev` | Starts the tray app with hot reload |
| Build the app and installer | `npx tauri build` | Writes the executable to `src-tauri/target/release/` and the installer to its `bundle/nsis/` subdirectory |
| Build only the executable | `npm run build:exe` | Produces `src-tauri/target/release/kimicodebar.exe`. Cargo runs offline and requires cached Rust dependencies |

## Tech stack

| Layer | Choice |
|---|---|
| Framework | Tauri 2 (tray, frameless panel, notifications, autostart, opener, global shortcut) |
| Backend | Rust: reqwest (native-tls), serde, tokio, keyring (Windows Credential Manager), tracing |
| Frontend | React 18 + TypeScript + Vite, i18next (zh/en), no heavy UI libraries |
| Persistence | SQLite (token ledger) + JSON (settings, quota history and scan cache) + Windows Credential Manager (API key, web refresh token) + DPAPI-encrypted file (OAuth) |
| Packaging | NSIS (per-user install, no admin) + portable zip |

## Engineering & quality

- **Automated checks** run on pushes to `main` and pull requests. [CI](.github/workflows/ci.yml) runs `npm run lint` (ESLint and repository checks), builds and tests the frontend, and runs Rust formatting checks, Clippy and Rust tests. See the [local commands](CONTRIBUTING.md) and [CI results](https://github.com/JYH1878/KimiCodeBar-Windows/actions/workflows/ci.yml).
- **[Repository checks](scripts/repository.test.mjs)** cover version and lockfile consistency, draft release settings, pinned GitHub Actions, the Windows icon and integrity attributes for external website resources.
- **Regression tests** cover API parsing, refresh fault isolation, local log deduplication, upgrades and fullscreen detection in Rust. Vitest uses Rust serialization fixtures to check React components, IPC wrappers and type contracts.
- **Dependabot**: weekly PRs for npm / cargo / GitHub Actions updates
- **Releases** start when a maintainer pushes a `v*` tag. The [release workflow](.github/workflows/release.yml) checks the tag against the project version, builds and verifies the NSIS installer and portable ZIP, and uploads both to a draft for manual review and publication.

## Contributing

Issues and PRs are welcome — please read [CONTRIBUTING.md](CONTRIBUTING.md) first. When reporting a bug, attach a diagnostics file from the app (Settings → Diagnostics & Logs).

## Acknowledgments

This project's behavior and API details (device flow, edge cases in usage parsing) were informed by:

- [xifandev/KimiCodeBar](https://github.com/xifandev/KimiCodeBar) — the original macOS app (MIT license) and the inspiration for this project; its [official site](https://xifandev.github.io/KimiCodeBar/) and repo description now point Windows users to this project
- [Golden0Voyager/kimi-code-usage](https://github.com/Golden0Voyager/kimi-code-usage) — Kimi Code usage CLI (Python), used as a reference
- [Javis603/token-monitor](https://github.com/Javis603/token-monitor) — reference for the web console's monthly usage API

## License

[MIT](LICENSE) © 2026 xifandev, JYH1878
