# Qorral

A fast virtual machine manager for Windows, Linux and macOS, built on QEMU.

> **Status: first public beta (`0.1.0-beta.4`).** Ready to install and try; expect rapid iteration before 1.0.

- **Every machine at a glance:** live guest screens, state and hardware on one screen, plus a natural-language intent bar (`fedora 16gb vulkan`, `start arch`).
- **Made for speed:** the window paints its first frame in about 20–30 ms, draws only what changed, and idles at zero CPU. A remote desktop mode switches to CPU rendering, no motion and damage-only updates.
- **GUI and CLI in one:** everything the app does, `qorral <command>` does too, with `--json` output and stable exit codes for scripts and other applications.
- **A console fast enough for games:** a running machine's screen goes from the guest's GPU memory to the window with no copy, and presents the moment the guest flips. Over remote desktop it switches to shared memory and the CPU.
- **Zero-hassle setup & auto-updates:** the Windows installer adds `qorral` to your `PATH`, downloads and verifies Qorral's QEMU runtime automatically, detects hardware acceleration (`WHPX` / `KVM` / `HVF`), and keeps installed copies up to date from GitHub Releases.
- **Sandboxes & shared folders:** freeze stopped VMs into read-only bases, run disposable copy-on-write sandboxes deleted on exit, and share host folders via `virtio-fs`.

## Install

Download the latest release from [GitHub Releases](https://github.com/rennerdo30/qorral/releases):

- **Windows (recommended):** run `qorral-<version>-windows-x64-setup.exe` (per-user install, no administrator rights needed).
  - Installs `qorral` (CLI) and `qorral-gui` (desktop app) into `%LOCALAPPDATA%\Programs\Qorral`.
  - Automatically adds `qorral` to your user `PATH`.
  - Automatically downloads and SHA-256 verifies Qorral's QEMU runtime into `%LOCALAPPDATA%\Qorral\qemu`.
  - Checks for updates daily (`Ctrl+Shift+U`, top-bar pill, or `qorral update install`).
- **Windows (portable):** unpack `qorral-<version>-windows-x64.zip` and run `qorral setup` (add `--add-path` to register the folder on your user `PATH`).
- **macOS (Apple Silicon & Intel):**
  - Open `qorral-<version>-macos-<arch>.dmg` and drag `Qorral.app` to `Applications`, run `qorral-<version>-macos-<arch>.pkg`, or unpack `qorral-<version>-macos-<arch>.zip`.
  - `Qorral.app` bundles both `qorral-gui` and the `qorral` CLI (`Qorral.app/Contents/MacOS/qorral`). Installed copies in `/Applications` or `~/Applications` check for updates daily and self-update atomically.
  - CLI `.tar.gz` archives are also published; run `qorral setup` to install/check QEMU and Hypervisor.framework (`HVF`).
- **Linux:** unpack the `.tar.gz` archive, place `qorral` and `qorral-gui` on your `PATH`, and run `qorral setup` to check/install QEMU and hardware acceleration (`KVM`).

## Quick start

```sh
qorral setup                                 # check or auto-install QEMU runtime and dependencies
qorral host                                  # QEMU build, accelerator, PATH and library location
qorral create fedora --iso Fedora.iso        # disk, UEFI store and settings
qorral start fedora --window                 # or headless, with --minutes N as a time limit
qorral list --json
qorral screenshot fedora screen.png
qorral stop fedora                           # ACPI shutdown; --force ends QEMU at once
qorral update check                          # check for a newer Qorral release
```

Exit codes: `0` done, `1` failed, `2` usage error, `3` no such machine, `4` timed out.

## Display latency

The time from a guest frame reaching Qorral to that frame being on screen, measured per frame with `QORRAL_TRACE=1`. The setup: a Windows 11 guest at 1920×1080 on a current desktop GPU, with a full-screen GPU benchmark running in the guest unless noted otherwise.

| Path | Median | 99th percentile |
|---|---|---|
| Zero copy, composed on a compute queue (default) | 0.6–1.3 ms | 4.6–7.5 ms |
| Zero copy, composed on the graphics queue | 1.5 ms | 7.3 ms |
| Zero copy, 1280×800, lighter guest scene (graphics queue) | 0.34 ms | 2.1 ms |
| Remote desktop: shared memory, drawn on the CPU (about 100 frames/s) | 1.6–1.9 ms | 4.3–5.4 ms |

The targets are under 10 ms always, under 5 ms typically, and 1 ms as the stretch goal. Every path stays under 10 ms. The slowest frames come from the guest's own GPU work competing for the GPU. QEMU adds about 0.5–0.7 ms from the guest's flip to Qorral, and input reaches the guest in about 0.2 ms.

## Build from source

See [docs/BUILD.md](docs/BUILD.md) and [docs/RELEASING.md](docs/RELEASING.md). The toolchain is pinned in `rust-toolchain.toml`.

```sh
scripts/run.bat                 # Windows (scripts/run.sh on macOS and Linux)
scripts/check.bat               # fmt, clippy -D warnings, unit tests
scripts/snapshot.bat --demo     # render the UI offscreen to artifacts/snapshot.png
scripts/package.bat             # build Windows setup + portable zip locally
```

## Licence

MIT. QEMU is a separate program under its own licence (GPL-2.0); Qorral starts it as a process and does not link it.
