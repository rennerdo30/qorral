# Installer lifecycle test. CI ONLY: installs Qorral for the current user,
# verifies files, shortcuts, Installed Apps registry, User PATH registration,
# silent reinstall, locked-exe refusal, and clean uninstall (including PATH cleanup).
# Refuses to run outside GitHub Actions so it can never touch a real profile.
#   scripts/test-installer.ps1 -Setup <qorral-x.y.z-windows-x64-setup.exe> -Version <x.y.z>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Setup,
    [Parameter(Mandatory)][string]$Version
)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'test-installer.ps1 runs only on disposable CI runners.' }

$dir = Join-Path $env:LOCALAPPDATA 'Programs\Qorral'
$cli = Join-Path $dir 'qorral.exe'
$gui = Join-Path $dir 'qorral-gui.exe'
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Qorral'

function Run([string]$File, [string[]]$Arguments, [int]$Seconds = 120) {
    $p = Start-Process -FilePath $File -ArgumentList $Arguments -PassThru
    if (!$p.WaitForExit($Seconds * 1000)) { $p.Kill(); throw "$File $Arguments timed out" }
    return $p.ExitCode
}

function Get-UserPathEntries {
    $raw = (Get-ItemProperty -LiteralPath 'HKCU:\Environment' -Name Path -ErrorAction SilentlyContinue).Path
    if (!$raw) { return @() }
    return ($raw -split ';') | ForEach-Object { $_.Trim().TrimEnd('\') } | Where-Object { $_ }
}

function Assert-Installed {
    foreach ($f in 'qorral.exe', 'qorral-gui.exe', 'LICENSE.txt', 'THIRD-PARTY-NOTICES.txt', 'Uninstall.exe', '.renner-install.ini') {
        if (!(Test-Path -LiteralPath (Join-Path $dir $f))) { throw "$f missing in $dir" }
    }
    $entry = Get-ItemProperty -LiteralPath $key
    if ($entry.DisplayVersion -ne $Version) { throw "DisplayVersion is '$($entry.DisplayVersion)', expected $Version" }
    if (!(Test-Path -LiteralPath (Join-Path ([Environment]::GetFolderPath('Programs')) 'Qorral.lnk'))) { throw 'Start menu shortcut missing' }
    $entries = Get-UserPathEntries
    $normDir = $dir.TrimEnd('\')
    if (!($entries | Where-Object { $_.Equals($normDir, [StringComparison]::OrdinalIgnoreCase) })) {
        throw "User PATH does not contain '$dir' (PATH: $($entries -join ';'))"
    }
    $out = Join-Path $env:RUNNER_TEMP 'qorral-version.txt'
    $p = Start-Process -FilePath $cli -ArgumentList '--version' -RedirectStandardOutput $out -PassThru -NoNewWindow
    if (!$p.WaitForExit(30000)) { $p.Kill(); throw 'qorral --version timed out' }
    $line = (Get-Content -LiteralPath $out -Raw).Trim()
    if ($line -ne "qorral $Version") { throw "qorral --version printed '$line'" }
}

Write-Host '1. Silent install (/S /NORUNTIME)'
if ((Run $Setup @('/S', '/NORUNTIME'))) { throw 'Setup failed' }
Assert-Installed

Write-Host '2. Silent reinstall over existing copy (what /S /UPDATE does)'
if ((Run $Setup @('/S', '/NORUNTIME'))) { throw 'Reinstall failed' }
Assert-Installed

Write-Host '3. A locked qorral-gui.exe makes silent setup wait ~30 s and refuse'
$lock = [IO.File]::Open($gui, 'Open', 'Read', 'Read')
try {
    $started = Get-Date
    $code = Run $Setup @('/S', '/NORUNTIME') 90
    $waited = ((Get-Date) - $started).TotalSeconds
} finally { $lock.Dispose() }
if ($code -eq 0) { throw 'Setup replaced a locked qorral-gui.exe' }
if ($waited -lt 25) { throw "Setup gave up after $([int]$waited) s instead of waiting about 30 s" }
Write-Host ("   setup refused with exit code {0} after {1:N0} s" -f $code, $waited)
Assert-Installed

Write-Host '4. Silent uninstall (removes files, registry, and User PATH entry)'
if ((Run (Join-Path $dir 'Uninstall.exe') @('/S'))) { throw 'Uninstall failed' }
$deadline = (Get-Date).AddSeconds(30)
while ((Test-Path -LiteralPath $cli) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 250 }
if (Test-Path -LiteralPath $cli) { throw 'qorral.exe still present after uninstall' }
if (Test-Path -LiteralPath $gui) { throw 'qorral-gui.exe still present after uninstall' }
if (Test-Path -LiteralPath $key) { throw 'Installed apps entry still present' }
$after = Get-UserPathEntries
$normDir = $dir.TrimEnd('\')
if ($after | Where-Object { $_.Equals($normDir, [StringComparison]::OrdinalIgnoreCase) }) {
    throw "User PATH still contains '$dir' after uninstall"
}
Write-Host 'Installer lifecycle passed.'
