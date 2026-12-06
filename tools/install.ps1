# Per-user install of ccx (personal use: no admin, no registry, nothing outside your profile).
#   powershell -File tools\install.ps1                 copy the release build to %LOCALAPPDATA%\Programs\ccx + Start menu shortcut
#   powershell -File tools\install.ps1 -Uninstall      remove both (settings in %APPDATA%\ccx are kept; -Purge removes them too)
#   powershell -File tools\install.ps1 -Zip out.zip    portable zip of ccx.exe instead of installing
param(
    [string]$Exe = "D:\ccx-target\release\ccx.exe",
    [string]$Dir = (Join-Path $env:LOCALAPPDATA "Programs\ccx"),
    [string]$Zip = "",
    [switch]$Uninstall,
    [switch]$Purge
)
$ErrorActionPreference = "Stop"
$lnk = Join-Path ([Environment]::GetFolderPath("Programs")) "ccx.lnk"

if ($Uninstall) {
    Get-Process ccx -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq (Join-Path $Dir "ccx.exe") } | Stop-Process -Force
    Remove-Item $lnk -ErrorAction SilentlyContinue
    if (Test-Path $Dir) { Remove-Item $Dir -Recurse -Force }
    if ($Purge) { Remove-Item (Join-Path $env:APPDATA "ccx") -Recurse -Force -ErrorAction SilentlyContinue }
    "Removed ccx" + $(if ($Purge) { " and its settings" } else { " (settings kept in $env:APPDATA\ccx)" })
    return
}

if (-not (Test-Path $Exe)) { throw "build first: cargo build --release -p ccx-app ($Exe)" }

if ($Zip) {
    $stage = Join-Path $env:TEMP ("ccx-zip-" + [guid]::NewGuid())
    New-Item -ItemType Directory $stage | Out-Null
    Copy-Item $Exe (Join-Path $stage "ccx.exe")
    if (Test-Path $Zip) { Remove-Item $Zip }
    Compress-Archive -Path (Join-Path $stage "ccx.exe") -DestinationPath $Zip
    Remove-Item $stage -Recurse -Force
    "Wrote $Zip (unzip anywhere and run ccx.exe)"
    return
}

New-Item -ItemType Directory -Force $Dir | Out-Null
$dest = Join-Path $Dir "ccx.exe"
# A running copy keeps the file locked; close it first.
Get-Process ccx -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $dest } | Stop-Process -Force
Copy-Item $Exe $dest -Force
$sh = New-Object -ComObject WScript.Shell
$s = $sh.CreateShortcut($lnk)
$s.TargetPath = $dest
$s.WorkingDirectory = $Dir
$s.Description = "ccx, a fast front end for Claude Code"
$s.Save()
"Installed $dest and the Start menu shortcut ($lnk)"
