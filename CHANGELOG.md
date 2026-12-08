# Changelog

## Unreleased

## 0.1.0-beta.4

- **Fixed: copy and paste in the intent bar.** Ctrl+V and Shift+Insert paste the clipboard into the bar, Ctrl+C and Ctrl+Insert copy its text, and Ctrl+X cuts it. Before, every Ctrl shortcut except Ctrl+K was ignored there.

## 0.1.0-beta.3

Taskbar and Alt+Tab icon fix on Windows.

- **Taskbar & Alt+Tab icon:** Qorral now sets both the small window icon and the DPI-scaled big taskbar icon (`WM_SETICON` `ICON_BIG`) on startup, on DPI changes, and on pop-out console windows, and the Windows installer notifies Explorer (`SHChangeNotify`) to clear cached icons on upgrade.

## 0.1.0-beta.2

Proper native Windows installer styling, accurate disk-space reporting, and a new SVG-based Qorral logo.

- **Windows installer (native MUI2):** removed the forced Win32 dark-mode hack so all installer controls, checkboxes, buttons, and text render crisply with native Windows styling and clean light-mode artwork.
- **Accurate installer space required:** Components page now reports real disk sizes for Qorral (~4.5 MB) and the optional QEMU runtime (~190 MB) instead of `0.0 KB`.
- **New SVG app logo:** designed a dedicated geometric SVG mark (`assets/logo/qorral-icon.svg`) and updated the embedded executable icon, window icon, and installer artwork to use it.

## 0.1.0-beta.1

The first public beta of Qorral: install, set up QEMU automatically, and run virtual machines from the GUI or CLI.

- **Windows installer and automatic PATH setup:** per-user NSIS setup (`qorral-0.1.0-beta.1-windows-x64-setup.exe`, no administrator rights required) installs `qorral.exe` and `qorral-gui.exe`, adds `qorral` to your user `PATH` automatically, creates a Start menu shortcut, and cleans up everything cleanly on uninstall. Portable `.zip` (Windows) and `.tar.gz` (macOS arm64/x64, Linux x64/arm64) archives are also included.
- **Automatic dependency installation:** on Windows, the installer (and `qorral setup` / the in-app **Install QEMU** banner) automatically downloads and SHA-256 verifies Qorral's prebuilt QEMU runtime (`qemu-system-x86_64`, `qemu-img`, virgl/Venus GPU acceleration, ANGLE EGL, `qorral_fs.dll`, and UEFI firmware) into `%LOCALAPPDATA%\Qorral\qemu`. Hardware acceleration (`WHPX` / `KVM` / `HVF`) is detected automatically, with a one-click prompt to enable Windows Hypervisor Platform when it is off.
- **Built-in auto-updater:** installed Windows copies check GitHub Releases once a day on a background worker (beta builds follow the beta channel; stable builds follow stable), verify every download against `SHA256SUMS.txt`, and update in place with `Ctrl+Shift+U`, the top-bar update pill, or `qorral update install`.
- **Stage, dock, and intent bar UI:** Windows 11 custom title row with Snap Layouts, live guest screen thumbnails, stage glow, details drawer with exact QEMU commands, and natural-language intent bar (`fedora 16gb vulkan`, `start arch`, `check for updates`, `install qemu`).
- **Low-latency embedded guest console:** zero-copy Vulkan scanout compositing on Windows (under 1.5 ms median display latency), pop-out console windows, mouse capture (`Ctrl+Alt+G`), guest audio, and automatic CPU shared-memory fallback in Remote Desktop sessions.
- **Full CLI with `--json` output:** `list`, `info`, `create`, `adopt`, `start`, `stop`, `screenshot`, `keys`, `latency`, `exec`, `delete`, `share`, `base`, `sandbox`, `host`, `setup`, `update`, and `presets`.
- **Disposable sandboxes and host folder sharing:** freeze any stopped machine into a read-only base (`qorral base freeze`), launch disposable copy-on-write sandboxes deleted on exit (`qorral sandbox run`), and share host folders over `virtio-fs` (`qorral share add`).

**Known limits:**
- The Windows installer is not Authenticode-signed yet, so Windows SmartScreen warns on first run.
- The macOS archives are unsigned, so Gatekeeper prompts on first run.
- Self-update runs automatically on installed Windows copies; macOS and Linux report new versions and link to GitHub Releases.
