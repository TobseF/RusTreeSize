# Builds the Windows portable ZIP and the NSIS installer on this machine (native MSVC build).
# Output goes to dist\ in the repository. CI instead cross-compiles on Linux (build-windows.sh).
#
# Usage (from the repository root):
#   powershell -ExecutionPolicy Bypass -File packaging\build-windows-local.ps1
#   powershell -ExecutionPolicy Bypass -File packaging\build-windows-local.ps1 -Makensis "C:\path\to\makensis.exe"
#
# The installer needs NSIS (makensis.exe). Without it, only the ZIP is built.

[CmdletBinding()]
param(
    [string]$Makensis = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# --- version: like packaging/version.sh without a CI tag: <Cargo version>-dev.<commit> ---
$cargoVersion = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"(.*)"' |
    Select-Object -First 1).Matches[0].Groups[1].Value
$sha = (git rev-parse --short=8 HEAD 2>$null)
if (-not $sha) { $sha = "local" }
$version = "$cargoVersion-dev.$sha"
Write-Host "Version: $version"

# --- build (same flags as CI, native target) ---
cargo build --release --locked --workspace
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

# The output folder depends on the target-dir setting, so ask cargo instead of guessing.
$targetDir = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory
$bin = Join-Path $targetDir "release"
Write-Host "Binaries: $bin"

$dist = Join-Path $root "dist"
New-Item -ItemType Directory -Force $dist | Out-Null

# --- portable ZIP: same content as build-windows.sh ---
$name = "rustreesize-$version-windows-x86_64-portable"
$work = Join-Path ([IO.Path]::GetTempPath()) "rustreesize-pack-$([guid]::NewGuid())"
$stage = Join-Path $work $name
New-Item -ItemType Directory -Force $stage | Out-Null
try {
    Copy-Item (Join-Path $bin "rustreesize.exe"), (Join-Path $bin "rustreesize-gui.exe") $stage
    Copy-Item "packaging\portable\rustreesize.ini", "README.md" $stage
    $zip = Join-Path $dist "$name.zip"
    Remove-Item $zip -ErrorAction SilentlyContinue
    Compress-Archive -Path $stage -DestinationPath $zip
} finally {
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
}

# --- installer ---
if (-not $Makensis) {
    $cmd = Get-Command makensis.exe -ErrorAction SilentlyContinue
    if ($cmd) {
        $Makensis = $cmd.Source
    } else {
        foreach ($p in @("${env:ProgramFiles(x86)}\NSIS\makensis.exe", "$env:ProgramFiles\NSIS\makensis.exe")) {
            if (Test-Path $p) { $Makensis = $p; break }
        }
    }
}

if (-not $Makensis) {
    Write-Warning "makensis.exe not found, installer skipped. Install NSIS (https://nsis.sourceforge.io) or pass -Makensis <path>."
} else {
    $setup = Join-Path $dist "rustreesize-$version-windows-x86_64-setup.exe"
    $version4 = ($version -split '-')[0] + ".0"
    # The directory defines end in a backslash, because NSIS appends the file names to them.
    # They are passed as unquoted variables: Windows PowerShell 5.1 turns a quoted trailing \ into \" and breaks the argument list.
    $binDefine = "-DBINDIR=$bin" + "\"
    $srcDefine = "-DSRCDIR=$root" + "\"
    & $Makensis -V2 "-DVERSION=$version" "-DVERSION4=$version4" $binDefine $srcDefine "-DOUTFILE=$setup" "packaging\windows\installer.nsi"
    if ($LASTEXITCODE -ne 0) { throw "makensis failed" }
}

Write-Host ""
Write-Host "Done. Files in ${dist}:"
Get-ChildItem $dist -Filter "rustreesize-$version*" | Format-Table Name, Length -AutoSize
