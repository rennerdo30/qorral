//! Update checks, self-update installation, and managed QEMU runtime downloads for Qorral.
//!
//! - App updates: GitHub release discovery on `rennerdo30/qorral`, SemVer
//!   ordering, `stable`/`beta` channels, `SHA256SUMS.txt` verification, bounded
//!   HTTPS downloads, and self-update handoff:
//!   - Windows: launches `qorral-<version>-windows-<arch>-setup.exe /S /UPDATE`.
//!   - macOS: verifies and unpacks `qorral-<version>-macos-<arch>.zip` (or
//!     `-macos-universal.zip`) with `ditto`, checks `CFBundleIdentifier` and
//!     `codesign`, and spawns a detached helper that waits for the app to exit,
//!     atomically swaps `Qorral.app` (with rollback on error) and relaunches it
//!     via `open`.
//! - QEMU runtime auto-install: discovers and downloads the verified Windows
//!   QEMU bundle from `rennerdo30/winq-emu-qemu` releases, checks SHA-256,
//!   extracts safely into a staging directory, and swaps atomically.
//!
//! Network access uses WinHTTP on Windows and system `curl` elsewhere, so no
//! HTTP or TLS crate enters the build. Only GitHub's fixed API and release
//! download URLs for Qorral and its QEMU fork are ever fetched.

pub mod zip_extract;

use serde_json::{Value, json};
use std::cmp::Ordering;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const REPO: &str = "rennerdo30/qorral";
pub const RELEASE_PAGE: &str = "https://github.com/rennerdo30/qorral/releases";
pub const PRODUCT: &str = "Qorral";
pub const BUNDLE_NAME: &str = "Qorral.app";
pub const BUNDLE_ID: &str = "dev.renner.qorral";
const API_URL: &str = "https://api.github.com/repos/rennerdo30/qorral/releases?per_page=30";
const DOWNLOAD_PREFIX: &str = "https://github.com/rennerdo30/qorral/releases/download/";

pub const RUNTIME_REPO: &str = "rennerdo30/winq-emu-qemu";
pub const RUNTIME_RELEASE_PAGE: &str = "https://github.com/rennerdo30/winq-emu-qemu/releases";
const RUNTIME_API_URL: &str = "https://api.github.com/repos/rennerdo30/winq-emu-qemu/releases?per_page=20";
const RUNTIME_DOWNLOAD_PREFIX: &str = "https://github.com/rennerdo30/winq-emu-qemu/releases/download/";
pub const RUNTIME_ASSET_WIN_X64: &str = "qorral-qemu-windows-x64.zip";

pub const SUMS: &str = "SHA256SUMS.txt";
pub const MAX_METADATA: usize = 8 * 1024 * 1024;
pub const MAX_SETUP: usize = 200 * 1024 * 1024;
pub const MAX_RUNTIME: usize = 300 * 1024 * 1024;
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

pub(crate) fn err(s: impl Into<String>) -> Error {
    Error(s.into())
}

/// A SemVer version, `MAJOR.MINOR.PATCH[-PRE]`, no build metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<Ident>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Ident {
    Num(u64),
    Text(String),
}

impl Version {
    /// Strict parse; a leading `v` (tags) is accepted.
    pub fn parse(input: &str) -> Result<Version, Error> {
        let input = input.strip_prefix('v').unwrap_or(input);
        if input.len() > 64 {
            return Err(err("version is too long"));
        }
        let (core, pre) = match input.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (input, None),
        };
        let mut parts = core.split('.');
        let mut number = || -> Result<u64, Error> {
            let s = parts.next().ok_or_else(|| err("version needs major.minor.patch"))?;
            if s.is_empty() || (s.len() > 1 && s.starts_with('0')) || !s.bytes().all(|c| c.is_ascii_digit()) {
                return Err(err("invalid numeric version component"));
            }
            s.parse().map_err(|_| err("version component is too large"))
        };
        let (major, minor, patch) = (number()?, number()?, number()?);
        if parts.next().is_some() {
            return Err(err("version needs exactly three numeric components"));
        }
        let mut ids = Vec::new();
        if let Some(pre) = pre {
            for part in pre.split('.') {
                if part.is_empty() || !part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
                    return Err(err("invalid prerelease identifier"));
                }
                if part.bytes().all(|c| c.is_ascii_digit()) {
                    if part.len() > 1 && part.starts_with('0') {
                        return Err(err("numeric prerelease identifier has a leading zero"));
                    }
                    ids.push(Ident::Num(part.parse().map_err(|_| err("prerelease number is too large"))?));
                } else {
                    ids.push(Ident::Text(part.to_owned()));
                }
            }
        }
        Ok(Version { major, minor, patch, pre: ids })
    }

    pub fn is_prerelease(&self) -> bool {
        !self.pre.is_empty()
    }
}

impl Ord for Version {
    /// SemVer precedence: a release ranks above its prereleases; numeric
    /// identifiers compare numerically and below text identifiers.
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)).then_with(|| {
            match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => {
                    for (a, b) in self.pre.iter().zip(&other.pre) {
                        let c = match (a, b) {
                            (Ident::Num(x), Ident::Num(y)) => x.cmp(y),
                            (Ident::Num(_), Ident::Text(_)) => Ordering::Less,
                            (Ident::Text(_), Ident::Num(_)) => Ordering::Greater,
                            (Ident::Text(x), Ident::Text(y)) => x.cmp(y),
                        };
                        if c != Ordering::Equal {
                            return c;
                        }
                    }
                    self.pre.len().cmp(&other.pre.len())
                }
            }
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        for (i, p) in self.pre.iter().enumerate() {
            f.write_str(if i == 0 { "-" } else { "." })?;
            match p {
                Ident::Num(n) => write!(f, "{n}")?,
                Ident::Text(s) => f.write_str(s)?,
            }
        }
        Ok(())
    }
}

/// Which releases an install is offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// Published stable releases only.
    Stable,
    /// The newest published release, prerelease or stable.
    Beta,
}

impl Channel {
    /// A prerelease build follows Beta, a stable build follows Stable.
    pub fn for_version(v: &Version) -> Channel {
        if v.is_prerelease() { Channel::Beta } else { Channel::Stable }
    }

    pub fn from_setting(s: Option<&str>, current: &Version) -> Channel {
        match s {
            Some("stable") => Channel::Stable,
            Some("beta") | Some("prerelease") => Channel::Beta,
            _ => Channel::for_version(current),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Beta => "beta",
        }
    }
}

/// Platform/architecture tuple for selecting the right GitHub release asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    WindowsX64,
    WindowsArm64,
    MacosArm64,
    MacosX64,
    Other,
}

impl Target {
    pub fn current() -> Self {
        #[cfg(all(windows, target_arch = "aarch64"))]
        {
            Self::WindowsArm64
        }
        #[cfg(all(windows, not(target_arch = "aarch64")))]
        {
            Self::WindowsX64
        }
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            Self::MacosArm64
        }
        #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
        {
            Self::MacosX64
        }
        #[cfg(not(any(
            windows,
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "macos", target_arch = "x86_64")
        )))]
        {
            Self::Other
        }
    }
}

/// Preferred release asset name for `target` and version `v`.
pub fn setup_name_for(v: &Version, target: Target) -> String {
    match target {
        Target::WindowsX64 | Target::Other => format!("qorral-{v}-windows-x64-setup.exe"),
        Target::WindowsArm64 => format!("qorral-{v}-windows-arm64-setup.exe"),
        Target::MacosArm64 => format!("qorral-{v}-macos-arm64.zip"),
        Target::MacosX64 => format!("qorral-{v}-macos-x64.zip"),
    }
}

/// Acceptable release asset names in preference order for `target`.
/// On macOS, an architecture-specific zip is preferred with a universal
/// zip accepted as fallback.
pub fn setup_names_for(v: &Version, target: Target) -> Vec<String> {
    match target {
        Target::MacosArm64 | Target::MacosX64 => {
            vec![setup_name_for(v, target), format!("qorral-{v}-macos-universal.zip")]
        }
        Target::WindowsX64 | Target::WindowsArm64 | Target::Other => vec![setup_name_for(v, target)],
    }
}

/// Preferred setup/update asset name for `v` on the current platform.
pub fn setup_name(v: &Version) -> String {
    setup_name_for(v, Target::current())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub version: Version,
    /// Matched release asset filename listed in `SHA256SUMS.txt`.
    pub asset_name: String,
    pub setup_url: String,
    pub sums_url: String,
}

/// Picks the newest eligible release for `target` from GitHub's releases JSON.
/// Drafts, unparseable tags, downgrades and releases without the platform
/// package and checksum assets are skipped; Stable never takes a prerelease.
pub fn pick_for(current: &Version, channel: Channel, body: &[u8], target: Target) -> Result<Option<Candidate>, Error> {
    if body.len() > MAX_METADATA {
        return Err(err("release metadata exceeds 8 MiB"));
    }
    let v: Value = serde_json::from_slice(body).map_err(|e| err(format!("unexpected answer from GitHub: {e}")))?;
    let list = v.as_array().ok_or_else(|| err("unexpected answer from GitHub: not a list"))?;
    let mut best: Option<Candidate> = None;
    for rel in list {
        if rel.get("draft").and_then(Value::as_bool) != Some(false) {
            continue;
        }
        let Some(version) = rel.get("tag_name").and_then(Value::as_str).and_then(|t| Version::parse(t).ok()) else {
            continue;
        };
        let pre = rel.get("prerelease").and_then(Value::as_bool).unwrap_or(false);
        if version <= *current || (channel == Channel::Stable && (pre || version.is_prerelease())) {
            continue;
        }
        let Some(assets) = rel.get("assets").and_then(Value::as_array) else { continue };
        let url = |name: &str| {
            assets
                .iter()
                .find(|a| a.get("name").and_then(Value::as_str) == Some(name))
                .and_then(|a| a.get("browser_download_url"))
                .and_then(Value::as_str)
                .filter(|u| u.starts_with(DOWNLOAD_PREFIX))
                .map(str::to_owned)
        };
        let Some(sums_url) = url(SUMS) else { continue };
        let matched = setup_names_for(&version, target)
            .into_iter()
            .find_map(|name| url(&name).map(|setup_url| (name, setup_url)));
        let Some((asset_name, setup_url)) = matched else { continue };
        if best.as_ref().is_none_or(|b| version > b.version) {
            best = Some(Candidate { version, asset_name, setup_url, sums_url });
        }
    }
    Ok(best)
}

/// The newest release newer than `current` that `channel` offers for the
/// current platform, from the GitHub releases list.
pub fn pick(current: &Version, channel: Channel, body: &[u8]) -> Result<Option<Candidate>, Error> {
    pick_for(current, channel, body, Target::current())
}

/// The expected SHA-256 (lowercase hex) of `name` in a sha256sum file.
/// Exactly one well-formed line for the name is required.
pub fn expected_hash(sums: &str, name: &str) -> Result<String, Error> {
    let mut found = Vec::new();
    for line in sums.lines() {
        let line = line.trim_end_matches('\r');
        let Some((hash, file)) = line.split_once(' ') else { continue };
        let file = file.trim_start_matches([' ', '*']);
        if file == name {
            if hash.len() != 64 || !hash.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(err(format!("{SUMS} has a malformed entry for {name}")));
            }
            found.push(hash.to_ascii_lowercase());
        }
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(err(format!("{SUMS} has no checksum for {name}"))),
        _ => Err(err(format!("{SUMS} lists {name} more than once"))),
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    let mut s = String::with_capacity(64);
    for b in digest.iter() {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Whether a daily check is due, from the timestamp file of the last one.
pub fn due(stamp: &Path, now: SystemTime) -> bool {
    let last = std::fs::read_to_string(stamp).ok().and_then(|s| s.trim().parse::<u64>().ok());
    let now = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    last.is_none_or(|l| now.saturating_sub(l) >= CHECK_INTERVAL.as_secs() || l > now)
}

pub fn write_stamp(stamp: &Path, now: SystemTime) -> Result<(), Error> {
    if let Some(dir) = stamp.parent() {
        std::fs::create_dir_all(dir).map_err(|e| err(e.to_string()))?;
    }
    let secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    std::fs::write(stamp, secs.to_string()).map_err(|e| err(e.to_string()))
}

/// Asks GitHub for the Qorral release list and picks a candidate.
pub fn check(current: &Version, channel: Channel) -> Result<Option<Candidate>, Error> {
    let body = fetch(API_URL, MAX_METADATA, |_| {})?;
    pick(current, channel, &body)
}

/// Downloads `SHA256SUMS.txt` and the update package of `c`, and returns the
/// package bytes only when they match their published checksum.
pub fn download_verified(c: &Candidate) -> Result<Vec<u8>, Error> {
    let sums = fetch(&c.sums_url, 1024 * 1024, |_| {})?;
    let sums = String::from_utf8(sums).map_err(|_| err(format!("{SUMS} is not text")))?;
    let expected = expected_hash(&sums, &c.asset_name)?;
    let setup = fetch(&c.setup_url, MAX_SETUP, |_| {})?;
    if sha256_hex(&setup) != expected {
        return Err(err("the downloaded update does not match its published checksum, so it was not run"));
    }
    Ok(setup)
}

/// Where the Windows setup installs Qorral by default: `<LOCALAPPDATA>\Programs\Qorral`.
pub fn install_dir_in(local_app_data: &Path) -> PathBuf {
    local_app_data.join("Programs").join(PRODUCT)
}

/// Whether `exe` sits directly in the Windows setup's install folder under
/// `local_app_data` (compared case-insensitively, as Windows paths are).
pub fn is_windows_installed_at(exe: &Path, local_app_data: &Path) -> bool {
    let dir = install_dir_in(local_app_data);
    exe.parent().is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case(&dir.to_string_lossy()))
}

/// Returns the enclosing `Qorral.app` bundle path when `exe` is installed in
/// `/Applications/Qorral.app` or `<home>/Applications/Qorral.app`.
/// Accepts both `qorral-gui` and `qorral` inside `Contents/MacOS/`.
/// Refuses App Translocation paths and mounted `/Volumes` disk images.
pub fn macos_bundle_at(exe: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let s = exe.to_string_lossy();
    if s.contains("/AppTranslocation/") || s.starts_with("/Volumes/") {
        return None;
    }
    let name = exe.file_name().and_then(|n| n.to_str())?;
    if name != "qorral-gui" && name != "qorral" {
        return None;
    }
    let macos_dir = exe.parent()?;
    if macos_dir.file_name().and_then(|n| n.to_str()) != Some("MacOS") {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name().and_then(|n| n.to_str()) != Some("Contents") {
        return None;
    }
    let bundle = contents_dir.parent()?;
    if bundle.file_name().and_then(|n| n.to_str()) != Some(BUNDLE_NAME) {
        return None;
    }
    let parent = bundle.parent()?;
    let in_system_apps = parent == Path::new("/Applications");
    let in_user_apps = home.is_some_and(|h| parent == h.join("Applications"));
    (in_system_apps || in_user_apps).then(|| bundle.to_path_buf())
}

#[cfg(windows)]
fn is_installer_dir(dir: &Path) -> bool {
    let ini = dir.join(".renner-install.ini");
    std::fs::read_to_string(&ini).ok().is_some_and(|s| s.lines().any(|l| l.trim().eq_ignore_ascii_case("AppId=Qorral")))
}

/// Whether the running executable is an installed copy that can update itself
/// (Windows NSIS install directory, or `/Applications/Qorral.app` /
/// `~/Applications/Qorral.app` on macOS).
pub fn is_installed_copy() -> bool {
    #[cfg(windows)]
    {
        let Ok(exe) = std::env::current_exe() else { return false };
        if exe.parent().is_some_and(is_installer_dir) {
            return true;
        }
        std::env::var_os("LOCALAPPDATA").is_some_and(|local| is_windows_installed_at(&exe, Path::new(&local)))
    }
    #[cfg(target_os = "macos")]
    {
        let Ok(exe) = std::env::current_exe() else { return false };
        let exe = exe.canonicalize().unwrap_or(exe);
        let home = std::env::var_os("HOME").map(PathBuf::from);
        macos_bundle_at(&exe, home.as_deref()).is_some()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        false
    }
}

/// User-facing guidance when `is_installed_copy()` is false.
pub fn not_installed_message() -> String {
    #[cfg(windows)]
    {
        format!("This copy was not installed by the setup; new versions are on {RELEASE_PAGE}")
    }
    #[cfg(target_os = "macos")]
    {
        format!("Move {BUNDLE_NAME} into Applications to enable in-app updates; new versions are on {RELEASE_PAGE}")
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        format!("Automatic updates are not available on this platform; new versions are on {RELEASE_PAGE}")
    }
}

/// Installs the verified update payload for `version` and starts the detached
/// handoff process. On `Ok`, the caller should exit promptly so the updater can
/// replace the installed app and relaunch.
pub fn launch_setup(setup: &[u8], version: &Version) -> Result<PathBuf, Error> {
    #[cfg(windows)]
    {
        if !is_installed_copy() {
            return Err(err(format!(
                "This copy was not installed by the setup; get {PRODUCT} {version} from {RELEASE_PAGE}"
            )));
        }
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let dir = std::env::temp_dir().join(format!("qorral-update-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&dir).map_err(|e| err(format!("could not create the download folder: {e}")))?;
        let path = dir.join(setup_name(version));
        std::fs::write(&path, setup).map_err(|e| err(format!("could not save the setup: {e}")))?;
        let on_disk = std::fs::read(&path).map_err(|e| err(e.to_string()))?;
        if sha256_hex(&on_disk) != sha256_hex(setup) {
            return Err(err("the saved setup changed on disk, so it was not run"));
        }
        spawn_detached(&path, &["/S", "/UPDATE"]).map_err(|e| err(format!("could not start the setup: {e}")))?;
        Ok(path)
    }
    #[cfg(target_os = "macos")]
    {
        let Ok(exe) = std::env::current_exe() else {
            return Err(err("could not locate the running app bundle"));
        };
        let exe = exe.canonicalize().unwrap_or(exe);
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let Some(target_app) = macos_bundle_at(&exe, home.as_deref()) else {
            return Err(err(format!(
                "Move {BUNDLE_NAME} into Applications to update automatically, or download {PRODUCT} {version} from {RELEASE_PAGE}"
            )));
        };
        let relaunch = exe.file_name().and_then(|n| n.to_str()) == Some("qorral-gui");
        macos::launch_bundle_update(setup, version, &target_app, BUNDLE_NAME, BUNDLE_ID, std::process::id(), relaunch)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = setup;
        Err(err(format!("Download {PRODUCT} {version} from {RELEASE_PAGE}")))
    }
}

#[cfg(windows)]
fn spawn_detached(exe: &Path, args: &[&str]) -> std::io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    std::process::Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
}

#[cfg(target_os = "macos")]
mod macos {
    use super::{Error, Version, err, sha256_hex};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{SystemTime, UNIX_EPOCH};

    const APPLY_SCRIPT: &str = r#"#!/bin/sh
set -eu

OLD_PID="$1"
TARGET_APP="$2"
STAGED_APP="$3"
STAGE_ROOT="$4"
RELAUNCH="$5"

cleanup_stage() {
    rm -rf "$STAGE_ROOT" 2>/dev/null || true
}

# Wait up to 30 seconds for the running app process to exit.
i=0
while [ "$i" -lt 150 ]; do
    if ! kill -0 "$OLD_PID" 2>/dev/null; then
        break
    fi
    sleep 0.2
    i=$((i + 1))
done
if kill -0 "$OLD_PID" 2>/dev/null; then
    cleanup_stage
    exit 2
fi

PARENT="$(dirname "$TARGET_APP")"
BASE="$(basename "$TARGET_APP")"
NEW_APP="$PARENT/.${BASE}.new.$$"
BACKUP_APP="$PARENT/.${BASE}.backup.$$"

rm -rf "$NEW_APP" "$BACKUP_APP" 2>/dev/null || true
/usr/bin/xattr -dr com.apple.quarantine "$STAGED_APP" 2>/dev/null || true

# Copy onto the same filesystem as TARGET_APP so mv is atomic.
if ! /usr/bin/ditto "$STAGED_APP" "$NEW_APP"; then
    rm -rf "$NEW_APP" 2>/dev/null || true
    cleanup_stage
    exit 3
fi

if [ -e "$TARGET_APP" ]; then
    if ! mv "$TARGET_APP" "$BACKUP_APP"; then
        rm -rf "$NEW_APP" 2>/dev/null || true
        cleanup_stage
        exit 4
    fi
fi

if ! mv "$NEW_APP" "$TARGET_APP"; then
    if [ -e "$BACKUP_APP" ]; then
        mv "$BACKUP_APP" "$TARGET_APP" 2>/dev/null || true
    fi
    rm -rf "$NEW_APP" 2>/dev/null || true
    cleanup_stage
    exit 5
fi

rm -rf "$BACKUP_APP" 2>/dev/null || true
cleanup_stage

if [ "$RELAUNCH" = "1" ]; then
    /usr/bin/open "$TARGET_APP" >/dev/null 2>&1 || true
fi
"#;

    /// Verifies that `parent` can accept a staged bundle alongside `target_app`
    /// before closing the running application.
    fn check_writable(target_app: &Path) -> Result<(), Error> {
        let parent = target_app.parent().ok_or_else(|| err("invalid app bundle location"))?;
        let probe = parent.join(format!(".qorral-update-probe-{}", std::process::id()));
        match std::fs::File::create(&probe) {
            Ok(_) => {
                let _ = std::fs::remove_file(&probe);
                Ok(())
            }
            Err(e) => Err(err(format!(
                "Cannot write to {}: {e}. Move the app into ~/Applications or update manually.",
                parent.display()
            ))),
        }
    }

    pub fn launch_bundle_update(
        zip_bytes: &[u8],
        version: &Version,
        target_app: &Path,
        bundle_name: &str,
        bundle_id: &str,
        wait_pid: u32,
        relaunch: bool,
    ) -> Result<PathBuf, Error> {
        check_writable(target_app)?;

        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let stage_root = std::env::temp_dir().join(format!("qorral-update-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&stage_root).map_err(|e| err(format!("could not create the download folder: {e}")))?;
        let _ = std::fs::set_permissions(&stage_root, std::fs::Permissions::from_mode(0o700));

        let cleanup_err = |e: Error| -> Error {
            let _ = std::fs::remove_dir_all(&stage_root);
            e
        };

        let zip_path = stage_root.join(format!("qorral-{version}-update.zip"));
        std::fs::write(&zip_path, zip_bytes)
            .map_err(|e| cleanup_err(err(format!("could not save the update archive: {e}"))))?;
        let on_disk = std::fs::read(&zip_path).map_err(|e| cleanup_err(err(e.to_string())))?;
        if sha256_hex(&on_disk) != sha256_hex(zip_bytes) {
            return Err(cleanup_err(err("the saved update archive changed on disk, so it was not run")));
        }

        let extract_dir = stage_root.join("extract");
        std::fs::create_dir(&extract_dir)
            .map_err(|e| cleanup_err(err(format!("could not create extraction folder: {e}"))))?;
        let ditto = Command::new("/usr/bin/ditto")
            .args(["-x", "-k"])
            .arg(&zip_path)
            .arg(&extract_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| cleanup_err(err(format!("could not run ditto: {e}"))))?;
        if !ditto.status.success() {
            return Err(cleanup_err(err(format!("could not unpack update archive (ditto {})", ditto.status))));
        }

        let staged_app = extract_dir.join(bundle_name);
        let meta = std::fs::symlink_metadata(&staged_app)
            .map_err(|_| cleanup_err(err(format!("update archive did not contain {bundle_name}"))))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(cleanup_err(err(format!("update archive entry {bundle_name} is not a valid app bundle"))));
        }

        let staged_gui = staged_app.join("Contents/MacOS/qorral-gui");
        if !staged_gui.is_file() {
            return Err(cleanup_err(err("update bundle is missing executable qorral-gui")));
        }
        let staged_cli = staged_app.join("Contents/MacOS/qorral");
        if !staged_cli.is_file() {
            return Err(cleanup_err(err("update bundle is missing executable qorral")));
        }
        let plist = staged_app.join("Contents/Info.plist");
        if !plist.is_file() {
            return Err(cleanup_err(err("update bundle is missing Info.plist")));
        }

        if !bundle_id.is_empty() {
            let out = Command::new("/usr/libexec/PlistBuddy")
                .args(["-c", "Print :CFBundleIdentifier"])
                .arg(&plist)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .map_err(|e| cleanup_err(err(format!("could not inspect Info.plist: {e}"))))?;
            let got = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !out.status.success() || got != bundle_id {
                return Err(cleanup_err(err(format!(
                    "update bundle identifier {got:?} does not match expected {bundle_id:?}"
                ))));
            }
        }

        let verify = Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "--deep"])
            .arg(&staged_app)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| cleanup_err(err(format!("could not run codesign: {e}"))))?;
        if !verify.success() {
            return Err(cleanup_err(err("downloaded app bundle failed code signature verification")));
        }

        let script_path = stage_root.join("apply-update.sh");
        std::fs::write(&script_path, APPLY_SCRIPT)
            .map_err(|e| cleanup_err(err(format!("could not write updater helper: {e}"))))?;
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| cleanup_err(err(format!("could not set helper permissions: {e}"))))?;

        Command::new("/bin/sh")
            .arg(&script_path)
            .arg(wait_pid.to_string())
            .arg(target_app)
            .arg(&staged_app)
            .arg(&stage_root)
            .arg(if relaunch { "1" } else { "0" })
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|e| cleanup_err(err(format!("could not start updater helper: {e}"))))?;

        Ok(zip_path)
    }
}

// ---------- Managed QEMU Runtime Auto-Installer ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeRelease {
    pub tag: String,
    pub asset_name: String,
    pub asset_url: String,
    pub sums_url: String,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeProgress {
    Checking,
    Downloading { downloaded: u64, total: Option<u64> },
    Verifying,
    Extracting { done: usize, total: usize },
    Done { tag: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledRuntime {
    pub tag: String,
    pub sha256: String,
    pub dir: PathBuf,
    pub files: usize,
}

/// Picks the newest published runtime release from `rennerdo30/winq-emu-qemu`
/// that contains `asset_name` and `SHA256SUMS.txt`.
pub fn pick_runtime(body: &[u8], asset_name: &str) -> Result<Option<RuntimeRelease>, Error> {
    if body.len() > MAX_METADATA {
        return Err(err("runtime release metadata exceeds 8 MiB"));
    }
    let v: Value = serde_json::from_slice(body).map_err(|e| err(format!("unexpected answer from GitHub: {e}")))?;
    let list = v.as_array().ok_or_else(|| err("unexpected answer from GitHub: not a list"))?;
    for rel in list {
        if rel.get("draft").and_then(Value::as_bool) != Some(false) {
            continue;
        }
        let Some(tag) = rel.get("tag_name").and_then(Value::as_str) else { continue };
        let Some(assets) = rel.get("assets").and_then(Value::as_array) else { continue };
        let find = |name: &str| {
            assets.iter().find(|a| a.get("name").and_then(Value::as_str) == Some(name)).and_then(|a| {
                let url = a
                    .get("browser_download_url")
                    .and_then(Value::as_str)
                    .filter(|u| u.starts_with(RUNTIME_DOWNLOAD_PREFIX))?;
                let sz = a.get("size").and_then(Value::as_u64);
                Some((url.to_owned(), sz))
            })
        };
        if let (Some((asset_url, size_bytes)), Some((sums_url, _))) = (find(asset_name), find(SUMS)) {
            return Ok(Some(RuntimeRelease {
                tag: tag.to_owned(),
                asset_name: asset_name.to_owned(),
                asset_url,
                sums_url,
                size_bytes,
            }));
        }
    }
    Ok(None)
}

/// Discovers the latest published Windows QEMU runtime bundle on GitHub.
pub fn check_runtime() -> Result<Option<RuntimeRelease>, Error> {
    let body = fetch(RUNTIME_API_URL, MAX_METADATA, |_| {})?;
    pick_runtime(&body, RUNTIME_ASSET_WIN_X64)
}

/// Downloads, SHA-256 verifies, extracts, and atomically installs the Windows
/// QEMU runtime into `dest_dir`.
pub fn install_runtime(dest_dir: &Path, mut progress: impl FnMut(RuntimeProgress)) -> Result<InstalledRuntime, Error> {
    progress(RuntimeProgress::Checking);
    let release = check_runtime()?
        .ok_or_else(|| err(format!("no published QEMU runtime bundle found at {RUNTIME_RELEASE_PAGE}")))?;
    let sums_bytes = fetch(&release.sums_url, 1024 * 1024, |_| {})?;
    let sums_text = String::from_utf8(sums_bytes).map_err(|_| err(format!("{SUMS} is not text")))?;
    let expected = expected_hash(&sums_text, &release.asset_name)?;

    let total_hint = release.size_bytes;
    let zip_bytes = fetch(&release.asset_url, MAX_RUNTIME, |(done, total)| {
        progress(RuntimeProgress::Downloading { downloaded: done, total: total.or(total_hint) });
    })?;

    progress(RuntimeProgress::Verifying);
    let actual = sha256_hex(&zip_bytes);
    if actual != expected {
        return Err(err("the downloaded QEMU runtime does not match its published checksum, so it was not installed"));
    }

    let parent = dest_dir.parent().ok_or_else(|| err("invalid runtime destination"))?;
    std::fs::create_dir_all(parent).map_err(|e| err(format!("cannot create {}: {e}", parent.display())))?;
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
    let stage = parent.join(format!("qemu.stage-{}-{nonce}", std::process::id()));
    let backup = parent.join(format!("qemu.old-{}-{nonce}", std::process::id()));

    let extract_result = zip_extract::extract(&zip_bytes, &stage, |done, total| {
        progress(RuntimeProgress::Extracting { done, total });
    });
    let files = match extract_result {
        Ok(n) => n,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&stage);
            return Err(e);
        }
    };

    // Sanity check that the extracted bundle actually contains QEMU.
    let expected_exe = if cfg!(windows) { "qemu-system-x86_64.exe" } else { "qemu-system-x86_64" };
    if !stage.join(expected_exe).is_file() {
        let _ = std::fs::remove_dir_all(&stage);
        return Err(err(format!("downloaded runtime archive is missing {expected_exe}")));
    }

    let installed_at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let meta = json!({
        "tag": release.tag,
        "asset": release.asset_name,
        "sha256": actual,
        "installed_at": installed_at,
    });
    let _ = std::fs::write(stage.join(".qorral-runtime.json"), serde_json::to_string_pretty(&meta).unwrap_or_default());

    // Atomic swap: move existing dir aside, rename stage into place, remove old.
    let had_old = dest_dir.exists();
    if had_old && let Err(e) = std::fs::rename(dest_dir, &backup) {
        let _ = std::fs::remove_dir_all(&stage);
        return Err(err(format!("cannot replace existing QEMU runtime (stop running VMs first): {e}")));
    }
    if let Err(e) = std::fs::rename(&stage, dest_dir) {
        if had_old {
            let _ = std::fs::rename(&backup, dest_dir);
        }
        let _ = std::fs::remove_dir_all(&stage);
        return Err(err(format!("cannot activate downloaded QEMU runtime: {e}")));
    }
    if had_old {
        let _ = std::fs::remove_dir_all(&backup);
    }

    progress(RuntimeProgress::Done { tag: release.tag.clone() });
    Ok(InstalledRuntime { tag: release.tag, sha256: actual, dir: dest_dir.to_path_buf(), files })
}

/// Reads the installed runtime tag from `<dir>/.qorral-runtime.json`, if present.
pub fn installed_runtime_tag(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join(".qorral-runtime.json")).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    v.get("tag").and_then(Value::as_str).map(str::to_owned)
}

fn allowed(url: &str) -> bool {
    url.starts_with("https://api.github.com/repos/rennerdo30/qorral/")
        || url.starts_with(DOWNLOAD_PREFIX)
        || url.starts_with("https://api.github.com/repos/rennerdo30/winq-emu-qemu/")
        || url.starts_with(RUNTIME_DOWNLOAD_PREFIX)
}

#[cfg(not(windows))]
fn fetch(url: &str, limit: usize, mut on_progress: impl FnMut((u64, Option<u64>))) -> Result<Vec<u8>, Error> {
    use std::process::{Command, Stdio};
    if !allowed(url) {
        return Err(err("refusing a URL outside Qorral's GitHub releases"));
    }
    let out = Command::new("curl")
        .args(["--fail", "--silent", "--show-error", "--location", "--max-time", "300"])
        .args(["--proto", "=https", "--proto-redir", "=https", "--max-filesize", &limit.to_string()])
        .args(["--user-agent", concat!("qorral/", env!("CARGO_PKG_VERSION")), url])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| err(format!("could not run curl: {e}")))?;
    if !out.status.success() {
        return Err(err(format!("download failed (curl {})", out.status)));
    }
    if out.stdout.len() > limit {
        return Err(err("download exceeds its size limit"));
    }
    on_progress((out.stdout.len() as u64, Some(out.stdout.len() as u64)));
    Ok(out.stdout)
}

#[cfg(windows)]
fn fetch(url: &str, limit: usize, on_progress: impl FnMut((u64, Option<u64>))) -> Result<Vec<u8>, Error> {
    if !allowed(url) {
        return Err(err("refusing a URL outside Qorral's GitHub releases"));
    }
    winhttp::get(url, limit, on_progress)
}

#[cfg(windows)]
mod winhttp {
    use super::{Error, err};
    use std::ffi::c_void;
    use std::ptr;
    use windows_sys::Win32::Networking::WinHttp::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// Closes a WinHTTP handle when dropped, on every return path.
    struct H(*mut c_void);
    impl Drop for H {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the handle came from WinHTTP and is closed once.
                unsafe { WinHttpCloseHandle(self.0) };
            }
        }
    }

    pub fn get(url: &str, limit: usize, mut on_progress: impl FnMut((u64, Option<u64>))) -> Result<Vec<u8>, Error> {
        let agent = wide(concat!("qorral/", env!("CARGO_PKG_VERSION")));
        let u = wide(url);
        // SAFETY: every pointer passed below points into a live, NUL-terminated
        // buffer owned by this function; handles are wrapped in `H`.
        unsafe {
            let session =
                H(WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, ptr::null(), ptr::null(), 0));
            if session.0.is_null() {
                return Err(err("WinHTTP is unavailable"));
            }
            WinHttpSetTimeouts(session.0, 15_000, 15_000, 60_000, 120_000);
            let mut parts: URL_COMPONENTS = std::mem::zeroed();
            parts.dwStructSize = std::mem::size_of::<URL_COMPONENTS>() as u32;
            parts.dwHostNameLength = u32::MAX;
            parts.dwUrlPathLength = u32::MAX;
            parts.dwExtraInfoLength = u32::MAX;
            if WinHttpCrackUrl(u.as_ptr(), 0, 0, &mut parts) == 0 || parts.nScheme != WINHTTP_INTERNET_SCHEME_HTTPS {
                return Err(err("not an HTTPS URL"));
            }
            let slice = |p: *mut u16, n: u32| String::from_utf16_lossy(std::slice::from_raw_parts(p, n as usize));
            let host = slice(parts.lpszHostName, parts.dwHostNameLength);
            if host != "api.github.com" && host != "github.com" {
                return Err(err("refusing a host other than GitHub"));
            }
            let path =
                slice(parts.lpszUrlPath, parts.dwUrlPathLength) + &slice(parts.lpszExtraInfo, parts.dwExtraInfoLength);
            let hw = wide(&host);
            let conn = H(WinHttpConnect(session.0, hw.as_ptr(), parts.nPort, 0));
            if conn.0.is_null() {
                return Err(err("could not connect to GitHub"));
            }
            let (pw, get) = (wide(&path), wide("GET"));
            let req = H(WinHttpOpenRequest(
                conn.0,
                get.as_ptr(),
                pw.as_ptr(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                WINHTTP_FLAG_SECURE,
            ));
            if req.0.is_null() {
                return Err(err("could not create the request"));
            }
            // Redirects to GitHub's download CDN are followed (HTTPS only).
            let headers = wide("Accept: application/vnd.github+json\r\n");
            if WinHttpSendRequest(req.0, headers.as_ptr(), u32::MAX, ptr::null(), 0, 0, 0) == 0
                || WinHttpReceiveResponse(req.0, ptr::null_mut()) == 0
            {
                return Err(err("the request to GitHub failed (network or proxy)"));
            }
            let mut status: u32 = 0;
            let mut len = std::mem::size_of::<u32>() as u32;
            if WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                ptr::null(),
                (&mut status as *mut u32).cast(),
                &mut len,
                ptr::null_mut(),
            ) == 0
                || status != 200
            {
                return Err(err(format!("GitHub answered with HTTP {status}")));
            }
            let mut cl_buf = [0u16; 32];
            let mut cl_bytes = (cl_buf.len() * 2) as u32;
            let total = if WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_CONTENT_LENGTH,
                ptr::null(),
                cl_buf.as_mut_ptr().cast(),
                &mut cl_bytes,
                ptr::null_mut(),
            ) != 0
            {
                let n = (cl_bytes as usize / 2).min(cl_buf.len());
                String::from_utf16_lossy(&cl_buf[..n]).trim_matches('\0').trim().parse::<u64>().ok()
            } else {
                None
            };
            let mut out = Vec::with_capacity(total.map_or(0, |t| (t as usize).min(limit)));
            let mut last_report = 0u64;
            loop {
                let mut avail = 0u32;
                if WinHttpQueryDataAvailable(req.0, &mut avail) == 0 {
                    return Err(err("the download was interrupted"));
                }
                if avail == 0 {
                    break;
                }
                if out.len().saturating_add(avail as usize) > limit {
                    return Err(err("download exceeds its size limit"));
                }
                let old = out.len();
                out.resize(old + avail as usize, 0);
                let mut read = 0u32;
                if WinHttpReadData(req.0, out[old..].as_mut_ptr().cast(), avail, &mut read) == 0 {
                    return Err(err("the download was interrupted"));
                }
                out.truncate(old + read as usize);
                let done = out.len() as u64;
                if done.saturating_sub(last_report) >= 256 * 1024 || total.is_some_and(|t| done >= t) {
                    last_report = done;
                    on_progress((done, total));
                }
            }
            on_progress((out.len() as u64, total.or(Some(out.len() as u64))));
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn semver_order() {
        let order =
            ["0.1.0-alpha.1", "0.1.0-beta.1", "0.1.0-beta.2", "0.1.0-beta.10", "0.1.0-rc.1", "0.1.0", "0.1.1", "1.0.0"];
        for p in order.windows(2) {
            assert!(v(p[0]) < v(p[1]), "{} < {}", p[0], p[1]);
        }
        assert_eq!(v("v0.1.0-beta.1").to_string(), "0.1.0-beta.1");
        for bad in ["1.0", "01.0.0", "1.0.0-01", "1.0.0-", "1.0.0-a..b", "1.0.0.0", "x.y.z", ""] {
            assert!(Version::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(Channel::for_version(&v("0.1.0-beta.1")), Channel::Beta);
        assert_eq!(Channel::from_setting(Some("stable"), &v("0.1.0-beta.1")), Channel::Stable);
        assert_eq!(Channel::from_setting(Some("prerelease"), &v("0.1.0")), Channel::Beta);
    }

    fn release_with(tag: &str, pre: bool, draft: bool, setups: &[String]) -> String {
        let mut a: Vec<String> = setups
            .iter()
            .map(|n| format!(r#"{{"name":"{n}","browser_download_url":"{DOWNLOAD_PREFIX}{tag}/{n}"}}"#))
            .collect();
        if !setups.is_empty() {
            a.push(format!(r#"{{"name":"{SUMS}","browser_download_url":"{DOWNLOAD_PREFIX}{tag}/{SUMS}"}}"#));
        }
        let a = a.join(",");
        format!(r#"{{"tag_name":"{tag}","prerelease":{pre},"draft":{draft},"assets":[{a}]}}"#)
    }

    fn release(tag: &str, pre: bool, draft: bool, assets: bool) -> String {
        let ver = tag.trim_start_matches('v');
        let setups = if assets {
            let name = match Target::current() {
                Target::WindowsX64 | Target::Other => format!("qorral-{ver}-windows-x64-setup.exe"),
                Target::WindowsArm64 => format!("qorral-{ver}-windows-arm64-setup.exe"),
                Target::MacosArm64 => format!("qorral-{ver}-macos-arm64.zip"),
                Target::MacosX64 => format!("qorral-{ver}-macos-x64.zip"),
            };
            vec![name]
        } else {
            Vec::new()
        };
        release_with(tag, pre, draft, &setups)
    }

    #[test]
    fn setup_asset_names_for_windows_and_macos() {
        let ver = v("0.2.0-beta.1");
        assert_eq!(setup_name_for(&ver, Target::WindowsX64), "qorral-0.2.0-beta.1-windows-x64-setup.exe");
        assert_eq!(setup_name_for(&ver, Target::WindowsArm64), "qorral-0.2.0-beta.1-windows-arm64-setup.exe");
        assert_eq!(setup_name_for(&ver, Target::MacosArm64), "qorral-0.2.0-beta.1-macos-arm64.zip");
        assert_eq!(setup_name_for(&ver, Target::MacosX64), "qorral-0.2.0-beta.1-macos-x64.zip");

        let cur = v("0.1.0-beta.1");
        let body = format!(
            "[{}]",
            release_with(
                "v0.2.0",
                false,
                false,
                &[
                    "qorral-0.2.0-windows-x64-setup.exe".into(),
                    "qorral-0.2.0-macos-arm64.zip".into(),
                    "qorral-0.2.0-macos-universal.zip".into(),
                ],
            )
        );
        let win = pick_for(&cur, Channel::Beta, body.as_bytes(), Target::WindowsX64).unwrap().unwrap();
        assert_eq!(win.asset_name, "qorral-0.2.0-windows-x64-setup.exe");

        let arm = pick_for(&cur, Channel::Beta, body.as_bytes(), Target::MacosArm64).unwrap().unwrap();
        assert_eq!(
            arm.asset_name, "qorral-0.2.0-macos-arm64.zip",
            "macOS arm64 prefers arch-specific zip over universal"
        );

        let x64 = pick_for(&cur, Channel::Beta, body.as_bytes(), Target::MacosX64).unwrap().unwrap();
        assert_eq!(
            x64.asset_name, "qorral-0.2.0-macos-universal.zip",
            "macOS x64 falls back to universal zip when x64 zip is absent"
        );
    }

    #[test]
    fn channels_pick_the_right_release() {
        let list = format!(
            "[{},{},{},{},{}]",
            release("v0.3.0-beta.1", true, false, true),
            release("v0.2.0", false, false, true),
            release("v0.9.0", false, true, true),
            release("v0.4.0", false, false, false),
            release("not-a-version", false, false, true),
        );
        let cur = v("0.1.0-beta.1");
        let beta = pick(&cur, Channel::Beta, list.as_bytes()).unwrap().unwrap();
        assert_eq!(beta.version, v("0.3.0-beta.1"));
        let stable = pick(&cur, Channel::Stable, list.as_bytes()).unwrap().unwrap();
        assert_eq!(stable.version, v("0.2.0"));
        assert!(pick(&v("0.3.0"), Channel::Beta, list.as_bytes()).unwrap().is_none());
        let setup = setup_name(&v("1.0.0"));
        let foreign = format!(
            r#"[{{"tag_name":"v1.0.0","prerelease":false,"draft":false,"assets":[{{"name":"{setup}","browser_download_url":"https://evil.example/x"}},{{"name":"SHA256SUMS.txt","browser_download_url":"https://evil.example/y"}}]}}]"#
        );
        assert!(pick(&cur, Channel::Stable, foreign.as_bytes()).unwrap().is_none());
    }

    #[test]
    fn picks_runtime_release_and_refuses_foreign_urls() {
        let body = format!(
            r#"[
                {{"tag_name":"v11.2.0-qorral.2","draft":true,"assets":[{{"name":"{RUNTIME_ASSET_WIN_X64}","size":123,"browser_download_url":"{RUNTIME_DOWNLOAD_PREFIX}v11.2.0-qorral.2/{RUNTIME_ASSET_WIN_X64}"}},{{"name":"SHA256SUMS.txt","browser_download_url":"{RUNTIME_DOWNLOAD_PREFIX}v11.2.0-qorral.2/SHA256SUMS.txt"}}]}},
                {{"tag_name":"v11.2.0-qorral.1","draft":false,"assets":[{{"name":"{RUNTIME_ASSET_WIN_X64}","size":69000000,"browser_download_url":"{RUNTIME_DOWNLOAD_PREFIX}v11.2.0-qorral.1/{RUNTIME_ASSET_WIN_X64}"}},{{"name":"SHA256SUMS.txt","browser_download_url":"{RUNTIME_DOWNLOAD_PREFIX}v11.2.0-qorral.1/SHA256SUMS.txt"}}]}}
            ]"#
        );
        let r = pick_runtime(body.as_bytes(), RUNTIME_ASSET_WIN_X64).unwrap().unwrap();
        assert_eq!(r.tag, "v11.2.0-qorral.1");
        assert_eq!(r.size_bytes, Some(69_000_000));
        let evil = format!(
            r#"[{{"tag_name":"v1","draft":false,"assets":[{{"name":"{RUNTIME_ASSET_WIN_X64}","browser_download_url":"https://evil.example/a.zip"}},{{"name":"SHA256SUMS.txt","browser_download_url":"https://evil.example/s"}}]}}]"#
        );
        assert!(pick_runtime(evil.as_bytes(), RUNTIME_ASSET_WIN_X64).unwrap().is_none());
    }

    #[test]
    fn checksum_file() {
        let h = "a".repeat(64);
        let m = "c".repeat(64);
        let sums = format!(
            "{h}  qorral-1.0.0-windows-x64-setup.exe\r\n{m}  qorral-1.0.0-macos-arm64.zip\n{}  other.zip\n",
            "b".repeat(64)
        );
        assert_eq!(expected_hash(&sums, "qorral-1.0.0-windows-x64-setup.exe").unwrap(), h);
        assert_eq!(expected_hash(&sums, "qorral-1.0.0-macos-arm64.zip").unwrap(), m);
        assert!(expected_hash(&sums, "missing.exe").is_err());
        assert!(expected_hash(&format!("{h}  x\n{h}  x\n"), "x").is_err());
        assert!(expected_hash("short  x", "x").is_err());
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn installed_copy_paths_windows_and_macos() {
        let local = Path::new(r"C:\Users\u\AppData\Local");
        let dir = local.join("Programs").join("Qorral");
        assert!(is_windows_installed_at(&dir.join("qorral-gui.exe"), local));
        let upper = PathBuf::from(dir.to_string_lossy().to_uppercase()).join("qorral.exe");
        assert!(is_windows_installed_at(&upper, local));
        assert!(!is_windows_installed_at(Path::new(r"C:\tools\qorral.exe"), local));

        let home = Path::new("/Users/alice");
        assert_eq!(
            macos_bundle_at(Path::new("/Applications/Qorral.app/Contents/MacOS/qorral-gui"), Some(home)),
            Some(PathBuf::from("/Applications/Qorral.app"))
        );
        assert_eq!(
            macos_bundle_at(Path::new("/Applications/Qorral.app/Contents/MacOS/qorral"), Some(home)),
            Some(PathBuf::from("/Applications/Qorral.app"))
        );
        assert_eq!(
            macos_bundle_at(Path::new("/Users/alice/Applications/Qorral.app/Contents/MacOS/qorral-gui"), Some(home)),
            Some(PathBuf::from("/Users/alice/Applications/Qorral.app"))
        );
        for non_installed in [
            "/Users/alice/Downloads/Qorral.app/Contents/MacOS/qorral-gui",
            "/Volumes/Qorral 0.1.0/Qorral.app/Contents/MacOS/qorral-gui",
            "/private/var/folders/xx/AppTranslocation/1234/d/Qorral.app/Contents/MacOS/qorral-gui",
            "/Users/alice/Development/qorral/target/release/qorral-gui",
            "/Applications/Other.app/Contents/MacOS/qorral-gui",
            "/Applications/Qorral.app/Contents/MacOS/other",
        ] {
            assert_eq!(
                macos_bundle_at(Path::new(non_installed), Some(home)),
                None,
                "{non_installed} must not be treated as an installed bundle"
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_bundle_self_update_swaps_atomically_after_process_exits() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        let root = std::env::temp_dir().join(format!("qorral-update-macos-swap-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let apps = root.join("Applications");
        let src_dir = root.join("src");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::create_dir_all(&src_dir).unwrap();

        let make_app = |dest: &Path, marker: &str, bundle_id: &str| {
            let macos_dir = dest.join("Contents/MacOS");
            std::fs::create_dir_all(&macos_dir).unwrap();
            for bin in ["qorral-gui", "qorral"] {
                let exe = macos_dir.join(bin);
                std::fs::write(&exe, format!("#!/bin/sh\necho {bin} {marker}\n")).unwrap();
                std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            std::fs::write(
                dest.join("Contents/Info.plist"),
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>qorral-gui</string>
<key>CFBundleIdentifier</key><string>{bundle_id}</string>
<key>CFBundleName</key><string>Qorral</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>{marker}</string>
</dict></plist>"#
                ),
            )
            .unwrap();
            assert!(
                Command::new("/usr/bin/codesign")
                    .args(["--force", "--sign", "-"])
                    .arg(macos_dir.join("qorral"))
                    .status()
                    .unwrap()
                    .success()
            );
            assert!(
                Command::new("/usr/bin/codesign")
                    .args(["--force", "--sign", "-"])
                    .arg(dest)
                    .status()
                    .unwrap()
                    .success()
            );
        };

        let target_app = apps.join("Qorral.app");
        make_app(&target_app, "1.0.0", BUNDLE_ID);

        let new_app = src_dir.join("Qorral.app");
        make_app(&new_app, "2.0.0", BUNDLE_ID);

        let zip_path = root.join("qorral-2.0.0-macos-arm64.zip");
        assert!(
            Command::new("/usr/bin/ditto")
                .args(["-c", "-k", "--sequesterRsrc", "--keepParent"])
                .arg(&new_app)
                .arg(&zip_path)
                .status()
                .unwrap()
                .success()
        );
        let zip_bytes = std::fs::read(&zip_path).unwrap();

        // Wrong bundle ID must be rejected before swapping anything.
        assert!(
            macos::launch_bundle_update(
                &zip_bytes,
                &v("2.0.0"),
                &target_app,
                BUNDLE_NAME,
                "dev.renner.other",
                std::process::id(),
                false,
            )
            .is_err()
        );

        // Spawn a short-lived dummy process that exits after 0.3s, simulating Qorral closing.
        let mut child = Command::new("/bin/sleep").arg("0.3").spawn().unwrap();
        let pid = child.id();
        macos::launch_bundle_update(&zip_bytes, &v("2.0.0"), &target_app, BUNDLE_NAME, BUNDLE_ID, pid, false).unwrap();
        let _ = child.wait();

        // Poll up to 5s for the detached swap helper to finish replacing the bundle.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut swapped = false;
        while std::time::Instant::now() < deadline {
            if let Ok(text) = std::fs::read_to_string(target_app.join("Contents/MacOS/qorral-gui"))
                && text.contains("2.0.0")
            {
                swapped = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(swapped, "macOS updater helper did not replace Qorral.app");
        assert!(
            Command::new("/usr/bin/codesign")
                .args(["--verify", "--strict", "--deep"])
                .arg(&target_app)
                .status()
                .unwrap()
                .success()
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn daily_stamp() {
        let dir = std::env::temp_dir().join(format!("qorral-update-test-{}", std::process::id()));
        let stamp = dir.join("update-check");
        let t0 = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        assert!(due(&stamp, t0));
        write_stamp(&stamp, t0).unwrap();
        assert!(!due(&stamp, t0 + Duration::from_secs(3600)));
        assert!(due(&stamp, t0 + Duration::from_secs(25 * 3600)));
        assert!(due(&stamp, t0 - Duration::from_secs(10)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
