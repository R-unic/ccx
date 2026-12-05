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
