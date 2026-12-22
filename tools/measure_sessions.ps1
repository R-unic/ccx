# M9.0: what the window costs while several mock sessions stream at once (no tokens, no real account).
#   powershell -File tools\measure_sessions.ps1 [-Exe D:\ccx-target\release\ccx.exe] [-Counts 1,2,4,8] [-Seconds 20] [-Scenario stream:3000] [-DelayMs 5] [-Rows 0] [-Minimized]
# Per count it runs one ccx with CCX_BENCH_SESSIONS=N (the first session is on screen, the others are parked) and
# reads the `--stats` lines (2 s windows): renders/s, render/pump/parked time (median and longest), wakes/s, plus
# the process CPU (whole run, startup included). Only windows with the sessions streaming count: the first (startup) one and the idle tail are dropped.
param(
    [string]$Exe = "D:\ccx-target\release\ccx.exe",
    [int[]]$Counts = @(1, 2, 4, 8),
    [int]$Seconds = 20,
    [string]$Scenario = "stream:3000",
    [int]$DelayMs = 5,
    [int]$Rows = 0,
    [switch]$Minimized
)
$ErrorActionPreference = "Stop"
if (-not (Test-Path $Exe)) { throw "build first: cargo build --release -p ccx-app -p mock-claude ($Exe)" }
$style = if ($Minimized) { "Minimized" } else { "Normal" }

function Get-Median([double[]]$v) {
    if (-not $v.Count) { return 0 }
    $s = $v | Sort-Object
    $s[[int]($s.Count / 2)]
}

"sessions  renders/s  render_ms p50/max  pump_ms p50/max  parked_ms p50/max  wakes/s  cpu%"
foreach ($n in $Counts) {
    $err = Join-Path $env:TEMP "ccx-m90-$n.err"
    $env:CCX_BENCH_SESSIONS = "$n"
    $env:CCX_MAX_LIVE = "$([Math]::Max($n, 4))"
    $argv = @("--mock", "--single-instance", "--new-instance", "--idle-exit", "0", "--stats",
        "--scenario", $Scenario, "--delay-ms", "$DelayMs", "--auto-prompt", "hello", "--exit-after", "$Seconds")
    if ($Rows -gt 0) { $argv += @("--load", "$Rows") }
    $p = Start-Process -FilePath $Exe -ArgumentList $argv -PassThru -RedirectStandardError $err -WindowStyle $style
    # CPU of the streaming part only: sample the process while it runs, from 6 s in to 4 s before it exits.
    Start-Sleep -Seconds 6
    $c0 = (Get-Process -Id $p.Id -ErrorAction SilentlyContinue).TotalProcessorTime.TotalSeconds
    Start-Sleep -Seconds ([Math]::Max($Seconds - 12, 1))
    $c1 = (Get-Process -Id $p.Id -ErrorAction SilentlyContinue).TotalProcessorTime.TotalSeconds
    $span = [Math]::Max($Seconds - 12, 1)
    $null = $p.WaitForExit(($Seconds + 30) * 1000)
    if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force }
    $cpu = $c1 - $c0
    $lines = @(Get-Content $err | Where-Object { $_ -match "renders/s=" } | Select-Object -Skip 1)
    if (-not $lines.Count) { "{0,8}  no stats lines (see $err)" -f $n; continue }
    $rx = 'renders/s=\s*([\d\.]+).*render_ms p50=([\d\.]+) max=([\d\.]+) pump_ms p50=([\d\.]+) max=([\d\.]+) parked_ms p50=([\d\.]+) max=([\d\.]+) wakes/s=([\d\.]+)'
    $win = @($lines | ForEach-Object { if ($_ -match $rx -and [double]$Matches[8] -gt 1) { , @(1..8 | ForEach-Object { [double]$Matches[$_] }) } })
    $col = { param($i) @($win | ForEach-Object { $_[$i] }) }
    $avg = { param($i) (& $col $i | Measure-Object -Average).Average }
    $top = { param($i) (& $col $i | Measure-Object -Maximum).Maximum }
    # renders/s, then the median of the windows' medians and the longest of the windows' longest.
    "{0,8}  {1,9:N1}  {2,7:N2}/{3,6:N2}  {4,6:N2}/{5,6:N2}  {6,7:N2}/{7,6:N2}  {8,7:N1}  {9,4:N0}" -f $n, (& $avg 0),
        (Get-Median (& $col 1)), (& $top 2), (Get-Median (& $col 3)), (& $top 4), (Get-Median (& $col 5)), (& $top 6), (& $avg 7), ($cpu / $span * 100)
}
Remove-Item Env:\CCX_BENCH_SESSIONS, Env:\CCX_MAX_LIVE -ErrorAction SilentlyContinue
