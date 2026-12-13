# Preview screenshot harness for ccx: launches the app against the mock claude (no tokens, no real account),
# optionally drives a scenario, and saves the window as a PNG.
#   powershell -File tools\screenshot.ps1 [-Out shots\chat.png] [-Scenario simple] [-Prompt "hello"] [-Wait 4]
#                                         [-Size 1040x780] [-Pos 80,60] [-Theme dark|light] [-Exe D:\ccx-target\debug\ccx.exe]
#                                         [-Keys "^,"] [-Rows 0] [-Cwd DIR (default: the repo)] [-Build (rebuild into target-shot)]
# Scenarios are tools/mock-claude's (simple, perm_allow, perm_edit, ask, plan, image, limit, error, ...; comma list OK).
# -Keys is a SendKeys string sent after -Wait (e.g. "^," opens settings, "^+u" usage), then -Wait2 seconds pass.
# -Theme runs with an isolated APPDATA so your real settings.json and theme.json are neither read nor changed.
# The window is captured from the screen (a D3D window can't be read back with PrintWindow), so keep it unobscured.
param(
    [string]$Out = "shots\preview.png",
    [string]$Scenario = "simple",
    [string]$Prompt = "",
    [double]$Wait = 4,
    [double]$Wait2 = 1.5,
    [string]$Size = "1040x780",
    [string]$Pos = "80,60",
    [string]$Theme = "",
    [string]$Keys = "",
    [int]$Rows = 0,
    [string]$Exe = "",
    [string]$Cwd = "",
    [switch]$Build
)
$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot -Parent
# Own target dir: mock-claude bakes in its checkout's fixtures path, so a binary built by another checkout or
# worktree (e.g. a shared CARGO_TARGET_DIR) fails with "cannot read fixtures". Pass -Exe to use another build.
if (-not $Exe) {
    $Exe = Join-Path $root "target-shot\debug\ccx.exe"
    if ($Build -or -not (Test-Path $Exe)) {
        Push-Location $root
        $oldT = $env:CARGO_TARGET_DIR
        $env:CARGO_TARGET_DIR = Join-Path $root "target-shot"
        try { cargo build -p ccx-app -p mock-claude } finally { $env:CARGO_TARGET_DIR = $oldT; Pop-Location }
        if ($LASTEXITCODE) { throw "cargo build failed" }
    }
}
if (-not (Test-Path $Exe)) { throw "ccx.exe not found at $Exe (cargo build -p ccx-app -p mock-claude)" }
if (-not (Test-Path (Join-Path (Split-Path $Exe) "mock-claude.exe"))) { throw "mock-claude.exe missing next to $Exe (cargo build -p mock-claude)" }

$w, $h = $Size -split "x"
$x, $y = $Pos -split ","
$argv = @("--mock", "--new-instance", "--idle-exit", "0", "--scenario", $Scenario, "--bounds", "$x,$y,$w,$h", "--cwd", "`"$(if ($Cwd) { $Cwd } else { $root })`"")
if ($Prompt) { $argv += @("--auto-prompt", "`"$Prompt`"") }
if ($Rows -gt 0) { $argv += @("--load", "$Rows") }

$sandbox = $null
$oldAppData = $env:APPDATA
if ($Theme) {
    $sandbox = Join-Path $env:TEMP ("ccx-shot-" + [guid]::NewGuid().ToString("N"))
    $dir = Join-Path $sandbox "ccx"
    New-Item -ItemType Directory -Force $dir | Out-Null
    $mode = if ($Theme -eq "light") { "light" } else { "dark" }
    # No BOM (Windows PowerShell's -Encoding utf8 adds one, which the settings parser rejects).
    [IO.File]::WriteAllText((Join-Path $dir "settings.json"), "{`"theme`":`"$mode`"}", (New-Object Text.UTF8Encoding $false))
    $env:APPDATA = $sandbox
}

Add-Type -AssemblyName System.Drawing, System.Windows.Forms
Add-Type @"
using System; using System.Runtime.InteropServices;
public static class ShotWin {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int a, out RECT r, int sz);
}
"@

$proc = $null
try {
    $proc = Start-Process -FilePath $Exe -ArgumentList $argv -PassThru
    $env:APPDATA = $oldAppData
    # Wait for the main window, then let the scenario play out.
    $deadline = (Get-Date).AddSeconds(30)
    while (-not $proc.HasExited -and $proc.MainWindowHandle -eq [IntPtr]::Zero -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 200; $proc.Refresh() }
    if ($proc.HasExited) { throw "ccx exited early (code $($proc.ExitCode)); see the ccx log" }
    if ($proc.MainWindowHandle -eq [IntPtr]::Zero) { throw "no ccx window after 30s" }
    $hwnd = $proc.MainWindowHandle
    [ShotWin]::ShowWindow($hwnd, 9) | Out-Null
    [ShotWin]::SetForegroundWindow($hwnd) | Out-Null
    Start-Sleep -Seconds $Wait
    if ($Keys) {
        [ShotWin]::SetForegroundWindow($hwnd) | Out-Null
        [System.Windows.Forms.SendKeys]::SendWait($Keys)
        Start-Sleep -Seconds $Wait2
    }
    $r = New-Object ShotWin+RECT
    if ([ShotWin]::DwmGetWindowAttribute($hwnd, 9, [ref]$r, 16) -ne 0) { throw "could not read window bounds" }
    $bw = $r.R - $r.L; $bh = $r.B - $r.T
    $bmp = New-Object System.Drawing.Bitmap $bw, $bh
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($r.L, $r.T, 0, 0, $bmp.Size)
    $g.Dispose()
    $outPath = if ([IO.Path]::IsPathRooted($Out)) { $Out } else { Join-Path $root $Out }
    New-Item -ItemType Directory -Force (Split-Path $outPath) | Out-Null
    $bmp.Save($outPath, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    "saved $outPath (${bw}x${bh})"
}
finally {
    $env:APPDATA = $oldAppData
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force }
    if ($sandbox) { Remove-Item -Recurse -Force $sandbox -ErrorAction SilentlyContinue }
}
