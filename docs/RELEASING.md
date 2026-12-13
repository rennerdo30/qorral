# Releasing Qorral

CI builds and tests every platform package from a `v*` tag and creates a draft GitHub release. Tags containing `-` (for example `v0.1.0-beta.1`) become GitHub prereleases.

## Versions

One SemVer version governs the whole workspace under `[workspace.package]` in `Cargo.toml`.

- Prereleases look like `0.1.0-beta.1` (tag `v0.1.0-beta.1`).
- Stable releases look like `0.1.0` (tag `v0.1.0`) and rank above every `0.1.0-*` prerelease.

## Cutting a release

1. **Prepare the commit on `main`:**
   - bump `version` under `[workspace.package]` in `Cargo.toml` and refresh `Cargo.lock`;
   - move notes in [`CHANGELOG.md`](../CHANGELOG.md) into a `## X.Y.Z` section;
   - run `scripts/check.bat` and verify CI passes on `main`.
2. **Tag and push:**
   ```sh
   git tag -a v0.1.0-beta.1 -m "Qorral 0.1.0-beta.1"
   git push origin refs/tags/v0.1.0-beta.1
   ```
3. **Release workflow ([`.github/workflows/release.yml`](../.github/workflows/release.yml)):**
   - verifies the tag matches `Cargo.toml`;
   - **Windows x64:** builds `qorral.exe` and `qorral-gui.exe` with `-C target-feature=+crt-static`, generates `THIRD-PARTY-NOTICES.txt` via `cargo-about`, builds `qorral-<version>-windows-x64-setup.exe` (pinned NSIS 3.13) and `qorral-<version>-windows-x64.zip`, and runs `scripts/test-installer.ps1` (install, PATH verification, reinstall, locked-exe wait/refusal, uninstall + PATH cleanup);
   - **macOS (`arm64`, `x64`):** builds `Qorral.app` (containing both `qorral-gui` and `qorral`, app icon, `LICENSE.txt`, and `THIRD-PARTY-NOTICES.txt`), packages `.zip`, `.dmg`, and `.pkg` via `scripts/package-macos.py` (using `.github/workflows/macos-package.yml`), and runs `scripts/test-macos-installer.py` (checksums, bundle signature, DMG mount/install/uninstall, ZIP parity, PKG payload); also builds CLI `.tar.gz` archives;
   - **Linux (`x64`, `arm64`):** builds `qorral` and `qorral-gui` and archives `.tar.gz` with `LICENSE.txt` and `THIRD-PARTY-NOTICES.txt`;
   - writes one `SHA256SUMS.txt` over all packages and creates or refreshes the draft release.
4. **Publish the release** on GitHub once verified. Only published releases are visible to the in-app updater.

The Windows setup filename `qorral-<version>-windows-x64-setup.exe`, the macOS bundle archive `qorral-<version>-macos-<arch>.zip` (or `-macos-universal.zip`), and `SHA256SUMS.txt` are the contract with `qorral-update`.

## Managed QEMU runtime bundle (Windows)

Qorral's Windows auto-installer downloads `qorral-qemu-windows-x64.zip` and `SHA256SUMS.txt` from the latest published release of [`rennerdo30/winq-emu-qemu`](https://github.com/rennerdo30/winq-emu-qemu/releases), verifies its SHA-256, and extracts it atomically into `%LOCALAPPDATA%\Qorral\qemu`.

## Auto-updates

- Installed copies on Windows (`%LOCALAPPDATA%\Programs\Qorral`) and macOS (`/Applications/Qorral.app` or `~/Applications/Qorral.app`) check GitHub Releases once a day on a worker thread after the first frame (never in debug builds, `--smoke`, `--snapshot`, or when `QORRAL_NO_UPDATE` is set).
- Beta builds follow the `beta` channel by default; stable builds follow `stable`. Override via `qorral update channel <auto|stable|beta>` or `settings.json`.
- Installing an update downloads the platform package and `SHA256SUMS.txt`, checks the SHA-256 twice (in memory and on disk), and hands off replacement before exiting:
  - **Windows:** launches `qorral-<version>-windows-<arch>-setup.exe /S /UPDATE`, which replaces the binaries and relaunches `qorral-gui.exe`.
  - **macOS:** unpacks `qorral-<version>-macos-<arch>.zip` with `ditto`, verifies `CFBundleIdentifier` (`dev.renner.qorral`) and `codesign --verify --strict --deep`, atomically swaps `Qorral.app` with rollback on error, and relaunches via `open`.

## Building packages locally

- **Windows:** `scripts\package.bat -FetchNsis` builds the static-CRT release binaries, NSIS setup, portable zip, and `SHA256SUMS.txt` into `artifacts\installer` without installing anything or modifying `PATH`. Never run `scripts\test-installer.ps1` on a real machine (it refuses to run outside GitHub Actions).
- **macOS:** `python3 scripts/package-macos.py` builds `Qorral.app`, `.zip`, `.dmg`, `.pkg`, and `SHA256SUMS.txt` into `artifacts/macos` (ad-hoc signed unless `MACOS_SIGN_IDENTITY` / `MACOS_INSTALLER_SIGN_IDENTITY` are set). Verify safely in an isolated directory with `python3 scripts/test-macos-installer.py --version <ver> --arch arm64 --sandbox-dir /tmp/qorral-sandbox`.
