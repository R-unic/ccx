# Per-user install of ccx (no admin, no registry, nothing outside your profile).
# Installs the pre-built exe AND the source, so ccx runs out of the box and Claude can edit and rebuild it from inside ccx.
#   powershell -File tools\install.ps1                 -> %LOCALAPPDATA%\Programs\ccx\{ccx.exe, src\} + Start menu shortcut
#   powershell -File tools\install.ps1 -Uninstall      remove both (settings in %APPDATA%\ccx are kept; -Purge removes them too)
#   powershell -File tools\install.ps1 -Zip out.zip    portable zip (ccx.exe + src\) instead of installing (also the release asset)
# Installed copies update themselves from GitHub releases (docs\09-releases.md) while their source is unedited.
# Rebuilding from inside ccx needs the Rust toolchain (https://rustup.rs); running ccx does not.
param(
    [string]$Exe = "",
    [string]$Dir = (Join-Path $env:LOCALAPPDATA "Programs\ccx"),
    [string]$Zip = "",
    [switch]$Uninstall,
    [switch]$Purge
)
$ErrorActionPreference = "Stop"
$lnk = Join-Path ([Environment]::GetFolderPath("Programs")) "ccx.lnk"
$repo = Split-Path -Parent $PSScriptRoot

if ($Uninstall) {
    Get-Process ccx -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq (Join-Path $Dir "ccx.exe") } | Stop-Process -Force
    Remove-Item $lnk -ErrorAction SilentlyContinue
    if (Test-Path $Dir) { Remove-Item $Dir -Recurse -Force }
    if ($Purge) { Remove-Item (Join-Path $env:APPDATA "ccx") -Recurse -Force -ErrorAction SilentlyContinue }
    "Removed ccx" + $(if ($Purge) { " and its settings" } else { " (settings kept in $env:APPDATA\ccx)" })
    return
}

# The exe: -Exe, else the target dir from .cargo/config.toml, else .\target.
if (-not $Exe) {
    $td = Join-Path $repo "target"
    $cfg = Join-Path $repo ".cargo\config.toml"
    if (Test-Path $cfg) {
        $m = Select-String -Path $cfg -Pattern '^\s*target-dir\s*=\s*"([^"]+)"' | Select-Object -First 1
        if ($m) { $td = $m.Matches[0].Groups[1].Value }
    }
    $Exe = Join-Path $td "release\ccx.exe"
}
if (-not (Test-Path $Exe)) { throw "build first: cargo build --release -p ccx-app ($Exe)" }

# Copy the source tree next to the exe: what `cargo build -p ccx-app` and the tests need, nothing else.
# Not copied: .git, target dirs, .cargo (its target-dir points at this machine's D:), .claude, proto, docs\ref.
function Copy-Source([string]$To) {
    New-Item -ItemType Directory -Force $To | Out-Null
    foreach ($f in "Cargo.toml", "Cargo.lock", "README.md") { Copy-Item (Join-Path $repo $f) $To -Force }
    foreach ($d in "crates", "tools", "assets", "fixtures", "docs") {
        $src = Join-Path $repo $d
        if (-not (Test-Path $src)) { continue }
        # /MIR mirrors, so a reinstall drops files deleted from the source. robocopy exit codes below 8 are success.
        robocopy $src (Join-Path $To $d) /MIR /NJH /NJS /NFL /NDL /NP /XD target .git ref | Out-Null
        if ($LASTEXITCODE -ge 8) { throw "robocopy $d failed ($LASTEXITCODE)" }
    }
    $global:LASTEXITCODE = 0
}

if ($Zip) {
    $stage = Join-Path $env:TEMP ("ccx-zip-" + [guid]::NewGuid())
    New-Item -ItemType Directory $stage | Out-Null
    Copy-Item $Exe (Join-Path $stage "ccx.exe")
    Copy-Source (Join-Path $stage "src")
    if (Test-Path $Zip) { Remove-Item $Zip }
    Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $Zip
    Remove-Item $stage -Recurse -Force
    "Wrote $Zip (unzip anywhere and run ccx.exe; the src folder beside it is what Claude edits)"
    return
}

New-Item -ItemType Directory -Force $Dir | Out-Null
$dest = Join-Path $Dir "ccx.exe"
# A running copy keeps the file locked; close it first.
Get-Process ccx -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $dest } | Stop-Process -Force
# A previous in-app rebuild may have left renamed-aside exes.
Get-ChildItem $Dir -Filter "*.exe.old-*" -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
Copy-Item $Exe $dest -Force
Copy-Source (Join-Path $Dir "src")
# The stamp lets ccx's self-update tell an untouched install from one Claude has edited (then it leaves the source alone).
$ver = (Select-String -Path (Join-Path $repo "Cargo.toml") -Pattern '^\s*version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
@{ version = $ver; installed_at = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds() } | ConvertTo-Json | Set-Content (Join-Path $Dir "installed.json") -Encoding ascii
$sh = New-Object -ComObject WScript.Shell
$s = $sh.CreateShortcut($lnk)
$s.TargetPath = $dest
$s.WorkingDirectory = $Dir
$s.Description = "ccx, a fast front end for Claude Code"
$s.Save()
"Installed $dest, its source in $Dir\src, and the Start menu shortcut ($lnk)"
if (-not (Get-Command cargo -ErrorAction SilentlyContinue) -and -not (Test-Path (Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"))) {
    Write-Warning "Rust is not installed. ccx runs fine, but 'Claude, change ccx' needs it to rebuild: https://rustup.rs"
}
