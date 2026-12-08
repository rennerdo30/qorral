//! In-app updates and dependency auto-installers.
//!
//! All network, file, and system operations here are blocking and run on
//! worker threads (or from the CLI). Nothing runs on the UI thread.

#[cfg(windows)]
use qorral_core::host::QemuInstall;
use qorral_core::host::app_data_dir;
use qorral_update::{Candidate, Channel, RuntimeProgress, Version};
use std::panic::{AssertUnwindSafe, catch_unwind};
#[cfg(windows)]
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Whether this copy was installed by the Windows NSIS setup (and so can
/// update itself via `/S /UPDATE`). Portable copies and dev builds only report.
pub fn installed() -> bool {
    #[cfg(windows)]
    {
        let Ok(exe) = std::env::current_exe() else { return false };
        let Some(dir) = exe.parent() else { return false };
        if is_installer_dir(dir) {
            return true;
        }
        std::env::var_os("LOCALAPPDATA").is_some_and(|local| {
            let default = PathBuf::from(local).join("Programs").join("Qorral");
            dir.to_string_lossy().eq_ignore_ascii_case(&default.to_string_lossy())
        })
    }
    #[cfg(not(windows))]
    false
}

#[cfg(windows)]
fn is_installer_dir(dir: &Path) -> bool {
    let ini = dir.join(".renner-install.ini");
    std::fs::read_to_string(&ini).ok().is_some_and(|s| s.lines().any(|l| l.trim().eq_ignore_ascii_case("AppId=Qorral")))
}

/// Where to get `version` for a copy that cannot install it itself.
pub fn manual_update(version: &Version) -> String {
    format!("get Qorral {version} from {}", qorral_update::RELEASE_PAGE)
}

pub struct Policy {
    pub enabled: bool,
    pub channel: Option<String>,
    /// Check right now: ignores daily limit and debug-build skip when `allow_debug` is true.
    pub force: bool,
    /// CLI `qorral update check` may run even from a debug build; GUI auto-checks do not.
    pub allow_debug: bool,
}

pub enum Outcome {
    Found(Candidate),
    UpToDate,
    Skipped,
    Off(String),
}

/// Runs the update check synchronously. Call from a worker thread or the CLI.
pub fn check(policy: &Policy) -> Result<Outcome, String> {
    let off = if cfg!(debug_assertions) && !policy.allow_debug {
        Some("This is a development build; automatic updates are off. Installed release builds check daily.")
    } else if std::env::var_os("QORRAL_NO_UPDATE").is_some() && !policy.force {
        Some("Updates are off (QORRAL_NO_UPDATE is set).")
    } else if !policy.enabled && !policy.force {
        Some("Updates are off (update_check = false in settings.json).")
    } else {
        None
    };
    if let Some(why) = off {
        return Ok(if policy.force { Outcome::Off(why.into()) } else { Outcome::Skipped });
    }
    let current = Version::parse(env!("CARGO_PKG_VERSION")).map_err(|e| e.to_string())?;
    let stamp = app_data_dir().join("update-check");
    if !policy.force && !qorral_update::due(&stamp, SystemTime::now()) {
        return Ok(Outcome::Skipped);
    }
    let channel = Channel::from_setting(policy.channel.as_deref(), &current);
    let result = qorral_update::check(&current, channel).map_err(|e| e.to_string());
    // Record stamp even on transient failure to avoid retry storms on startup.
    if !policy.force {
        let _ = qorral_update::write_stamp(&stamp, SystemTime::now());
    }
    Ok(match result? {
        Some(c) => Outcome::Found(c),
        None => Outcome::UpToDate,
    })
}

pub fn spawn_check(policy: Policy, done: impl FnOnce(Result<Outcome, String>) + Send + 'static) {
    let _ = std::thread::Builder::new().name("qorral-update-check".into()).spawn(move || {
        let r =
            catch_unwind(AssertUnwindSafe(|| check(&policy))).unwrap_or_else(|_| Err("update check crashed".into()));
        done(r);
    });
}

/// Downloads, SHA-256 verifies, and launches the setup with `/S /UPDATE`.
/// On `Ok`, the caller should exit promptly so the setup can replace binaries.
pub fn install(c: &Candidate) -> Result<(), String> {
    #[cfg(not(windows))]
    {
        Err(format!("To update, {}", manual_update(&c.version)))
    }
    #[cfg(windows)]
    {
        if !installed() {
            return Err(format!("This copy was not installed by the setup; {}", manual_update(&c.version)));
        }
        let setup = qorral_update::download_verified(c).map_err(|e| e.to_string())?;
        let nonce = SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        let dir = std::env::temp_dir().join(format!("qorral-update-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&dir).map_err(|e| format!("could not create the download folder: {e}"))?;
        let path = dir.join(qorral_update::setup_name(&c.version));
        std::fs::write(&path, &setup).map_err(|e| format!("could not save the setup: {e}"))?;
        let on_disk = std::fs::read(&path).map_err(|e| e.to_string())?;
        if qorral_update::sha256_hex(&on_disk) != qorral_update::sha256_hex(&setup) {
            return Err("the saved setup changed on disk, so it was not run".into());
        }
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        std::process::Command::new(&path)
            .args(["/S", "/UPDATE"])
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
            .spawn()
            .map_err(|e| format!("could not start the setup: {e}"))?;
        Ok(())
    }
}

pub fn spawn_install(c: Candidate, done: impl FnOnce(Result<(), String>) + Send + 'static) {
    let _ = std::thread::Builder::new().name("qorral-update-install".into()).spawn(move || {
        let r = catch_unwind(AssertUnwindSafe(|| install(&c))).unwrap_or_else(|_| Err("update crashed".into()));
        done(r);
    });
}

/// Human-readable status string for a [`RuntimeProgress`] step.
pub fn format_runtime_progress(p: &RuntimeProgress) -> String {
    match p {
        RuntimeProgress::Checking => "Checking QEMU runtime release…".into(),
        RuntimeProgress::Downloading { downloaded, total: Some(total) } if *total > 0 => {
            let pct = (*downloaded as f64 / *total as f64 * 100.0).min(100.0);
            format!(
                "Downloading QEMU… {:.0}% ({:.1} / {:.1} MB)",
                pct,
                *downloaded as f64 / 1_048_576.0,
                *total as f64 / 1_048_576.0
            )
        }
        RuntimeProgress::Downloading { downloaded, .. } => {
            format!("Downloading QEMU… {:.1} MB", *downloaded as f64 / 1_048_576.0)
        }
        RuntimeProgress::Verifying => "Verifying SHA-256 checksum…".into(),
        RuntimeProgress::Extracting { done, total } => format!("Extracting QEMU… {done}/{total} files"),
        RuntimeProgress::Done { tag } => format!("QEMU runtime {tag} installed"),
    }
}

/// Installs the QEMU runtime for the current platform.
/// - Windows: downloads and verifies Qorral's prebuilt QEMU bundle from GitHub
///   into `%LOCALAPPDATA%\Qorral\qemu` (no admin rights required).
/// - macOS: installs `qemu` via Homebrew if available.
/// - Linux: reports or runs the system package manager command.
pub fn install_qemu(mut on_status: impl FnMut(String)) -> Result<String, String> {
    #[cfg(windows)]
    {
        let dest = QemuInstall::managed_dir();
        let installed = qorral_update::install_runtime(&dest, |p| on_status(format_runtime_progress(&p)))
            .map_err(|e| e.to_string())?;
        Ok(format!(
            "Installed QEMU runtime {} ({} files) to {}",
            installed.tag,
            installed.files,
            installed.dir.display()
        ))
    }
    #[cfg(target_os = "macos")]
    {
        on_status("Installing QEMU via Homebrew…".into());
        let out = std::process::Command::new("brew").args(["install", "qemu"]).output().map_err(|_| {
            "Homebrew not found. Install Homebrew from https://brew.sh, then run: brew install qemu".to_string()
        })?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("brew install qemu failed: {}", err.trim()));
        }
        Ok("Installed QEMU via Homebrew".into())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        on_status("Checking system package manager…".into());
        let candidates: &[(&str, &[&str])] = &[
            ("apt-get", &["apt-get", "install", "-y", "qemu-system-x86", "qemu-utils", "ovmf"]),
            ("dnf", &["dnf", "install", "-y", "qemu-system-x86-core", "qemu-img", "edk2-ovmf"]),
            ("pacman", &["pacman", "-S", "--noconfirm", "qemu-desktop", "edk2-ovmf"]),
            ("zypper", &["zypper", "install", "-y", "qemu-x86", "qemu-tools", "qemu-ovmf-x86_64"]),
        ];
        for (bin, args) in candidates {
            if std::process::Command::new("which").arg(bin).output().is_ok_and(|o| o.status.success()) {
                return Err(format!("Install QEMU with your package manager: sudo {}", args.join(" ")));
            }
        }
        Err("Install qemu-system-x86_64, qemu-img and OVMF firmware with your distribution's package manager".into())
    }
}

/// Prompts the user (via Windows UAC) to enable Windows Hypervisor Platform.
/// Never elevates silently; only called on explicit user action.
#[cfg(windows)]
pub fn prompt_enable_whpx() -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    let verb = wide("runas");
    let file = wide("dism.exe");
    let args = wide("/online /enable-feature /featurename:HypervisorPlatform /all /norestart");
    // SAFETY: NUL-terminated UTF-16 buffers live for the duration of ShellExecuteW.
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            args.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if (rc as isize) <= 32 {
        return Err(format!(
            "Could not start Windows Feature setup (code {}). Enable 'Windows Hypervisor Platform' in Optional Features and restart.",
            rc as isize
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn prompt_enable_whpx() -> Result<(), String> {
    Err("Hardware acceleration setup is only automated on Windows (see `qorral host`)".into())
}
