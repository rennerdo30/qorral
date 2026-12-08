# Builds the Windows packages into artifacts/installer:
#   qorral-<version>-windows-x64-setup.exe
#   qorral-<version>-windows-x64.zip
#   SHA256SUMS.txt
# Build only: never installs Qorral, never runs setup, never changes PATH.
#
#   scripts\package.ps1 [-MakeNsis <makensis.exe>] [-BinDir <folder with qorral.exe + qorral-gui.exe>] [-Arch x64|arm64]
[CmdletBinding()]
param(
    [string]$MakeNsis = $(if ($env:QORRAL_MAKENSIS) { $env:QORRAL_MAKENSIS } else { Join-Path (Split-Path -Parent $PSScriptRoot) 'artifacts/tools/nsis-3.13/makensis.exe' }),
    [string]$BinDir,
    [ValidateSet('x64', 'arm64')][string]$Arch = 'x64',
    [switch]$FetchNsis
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$toml = Get-Content -LiteralPath (Join-Path $root 'Cargo.toml') -Raw
if ($toml -notmatch '(?m)^\[workspace\.package\][\s\S]*?^version\s*=\s*"([^"]+)"') { throw 'No workspace version in Cargo.toml' }
$version = $Matches[1]
if ($version -notmatch '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-[0-9A-Za-z]+(?:\.[0-9A-Za-z]+)*)?$') { throw "Unexpected version: $version" }
$numeric = "$($Matches[1]).$($Matches[2]).$($Matches[3]).0"

if (!(Test-Path -LiteralPath $MakeNsis -PathType Leaf)) {
    if ($FetchNsis) {
        $nsisDest = Split-Path -Parent (Split-Path -Parent $MakeNsis)
        if (!$nsisDest) { $nsisDest = Join-Path $root 'artifacts/tools' }
        $MakeNsis = & (Join-Path $PSScriptRoot 'fetch-nsis.ps1') -Destination $nsisDest
    } else {
        throw "NSIS compiler not found at '$MakeNsis'. Pass -FetchNsis or run scripts/fetch-nsis.ps1."
    }
}
Write-Host "Qorral $version ($Arch) from commit $(& git -C $root rev-parse --short HEAD)"

function Invoke-Bounded([string]$File, [string[]]$Arguments, [int]$Seconds, [hashtable]$Env = @{}) {
    $info = [Diagnostics.ProcessStartInfo]::new($File)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.WorkingDirectory = $root
    foreach ($k in $Env.Keys) { $info.Environment[$k] = $Env[$k] }
    foreach ($a in $Arguments) { $info.ArgumentList.Add($a) }
    $p = [Diagnostics.Process]::Start($info)
    Write-Host "Started PID $($p.Id): $(Split-Path -Leaf $File) (timeout $Seconds s)"
    $out = $p.StandardOutput.ReadToEndAsync()
    $err = $p.StandardError.ReadToEndAsync()
    try {
        if (!$p.WaitForExit($Seconds * 1000)) {
            $p.Kill($true)
            $p.WaitForExit()
            throw "$File timed out after $Seconds s"
        }
        $o = $out.GetAwaiter().GetResult(); if ($o) { Write-Host $o }
        $e = $err.GetAwaiter().GetResult(); if ($e) { Write-Host $e }
        if ($p.ExitCode) { throw "$File failed ($($p.ExitCode))" }
        return $o
    } finally { $p.Dispose() }
}

$cargo = (Get-Command cargo -ErrorAction Stop).Source
if (!$BinDir) {
    $rustTarget = if ($Arch -eq 'arm64') { 'aarch64-pc-windows-msvc' } else { 'x86_64-pc-windows-msvc' }
    $buildEnv = @{
        'CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS'  = '-C target-feature=+crt-static'
        'CARGO_TARGET_AARCH64_PC_WINDOWS_MSVC_RUSTFLAGS' = '-C target-feature=+crt-static'
    }
    Invoke-Bounded $cargo @('build', '--release', '--locked', '-j', '8', '-p', 'qorral', '--target', $rustTarget) 3600 $buildEnv | Out-Null
    $meta = Invoke-Bounded $cargo @('metadata', '--format-version', '1', '--no-deps') 120 | ConvertFrom-Json
    $BinDir = Join-Path (Join-Path $meta.target_directory $rustTarget) 'release'
}

$cliExe = Join-Path $BinDir 'qorral.exe'
$guiExe = Join-Path $BinDir 'qorral-gui.exe'
if (!(Test-Path -LiteralPath $cliExe -PathType Leaf)) { throw "Missing qorral.exe in $BinDir" }
if (!(Test-Path -LiteralPath $guiExe -PathType Leaf)) { throw "Missing qorral-gui.exe in $BinDir" }

$out = Join-Path $root 'artifacts/installer'
New-Item -ItemType Directory -Force -Path $out | Out-Null
$stage = Join-Path $out ('stage-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $stage | Out-Null
try {
    Copy-Item -LiteralPath $cliExe -Destination $stage
    Copy-Item -LiteralPath $guiExe -Destination $stage
    Copy-Item -LiteralPath (Join-Path $root 'LICENSE') -Destination (Join-Path $stage 'LICENSE.txt')
    $notices = Join-Path $stage 'THIRD-PARTY-NOTICES.txt'
    if (Get-Command cargo-about -ErrorAction SilentlyContinue) {
        Invoke-Bounded $cargo @('about', 'generate', '-o', $notices, (Join-Path $root 'about.hbs')) 600 | Out-Null
    } else {
        Write-Warning 'cargo-about is not installed: writing a local test notice. Release builds generate the real one in CI.'
        "Third-party notices are generated in CI release builds.`r`nThis is a local test package of Qorral $version." | Set-Content -LiteralPath $notices -Encoding utf8
    }

    $setup = Join-Path $out "qorral-$version-windows-$Arch-setup.exe"
    Invoke-Bounded $MakeNsis @(
        '-V3',
        '-INPUTCHARSET', 'UTF8',
        "-DVERSION=$version",
        "-DVI_VERSION=$numeric",
        "-DARCH=$Arch",
        "-DSRC=$stage",
        "-DOUTFILE=$setup",
        (Join-Path $root 'installer/qorral.nsi')
    ) 300 | Out-Null

    $zip = Join-Path $out "qorral-$version-windows-$Arch.zip"
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip }
    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip
} finally {
    Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
}

$lines = foreach ($f in @($setup, $zip)) {
    $h = (Get-FileHash -LiteralPath $f -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Host ('{0:N0} bytes  {1}' -f (Get-Item -LiteralPath $f).Length, $f)
    "$h  $(Split-Path -Leaf $f)"
}
# sha256sum format with LF endings, the contract with the in-app updater.
[IO.File]::WriteAllText((Join-Path $out 'SHA256SUMS.txt'), (($lines -join "`n") + "`n"))
Write-Host "Wrote $(Join-Path $out 'SHA256SUMS.txt')"
