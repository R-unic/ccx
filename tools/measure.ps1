# M6 measurements for ccx (release build, mock claude, no tokens, no real account touched).
#   powershell -File tools\measure.ps1 [-Exe D:\ccx-target\release\ccx.exe] [-Rows 2000] [-Runs 8] [-IdleSeconds 15]
# Reports: cold-start-to-first-frame (each run), private working set (idle, with Rows rows), idle CPU.
param(
    [string]$Exe = "D:\ccx-target\release\ccx.exe",
    [int]$Rows = 2000,
    [int]$Runs = 8,
    [int]$IdleSeconds = 15
)
$ErrorActionPreference = "Stop"
if (-not (Test-Path $Exe)) { throw "build first: cargo build --release -p ccx-app -p mock-claude ($Exe)" }
$common = @("--mock", "--single-instance", "--new-instance", "--idle-exit", "0")

function Start-Ccx([string[]]$extra, [string]$errFile) {
    Start-Process -FilePath $Exe -ArgumentList ($common + $extra) -PassThru -RedirectStandardError $errFile -WindowStyle Minimized
}

# 1. Cold start: time from process start to the first frame, as the app itself reports it.
$starts = @()
for ($i = 0; $i -lt $Runs; $i++) {
    $err = Join-Path $env:TEMP "ccx-measure-$i.err"
    $p = Start-Ccx @("--stats", "--exit-after", "4") $err
    $p.WaitForExit(20000) | Out-Null
    $line = (Get-Content $err -ErrorAction SilentlyContinue | Where-Object { $_ -match "first frame" } | Select-Object -First 1)
    if ($line -match "first frame ([\d\.]+)(ms|s)") {
        $v = [double]$Matches[1]; if ($Matches[2] -eq "ms") { $v = $v / 1000 }
        $starts += $v
    }
}
"Cold start to first frame (s), $($starts.Count) runs: " + (($starts | ForEach-Object { "{0:N2}" -f $_ }) -join " ")
if ($starts.Count) {
    $sorted = $starts | Sort-Object
    "  median {0:N2}  min {1:N2}  max {2:N2}  (first run of a fresh exe is slower: AV scan)" -f $sorted[[int]($sorted.Count / 2)], $sorted[0], $sorted[-1]
}

# 2. Idle memory and CPU with a long session open.
$err = Join-Path $env:TEMP "ccx-measure-idle.err"
$p = Start-Ccx @("--load", "$Rows") $err
Start-Sleep -Seconds 6
$p.Refresh()
$cpu0 = (Get-Process -Id $p.Id).TotalProcessorTime.TotalSeconds
Start-Sleep -Seconds $IdleSeconds
$q = Get-Process -Id $p.Id
$cpu1 = $q.TotalProcessorTime.TotalSeconds
# Private working set, the same counter the M2 numbers used.
$inst = (Get-Counter "\Process(ccx*)\ID Process").CounterSamples | Where-Object { $_.CookedValue -eq $p.Id } | Select-Object -First 1
$pws = $null
if ($inst) {
    $name = ($inst.Path -replace '.*\\process\((.*)\)\\id process', '$1')
    $pws = (Get-Counter "\Process($name)\Working Set - Private").CounterSamples[0].CookedValue
}
$children = @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $($p.Id)")
"Idle with $Rows rows: private working set {0:N1} MB; CPU {1:N2}% of one core over {2}s; child processes: {3}" -f ($pws / 1MB), (($cpu1 - $cpu0) / $IdleSeconds * 100), $IdleSeconds, $children.Count
Stop-Process -Id $p.Id -Force

# 3. Several live sessions (M4b P4): ccx's own private working set and the child processes with 1, 2 and 4 mock sessions.
#    Mock `claude` is tiny, so the child figures are a floor; real `claude` processes cost far more each.
function Get-Pws([int]$id) {
    # The CIM perf class is instant; Get-Counter with a wildcard instance walks every process and can take minutes.
    $r = Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter "IDProcess=$id"
    if ($r) { [double]$r.WorkingSetPrivate } else { 0 }
}
foreach ($n in 1, 2, 4) {
    $env:CCX_BENCH_SESSIONS = "$n"
    $err = Join-Path $env:TEMP "ccx-measure-sessions.err"
    $p = Start-Ccx @("--auto-prompt", "hello", "--load", "$Rows") $err
    Start-Sleep -Seconds 8
    $kids = @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $($p.Id)")
    $app = Get-Pws $p.Id
    $kidMb = 0; foreach ($k in $kids) { $kidMb += (Get-Pws $k.ProcessId) }
    "{0} live session(s): ccx private working set {1:N1} MB; {2} child process(es), {3:N1} MB together" -f $n, ($app / 1MB), $kids.Count, ($kidMb / 1MB)
    Stop-Process -Id $p.Id -Force
    Start-Sleep -Seconds 1
}
Remove-Item Env:\CCX_BENCH_SESSIONS -ErrorAction SilentlyContinue
