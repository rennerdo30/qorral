//! The QEMU installation Qorral drives, hardware acceleration detection,
//! managed runtime location, and User PATH helpers.

use crate::process::run_with_timeout;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Per-user Qorral application data folder (`%LOCALAPPDATA%\Qorral` on Windows).
/// Note: `QORRAL_HOME` overrides only the VM library, not the managed runtime
/// or settings unless overridden explicitly via `QORRAL_QEMU`.
pub fn app_data_dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    };
    base.unwrap_or_else(|| PathBuf::from(".")).join("Qorral")
}

/// Where Qorral found the active QEMU installation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QemuSource {
    Env,
    Bundled,
    Managed,
    Path,
}

impl QemuSource {
    pub fn label(self) -> &'static str {
        match self {
            QemuSource::Env => "QORRAL_QEMU",
            QemuSource::Bundled => "bundled",
            QemuSource::Managed => "managed",
            QemuSource::Path => "PATH",
        }
    }
}

#[derive(Clone, Debug)]
pub struct QemuInstall {
    /// Folder with `qemu-system-x86_64` and `qemu-img`.
    pub dir: PathBuf,
    /// Folder with the firmware (`share/`).
    pub share: PathBuf,
}

fn exe(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
}

impl QemuInstall {
    /// Where Qorral's auto-installer stores the managed QEMU runtime.
    pub fn managed_dir() -> PathBuf {
        app_data_dir().join("qemu")
    }

    /// Looks in order at: `QORRAL_QEMU`, a `qemu` folder next to Qorral's own
    /// executable (bundled/portable layout), Qorral's managed runtime folder
    /// (`%LOCALAPPDATA%\Qorral\qemu`), then every folder on `PATH`.
    pub fn find() -> Option<QemuInstall> {
        Self::find_with_source().map(|(q, _)| q)
    }

    pub fn find_with_source() -> Option<(QemuInstall, QemuSource)> {
        if let Some(d) = std::env::var_os("QORRAL_QEMU")
            && let Some(q) = Self::at(&PathBuf::from(d))
        {
            return Some((q, QemuSource::Env));
        }
        if let Ok(me) = std::env::current_exe()
            && let Some(d) = me.parent()
            && let Some(q) = Self::at(&d.join("qemu"))
        {
            return Some((q, QemuSource::Bundled));
        }
        if let Some(q) = Self::at(&Self::managed_dir()) {
            return Some((q, QemuSource::Managed));
        }
        if let Some(path) = std::env::var_os("PATH") {
            for d in std::env::split_paths(&path) {
                if let Some(q) = Self::at(&d) {
                    return Some((q, QemuSource::Path));
                }
            }
        }
        None
    }

    pub fn at(dir: &Path) -> Option<QemuInstall> {
        if !dir.join(exe("qemu-system-x86_64")).is_file() {
            return None;
        }
        let share = [dir.join("share"), dir.join("../share/qemu"), PathBuf::from("/usr/share/qemu")]
            .into_iter()
            .find(|s| s.is_dir())?;
        Some(QemuInstall { dir: dir.to_path_buf(), share })
    }

    pub fn system(&self) -> PathBuf {
        self.dir.join(exe("qemu-system-x86_64"))
    }
    pub fn img(&self) -> PathBuf {
        self.dir.join(exe("qemu-img"))
    }
    pub fn firmware_code(&self) -> Option<PathBuf> {
        [
            self.share.join("edk2-x86_64-code.fd"),
            PathBuf::from("/usr/share/OVMF/OVMF_CODE.fd"),
            PathBuf::from("/usr/share/OVMF/OVMF_CODE_4M.fd"),
            PathBuf::from("/usr/share/edk2/ovmf/OVMF_CODE.fd"),
        ]
        .into_iter()
        .find(|p| p.is_file())
    }
    /// The UEFI variable store template, copied per VM.
    pub fn firmware_vars(&self) -> Option<PathBuf> {
        [
            self.share.join("edk2-i386-vars.fd"),
            self.share.join("edk2-x86_64-vars.fd"),
            PathBuf::from("/usr/share/OVMF/OVMF_VARS.fd"),
            PathBuf::from("/usr/share/OVMF/OVMF_VARS_4M.fd"),
            PathBuf::from("/usr/share/edk2/ovmf/OVMF_VARS.fd"),
        ]
        .into_iter()
        .find(|p| p.is_file())
    }

    /// Whether windowless GL displays can work. On Windows they need an EGL
    /// library next to QEMU (ANGLE's `libEGL.dll` + `libGLESv2.dll`); without
    /// one, older builds crash at start. Elsewhere the system provides EGL.
    pub fn has_egl(&self) -> bool {
        if cfg!(windows) {
            self.dir.join("libEGL.dll").is_file() && self.dir.join("libGLESv2.dll").is_file()
        } else {
            true
        }
    }

    /// Whether this build can share host folders (our virtio-fs device and
    /// its file-server library next to QEMU).
    pub fn has_fs_server(&self) -> bool {
        let lib = if cfg!(windows) {
            "qorral_fs.dll"
        } else if cfg!(target_os = "macos") {
            "libqorral_fs.dylib"
        } else {
            "libqorral_fs.so"
        };
        self.dir.join(lib).is_file()
    }

    /// `QEMU emulator version 11.1.90` → `11.1.90`.
    pub fn version(&self) -> Option<String> {
        let mut c = Command::new(self.system());
        c.arg("--version");
        let out = run_with_timeout(c, Duration::from_secs(20)).ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        parse_version(&text)
    }

    /// Display backends this build offers (`-display help`).
    pub fn displays(&self) -> Vec<String> {
        let mut c = Command::new(self.system());
        c.args(["-display", "help"]);
        match run_with_timeout(c, Duration::from_secs(20)) {
            Ok(out) => parse_displays(&String::from_utf8_lossy(&out.stdout)),
            Err(_) => Vec::new(),
        }
    }
}

// ---------- Hardware Acceleration Detection ----------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccelStatus {
    /// `"whpx"`, `"hvf"`, or `"kvm"`.
    pub name: &'static str,
    pub available: bool,
    pub detail: String,
    pub fix_hint: Option<String>,
}

/// Checks whether the host's hardware virtualization accelerator is actually
/// enabled and usable by the current user (no elevation needed).
pub fn check_accel() -> AccelStatus {
    #[cfg(windows)]
    {
        win_accel::check()
    }
    #[cfg(target_os = "macos")]
    {
        let mut c = Command::new("sysctl");
        c.args(["-n", "kern.hv_support"]);
        let ok = run_with_timeout(c, Duration::from_secs(5))
            .ok()
            .is_some_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "1");
        if ok {
            AccelStatus {
                name: "hvf",
                available: true,
                detail: "Apple Hypervisor.framework is available".into(),
                fix_hint: None,
            }
        } else {
            AccelStatus {
                name: "hvf",
                available: false,
                detail: "Hypervisor.framework is not supported on this Mac".into(),
                fix_hint: Some("Virtualization requires a Mac with Hypervisor.framework support".into()),
            }
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let kvm = Path::new("/dev/kvm");
        if !kvm.exists() {
            return AccelStatus {
                name: "kvm",
                available: false,
                detail: "/dev/kvm not found".into(),
                fix_hint: Some("Enable Intel VT-x / AMD-V in BIOS/UEFI and load the kvm kernel module".into()),
            };
        }
        match std::fs::OpenOptions::new().read(true).write(true).open(kvm) {
            Ok(_) => AccelStatus { name: "kvm", available: true, detail: "KVM is ready".into(), fix_hint: None },
            Err(_) => AccelStatus {
                name: "kvm",
                available: false,
                detail: "No permission to open /dev/kvm".into(),
                fix_hint: Some("Run: sudo usermod -aG kvm $USER  (then log out and back in)".into()),
            },
        }
    }
}

#[cfg(windows)]
mod win_accel {
    use super::AccelStatus;
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    // WHvCapabilityCodeHypervisorPresent = 0x00000000
    type WhvGetCapabilityFn = unsafe extern "system" fn(u32, *mut c_void, u32, *mut u32) -> i32;

    pub fn check() -> AccelStatus {
        let dll: Vec<u16> = "WinHvPlatform.dll\0".encode_utf16().collect();
        // SAFETY: dynamically probing WinHvPlatform.dll without linking it;
        // the library handle is freed before returning.
        unsafe {
            let h = LoadLibraryW(dll.as_ptr());
            if h.is_null() {
                return AccelStatus {
                    name: "whpx",
                    available: false,
                    detail: "Windows Hypervisor Platform is not enabled".into(),
                    fix_hint: Some(
                        "Run `qorral setup --enable-accel` (or enable 'Windows Hypervisor Platform' in Windows Features and restart)".into(),
                    ),
                };
            }
            let proc = GetProcAddress(h, c"WHvGetCapability".as_ptr().cast());
            let mut present: u32 = 0;
            let mut written: u32 = 0;
            let ok = if let Some(p) = proc {
                let f: WhvGetCapabilityFn = std::mem::transmute(p);
                let hr = f(0, (&mut present as *mut u32).cast(), 4, &mut written);
                hr >= 0 && present != 0
            } else {
                false
            };
            FreeLibrary(h);
            if ok {
                AccelStatus {
                    name: "whpx",
                    available: true,
                    detail: "Windows Hypervisor Platform is enabled".into(),
                    fix_hint: None,
                }
            } else {
                AccelStatus {
                    name: "whpx",
                    available: false,
                    detail: "Windows Hypervisor Platform is installed, but the hypervisor is not active".into(),
                    fix_hint: Some(
                        "Enable virtualization (VT-x / AMD-V) in BIOS/UEFI or run `qorral setup --enable-accel` and restart Windows".into(),
                    ),
                }
            }
        }
    }
}

// ---------- User PATH Helpers (Arbitrary Length, Zero Truncation) ----------

fn norm_path_entry(s: &str, windows_rules: bool) -> String {
    let mut t = s.trim().trim_matches('"').to_string();
    if windows_rules {
        t = t.replace('/', "\\");
        while t.len() > 3 && t.ends_with('\\') {
            t.pop();
        }
        t.to_ascii_lowercase()
    } else {
        while t.len() > 1 && t.ends_with('/') {
            t.pop();
        }
        t
    }
}

/// Checks whether `dir` is already present in a semicolon/colon-separated PATH string.
pub fn path_contains(path_value: &str, dir: &str, sep: char, windows_rules: bool) -> bool {
    let want = norm_path_entry(dir, windows_rules);
    if want.is_empty() {
        return false;
    }
    path_value.split(sep).any(|entry| norm_path_entry(entry, windows_rules) == want)
}

/// Appends `dir` to `path_value` if not already present. Returns `(new_value, changed)`.
pub fn path_add(path_value: &str, dir: &str, sep: char, windows_rules: bool) -> (String, bool) {
    let clean = dir.trim().trim_matches('"');
    if clean.is_empty() || path_contains(path_value, clean, sep, windows_rules) {
        return (path_value.to_string(), false);
    }
    let sep_s = sep.to_string();
    let trimmed = path_value.trim_end_matches(sep);
    if trimmed.is_empty() { (clean.to_string(), true) } else { (format!("{trimmed}{sep_s}{clean}"), true) }
}

/// Removes every occurrence of `dir` from `path_value`. Returns `(new_value, changed)`.
pub fn path_remove(path_value: &str, dir: &str, sep: char, windows_rules: bool) -> (String, bool) {
    let want = norm_path_entry(dir, windows_rules);
    if want.is_empty() {
        return (path_value.to_string(), false);
    }
    let mut kept = Vec::new();
    let mut changed = false;
    for entry in path_value.split(sep) {
        if entry.trim().is_empty() {
            continue;
        }
        if norm_path_entry(entry, windows_rules) == want {
            changed = true;
        } else {
            kept.push(entry);
        }
    }
    if !changed {
        return (path_value.to_string(), false);
    }
    let sep_s = sep.to_string();
    (kept.join(&sep_s), true)
}

/// Checks whether `dir` is present in the persistent User PATH (`HKCU\Environment\Path`
/// on Windows, or the current `PATH` environment variable elsewhere).
pub fn user_path_contains(dir: &Path) -> bool {
    #[cfg(windows)]
    {
        win_path::read_user_path().is_ok_and(|p| path_contains(&p, &dir.to_string_lossy(), ';', true))
    }
    #[cfg(not(windows))]
    {
        std::env::var("PATH").is_ok_and(|p| path_contains(&p, &dir.to_string_lossy(), ':', false))
    }
}

/// Adds `dir` to the persistent User PATH (`HKCU\Environment\Path` on Windows)
/// and notifies Windows shells via `WM_SETTINGCHANGE`. Returns `Ok(true)` if modified.
#[cfg(windows)]
pub fn add_to_user_path(dir: &Path) -> Result<bool, String> {
    let current = win_path::read_user_path()?;
    let (next, changed) = path_add(&current, &dir.to_string_lossy(), ';', true);
    if changed {
        win_path::write_user_path(&next)?;
    }
    Ok(changed)
}

/// Removes `dir` from the persistent User PATH (`HKCU\Environment\Path` on Windows)
/// and notifies Windows shells via `WM_SETTINGCHANGE`. Returns `Ok(true)` if modified.
#[cfg(windows)]
pub fn remove_from_user_path(dir: &Path) -> Result<bool, String> {
    let current = win_path::read_user_path()?;
    let (next, changed) = path_remove(&current, &dir.to_string_lossy(), ';', true);
    if changed {
        win_path::write_user_path(&next)?;
    }
    Ok(changed)
}

#[cfg(windows)]
mod win_path {
    use std::ptr;
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
        RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: handle opened by RegOpenKeyExW.
                unsafe { RegCloseKey(self.0) };
            }
        }
    }

    pub fn read_user_path() -> Result<String, String> {
        let sub = wide("Environment");
        let val = wide("Path");
        // SAFETY: dynamically sized query for HKCU\Environment\Path (supports arbitrarily long PATH).
        unsafe {
            let mut hkey: HKEY = ptr::null_mut();
            let rc = RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey);
            if rc != 0 {
                return Err(format!("cannot open HKCU\\Environment (error {rc})"));
            }
            let _k = Key(hkey);
            let mut kind: REG_VALUE_TYPE = 0;
            let mut bytes: u32 = 0;
            let rc = RegQueryValueExW(hkey, val.as_ptr(), ptr::null_mut(), &mut kind, ptr::null_mut(), &mut bytes);
            if rc == ERROR_FILE_NOT_FOUND {
                return Ok(String::new());
            }
            if rc != 0 {
                return Err(format!("cannot query HKCU\\Environment\\Path (error {rc})"));
            }
            if kind != REG_SZ && kind != REG_EXPAND_SZ {
                return Err(format!("unexpected registry value type {kind} for HKCU\\Environment\\Path"));
            }
            let mut buf = vec![0u16; (bytes as usize).div_ceil(2) + 1];
            let mut actual_bytes = (buf.len() * 2) as u32;
            let rc = RegQueryValueExW(
                hkey,
                val.as_ptr(),
                ptr::null_mut(),
                &mut kind,
                buf.as_mut_ptr().cast(),
                &mut actual_bytes,
            );
            if rc != 0 {
                return Err(format!("cannot read HKCU\\Environment\\Path (error {rc})"));
            }
            let units = (actual_bytes as usize / 2).min(buf.len());
            let end = buf[..units].iter().position(|&c| c == 0).unwrap_or(units);
            Ok(String::from_utf16_lossy(&buf[..end]))
        }
    }

    pub fn write_user_path(value: &str) -> Result<(), String> {
        let sub = wide("Environment");
        let val = wide("Path");
        let data = wide(value);
        // SAFETY: writes UTF-16 NUL-terminated REG_EXPAND_SZ and broadcasts WM_SETTINGCHANGE.
        unsafe {
            let mut hkey: HKEY = ptr::null_mut();
            let rc = RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_SET_VALUE, &mut hkey);
            if rc != 0 {
                return Err(format!("cannot open HKCU\\Environment for writing (error {rc})"));
            }
            let _k = Key(hkey);
            let byte_len = (data.len() * 2) as u32;
            let rc = RegSetValueExW(hkey, val.as_ptr(), 0, REG_EXPAND_SZ, data.as_ptr().cast(), byte_len);
            if rc != 0 {
                return Err(format!("cannot write HKCU\\Environment\\Path (error {rc})"));
            }
            let env = wide("Environment");
            let mut _res: usize = 0;
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                env.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                5000,
                &mut _res,
            );
            Ok(())
        }
    }
}

/// The refresh rate (Hz) a guest display reports: `QORRAL_REFRESH_HZ` when set, else the highest
/// among the monitors attached to the desktop, if known.
pub fn max_refresh_hz() -> Option<u32> {
    std::env::var("QORRAL_REFRESH_HZ")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|hz| (24..=1000).contains(hz))
        .or_else(monitor_refresh_hz)
}

#[cfg(windows)]
fn monitor_refresh_hz() -> Option<u32> {
    use windows_sys::Win32::Graphics::Gdi::{
        DEVMODEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISPLAY_DEVICEW, ENUM_CURRENT_SETTINGS, EnumDisplayDevicesW,
        EnumDisplaySettingsW,
    };
    let mut best = None;
    for i in 0.. {
        // SAFETY: zeroed out-structs with their size set, as the API requires.
        let mut dev: DISPLAY_DEVICEW = unsafe { std::mem::zeroed() };
        dev.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
        if unsafe { EnumDisplayDevicesW(std::ptr::null(), i, &mut dev, 0) } == 0 {
            break;
        }
        if dev.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP == 0 {
            continue;
        }
        let mut mode: DEVMODEW = unsafe { std::mem::zeroed() };
        mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        // SAFETY: the device name comes from EnumDisplayDevicesW (null-terminated).
        if unsafe { EnumDisplaySettingsW(dev.DeviceName.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode) } != 0
            && mode.dmDisplayFrequency > 1
        {
            best = best.max(Some(mode.dmDisplayFrequency));
        }
    }
    best
}

#[cfg(not(windows))]
fn monitor_refresh_hz() -> Option<u32> {
    None
}

pub fn parse_version(text: &str) -> Option<String> {
    let line = text.lines().find(|l| l.contains("version"))?;
    line.split_whitespace().skip_while(|w| *w != "version").nth(1).map(|v| v.trim_end_matches(',').to_string())
}

pub fn parse_displays(text: &str) -> Vec<String> {
    text.lines()
        .skip_while(|l| !l.to_ascii_lowercase().contains("display backend"))
        .skip(1)
        .map(str::trim)
        .take_while(|l| !l.is_empty())
        .filter(|l| l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_version_and_display_list() {
        assert_eq!(parse_version("QEMU emulator version 11.1.90\nCopyright (c) 2003-2026").as_deref(), Some("11.1.90"));
        assert_eq!(parse_version("garbage"), None);
        let help =
            "Available display backend types:\nnone\nsdl\negl-headless\ncurses\ndbus\n\nSome display backends support";
        assert_eq!(parse_displays(help), ["none", "sdl", "egl-headless", "curses", "dbus"]);
    }

    #[test]
    fn path_helpers_deduplicate_preserve_long_paths_and_remove_cleanly() {
        // Long PATH (> 4096 chars, where NSIS ReadRegStr would silently truncate)
        let long_prefix: String =
            (0..120).map(|i| format!(r"C:\SomeVeryLongToolFolder\EntryNumber{i:03}")).collect::<Vec<_>>().join(";");
        assert!(long_prefix.len() > 4096);
        let qdir = r"C:\Users\alice\AppData\Local\Programs\Qorral";

        let (added, changed) = path_add(&long_prefix, qdir, ';', true);
        assert!(changed);
        assert!(added.len() > long_prefix.len());
        assert!(path_contains(&added, qdir, ';', true));
        assert!(path_contains(&added, r"c:\users\alice\appdata\local\programs\qorral\", ';', true));

        // Idempotent add
        let (again, changed2) = path_add(&added, r"C:\Users\Alice\AppData\Local\Programs\Qorral\", ';', true);
        assert!(!changed2);
        assert_eq!(again, added);

        // Clean remove restores the exact prefix
        let (removed, changed3) = path_remove(&added, qdir, ';', true);
        assert!(changed3);
        assert_eq!(removed, long_prefix);
        assert!(!path_contains(&removed, qdir, ';', true));

        // Preserves %USERPROFILE% entries untouched
        let (with_var, _) = path_add(r"%USERPROFILE%\.cargo\bin", qdir, ';', true);
        assert_eq!(with_var, format!(r"%USERPROFILE%\.cargo\bin;{qdir}"));
        let (back, _) = path_remove(&with_var, qdir, ';', true);
        assert_eq!(back, r"%USERPROFILE%\.cargo\bin");
    }
}
