//! Platform specifics: remote-session detection, cloaked windows for agent
//! smoke runs, the dark title bar, the system file picker and the
//! clipboard.

/// True inside a remote desktop session: the UI switches to its remote mode
/// (CPU renderer, no motion, solid fills, damage-only presents).
#[cfg(windows)]
pub fn is_remote_session() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
    if std::env::var_os("QORRAL_REMOTE").is_some() {
        return true;
    }
    // SAFETY: a plain metrics query.
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

#[cfg(not(windows))]
pub fn is_remote_session() -> bool {
    std::env::var_os("QORRAL_REMOTE").is_some()
}

/// Shows a window that DWM composes but never puts on screen (agent runs).
#[cfg(windows)]
pub fn cloak_and_show(hwnd: isize) -> bool {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_SHOWNOACTIVATE, ShowWindow};
    let on: i32 = 1;
    // SAFETY: hwnd is our own live window; the attribute value outlives the call.
    unsafe {
        let hwnd = hwnd as windows_sys::Win32::Foundation::HWND;
        if DwmSetWindowAttribute(hwnd, DWMWA_CLOAK as u32, (&on as *const i32).cast(), 4) < 0 {
            return false;
        }
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    true
}

#[cfg(not(windows))]
pub fn cloak_and_show(_hwnd: isize) -> bool {
    false
}

/// Dark title bar on Windows, to match the dark theme.
#[cfg(windows)]
pub fn dark_title_bar(hwnd: isize) {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    if hwnd == 0 {
        return;
    }
    let on: i32 = 1;
    // SAFETY: hwnd is our own live window; the attribute value outlives the call.
    unsafe {
        DwmSetWindowAttribute(
            hwnd as windows_sys::Win32::Foundation::HWND,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&on as *const i32).cast(),
            4,
        );
    }
}

#[cfg(not(windows))]
pub fn dark_title_bar(_hwnd: isize) {}

/// Asks for a disk image with the system's own picker. Blocking: call it on
/// a worker thread. `None` when cancelled or when no picker is available.
pub fn pick_iso(title: &str) -> Option<String> {
    #[cfg(windows)]
    {
        win_pick::pick(title)
    }
    #[cfg(target_os = "macos")]
    {
        let script = format!("POSIX path of (choose file with prompt \"{}\")", title.replace('"', "'"));
        let mut c = std::process::Command::new("osascript");
        c.args(["-e", &script]);
        let out = qorral_core::process::run_with_timeout(c, std::time::Duration::from_secs(3600)).ok()?;
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (out.status.success() && !p.is_empty()).then_some(p)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut c = std::process::Command::new("zenity");
        c.args(["--file-selection", "--title", title, "--file-filter=Disk images | *.iso *.img"]);
        let out = qorral_core::process::run_with_timeout(c, std::time::Duration::from_secs(3600)).ok()?;
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (out.status.success() && !p.is_empty()).then_some(p)
    }
}

#[cfg(windows)]
mod win_pick {
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub(super) fn pick(title: &str) -> Option<String> {
        // SAFETY: the dialog wants an apartment-threaded COM on this worker
        // thread; every buffer passed in outlives the blocking call.
        unsafe {
            CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
            let title_w = wide(title);
            let mut buf = vec![0u16; 32 * 1024];
            let filter: Vec<u16> =
                "Disk images (*.iso, *.img)\0*.iso;*.img\0All files\0*.*\0\0".encode_utf16().collect();
            let mut of: OPENFILENAMEW = std::mem::zeroed();
            of.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
            of.lpstrFile = buf.as_mut_ptr();
            of.nMaxFile = buf.len() as u32;
            of.lpstrFilter = filter.as_ptr();
            of.nFilterIndex = 1;
            of.lpstrTitle = title_w.as_ptr();
            of.Flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
            if GetOpenFileNameW(&mut of) == 0 {
                return None;
            }
            let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            Some(String::from_utf16_lossy(&buf[..n])).filter(|p| !p.is_empty())
        }
    }
}

/// Text on the system clipboard (`None` when it holds none).
pub fn clipboard_text() -> Option<String> {
    #[cfg(windows)]
    {
        win_clip::read()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Puts text on the system clipboard; false when that failed.
pub fn set_clipboard_text(text: &str) -> bool {
    #[cfg(windows)]
    {
        win_clip::write(text)
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        false
    }
}

#[cfg(windows)]
mod win_clip {
    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

    /// Closes the clipboard when dropped.
    struct Open;

    impl Open {
        fn new() -> Option<Open> {
            // SAFETY: a null owner window is allowed; a successful open is
            // paired with CloseClipboard in Drop.
            (unsafe { OpenClipboard(std::ptr::null_mut()) } != 0).then_some(Open)
        }
    }

    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: only constructed after a successful OpenClipboard.
            unsafe { CloseClipboard() };
        }
    }

    pub(super) fn write(text: &str) -> bool {
        let data: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        let Some(_open) = Open::new() else {
            return false;
        };
        // SAFETY: the clipboard is open (guard above). The block is
        // allocated with the needed size, filled with exactly `data` and
        // unlocked before the system takes it via SetClipboardData; on
        // failure we free it ourselves.
        unsafe {
            EmptyClipboard();
            let block = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2);
            if block.is_null() {
                return false;
            }
            let dst = GlobalLock(block) as *mut u16;
            if dst.is_null() {
                GlobalFree(block);
                return false;
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
            GlobalUnlock(block);
            if SetClipboardData(CF_UNICODETEXT as u32, block as HANDLE).is_null() {
                GlobalFree(block);
                return false;
            }
        }
        true
    }

    pub(super) fn read() -> Option<String> {
        let _open = Open::new()?;
        // SAFETY: the clipboard is open. The handle belongs to the system;
        // we only lock it, read up to the terminating NUL and unlock it.
        unsafe {
            let handle = GetClipboardData(CF_UNICODETEXT as u32);
            if handle.is_null() {
                return None;
            }
            let src = GlobalLock(handle) as *const u16;
            if src.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *src.add(len) != 0 {
                len += 1;
            }
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(src, len));
            GlobalUnlock(handle);
            Some(text)
        }
    }
}
