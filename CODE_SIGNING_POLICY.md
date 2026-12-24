# Code Signing Policy

This document describes how KimiCodeBar for Windows signs and distributes its release artifacts.

**Current signing status** — The [v1.14.0 release build](https://github.com/JYH1878/KimiCodeBar-Windows/actions/runs/51625285211) reported `NotSigned` for the Windows installer and the standalone executable. The project plans to use the [SignPath Foundation](https://signpath.org/) open-source program once approved.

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
5. Generate `SHA256SUMS` over the final signed installer and portable zip bytes (`node scripts/release-checksums.mjs generate`), then independently re-verify (`node scripts/release-checksums.mjs verify`) before publishing. Keep the manifest in the build workspace and attach only the installer and portable ZIP to the **draft** GitHub Release (`draft: true`).
6. Maintainer verifies the draft assets, checksums, and signatures before publishing. Checksum generation is not a substitute for code signing: SHA-256 detects corrupted or mismatched downloads against the release page, while Authenticode proves publisher identity.

## Download verification (current unsigned releases)

GitHub displays the SHA-256 digest next to each release asset. See [README.md](README.md#下载校验) / [README_EN.md](README_EN.md#download-verification) for verification with `Get-FileHash`.

## Re-application materials checklist (SignPath Foundation)

When renewing or following up the SignPath Foundation application, prepare:

- **Project repository**: <https://github.com/JYH1878/KimiCodeBar-Windows> (public, MIT license in `LICENSE`).
- **Project documentation** includes [README.md](README.md), [README_EN.md](README_EN.md) and the [project website](https://jyh1878.github.io/KimiCodeBar-Windows/).
- **Policies** include this document and [PRIVACY.md](PRIVACY.md).
- **Build pipeline**: `.github/workflows/release.yml` (tag-triggered `v*`, actions pinned to 40-character commit SHAs, draft-only release uploads) and `.github/workflows/ci.yml`.
- **Artifact inventory**: `KimiCodeBar_<version>_x64-setup.exe` and `KimiCodeBar_<version>_x64-portable.zip` (`kimicodebar.exe`).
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
- WinGet distributes the installer as `JYH1878.KimiCodeBar`. New versions appear after catalog review and publication.

## Privacy

The app contacts configured providers for authentication and usage information and checks GitHub for updates. See [PRIVACY.md](PRIVACY.md) for network destinations and local storage.
