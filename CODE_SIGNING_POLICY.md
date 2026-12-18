# Code Signing Policy

This document describes how KimiCodeBar for Windows signs and distributes its release artifacts.

**Status: Application pending** — this project has applied to the [SignPath Foundation](https://signpath.org/) free code signing program for open-source projects. Until approved, releases remain unsigned (`Get-AuthenticodeSignature` reports `NotSigned`; last verified on 2026-12-11 for the NSIS installer and both copies of `kimicodebar.exe`).

## What will be signed

- Windows installer: `KimiCodeBar_<version>_x64-setup.exe` (NSIS, per-user install)
- Main executable: `kimicodebar.exe` — both the copy embedded in the NSIS installer and the copy inside `KimiCodeBar_<version>_x64-portable.zip`

Published on GitHub Releases: <https://github.com/JYH1878/KimiCodeBar-Windows/releases>

## Build and signing process

- All release artifacts are built from the public repository by GitHub Actions (`release.yml`), triggered by a version tag (`vX.Y.Z`).
- Only CI-built artifacts are submitted to SignPath for signing. Manually built or uploaded binaries are never signed.
- The private key is held by SignPath (HSM-backed). This repository never stores private keys, certificates, or API tokens for signing.
- Local builds stay unsigned (`--no-sign` or no `signCommand` configured in `src-tauri/tauri.conf.json`).

### Integration order after SignPath approval (sign first, hash last)

Signing changes file bytes, so **all signing must finish before `SHA256SUMS` is generated**:

1. Build the tagged commit in CI (`npm ci`, Rust toolchain, `tauri-action`).
2. Sign `kimicodebar.exe` **before** NSIS packaging embeds it, and sign `KimiCodeBar_<version>_x64-setup.exe` after `makensis`. Tauri invokes `bundle.windows.signCommand` for both the app binary and the NSIS installer; CI passes a signing-only config override (`-c <ci-signing-config>`) whose command calls the SignPath-approved client with `%1` as the target binary path. Each signing request requires explicit maintainer approval in SignPath.
3. Create `KimiCodeBar_<version>_x64-portable.zip` from the **signed** `src-tauri/target/release/kimicodebar.exe`.
4. Gate on signature validity in CI: `Get-AuthenticodeSignature` must return `Valid` for `KimiCodeBar_<version>_x64-setup.exe` and for `kimicodebar.exe` extracted from both the installer and the portable zip.
5. Generate `SHA256SUMS` over the final signed installer and portable zip bytes (`node scripts/release-checksums.mjs generate`), then independently re-verify (`node scripts/release-checksums.mjs verify`) before uploading all three files to the **draft** GitHub Release (`draft: true`).
6. Maintainer verifies the draft assets, checksums, and signatures before publishing. Checksum generation is not a substitute for code signing: SHA-256 detects corrupted or mismatched downloads against the release page, while Authenticode proves publisher identity.

## Download verification (current unsigned releases)

Every release publishes `SHA256SUMS` alongside the NSIS installer and portable zip. See [README.md](README.md#下载校验) / [README_EN.md](README_EN.md#download-verification) for `Get-FileHash`, `sha256sum -c`, and single-file verification commands.

## Re-application materials checklist (SignPath Foundation)

When renewing or following up the SignPath Foundation application, prepare:

- **Project repository**: <https://github.com/JYH1878/KimiCodeBar-Windows> (public, MIT license in `LICENSE`).
- **Project description & documentation**: `README.md` / `README_EN.md`, `docs/index.html`, `更新迭代计划书.md`.
- **Policy URLs**: this file (`CODE_SIGNING_POLICY.md`) and `PRIVACY.md` (no data leaves the machine unless requested by the user).
- **Build pipeline**: `.github/workflows/release.yml` (tag-triggered `v*`, actions pinned to 40-character commit SHAs, draft-only release uploads) and `.github/workflows/ci.yml`.
- **Artifact inventory**: `KimiCodeBar_<version>_x64-setup.exe` and `KimiCodeBar_<version>_x64-portable.zip` (`kimicodebar.exe`), plus `SHA256SUMS`.
- **Distribution channels**: GitHub Releases, Scoop bucket (`JYH1878/scoop-bucket`), winget (`JYH1878.KimiCodeBar`).
- **Maintainer & access control**: single maintainer `JYH1878` (author, reviewer, release approver, signing approver); MFA enforced on GitHub and SignPath accounts; no shared credentials.
- **Prior application context**: link or reference the previous SignPath Foundation application ID/date, state that the project is non-commercial open-source software, and note the current SmartScreen notice shown to users while unsigned.

## Roles (single-maintainer project)

- **Maintainer** (commit + release access): JYH1878 — creates release tags, triggers releases, approves every signing request.
- **Reviewer**: JYH1878 — all external pull requests are reviewed by the maintainer before merge.
- **Approver**: JYH1878 — each signing request requires explicit approval by the maintainer.

## Distribution channels

- GitHub Releases: <https://github.com/JYH1878/KimiCodeBar-Windows/releases>
- Scoop: <https://github.com/JYH1878/scoop-bucket> (portable build)
- winget: `JYH1878.KimiCodeBar` (installer build, major releases only)

## Privacy

This program does not transfer any information to other networked systems unless specifically requested by the user. See [PRIVACY.md](PRIVACY.md).
