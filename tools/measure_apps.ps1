# ccx against the official Claude desktop app, measured the same way from outside (no prompt is sent, no tokens).
#   powershell -NoProfile -File tools\measure_apps.ps1 [-Runs 8] [-SettleSeconds 20] [-IdleSeconds 30] [-Csv out.csv]
# Each run launches one app, times the first visible window, lets it settle, then reads memory and CPU over the whole
# process tree. The arms are interleaved so background load hits all of them alike. The official app must not be running:
# the script refuses to start, and it only stops processes of the app it launched.
param(
    [string]$Ccx = "D:\ccx-target\release\ccx.exe",
    [string]$Official = "",
    [int]$Runs = 8,
    [int]$SettleSeconds = 20,
    [int]$IdleSeconds = 30,
    [string]$Csv = ""
)
$ErrorActionPreference = "Stop"
if (-not $Official) {
    $dir = Get-ChildItem "$env:LOCALAPPDATA\AnthropicClaude" -Directory -Filter "app-*" |
        Sort-Object { [version]$_.Name.Substring(4) } | Select-Object -Last 1
    $Official = Join-Path $dir.FullName "claude.exe"
}
if (-not (Test-Path $Ccx)) { throw "build first: cargo build --release -p ccx-app -p mock-claude ($Ccx)" }
if (-not (Test-Path $Official)) { throw "official app not found: $Official" }

$officialRoot = "$env:LOCALAPPDATA\AnthropicClaude\*"
function Get-Official { @(Get-CimInstance Win32_Process -Filter "Name='claude.exe'" | Where-Object { $_.ExecutablePath -like $officialRoot }) }
if ((Get-Official).Count) { throw "the official app is running; quit it first (tray icon > Quit)" }

# The launched process and every descendant.
function Get-Tree([int]$root) {
    $all = Get-CimInstance Win32_Process
    $ids = New-Object System.Collections.Generic.HashSet[int]
    [void]$ids.Add($root)
    do {
        $before = $ids.Count
        foreach ($p in $all) { if ($ids.Contains([int]$p.ParentProcessId)) { [void]$ids.Add([int]$p.ProcessId) } }
    } while ($ids.Count -ne $before)
    @($all | Where-Object { $ids.Contains([int]$_.ProcessId) })
}

function Get-CpuSeconds($ids) {
    $t = 0.0
    foreach ($p in Get-Process -Id $ids -ErrorAction SilentlyContinue) { $t += $p.TotalProcessorTime.TotalSeconds }
    $t
}

$common = @("--mock", "--single-instance", "--new-instance", "--idle-exit", "0")
$arms = @(
    @{ Name = "official"; Exe = $Official; Args = @() },
    @{ Name = "ccx-empty"; Exe = $Ccx; Args = $common },
    @{ Name = "ccx-2000"; Exe = $Ccx; Args = $common + @("--load", "2000") }
)

$results = @()
for ($run = 1; $run -le $Runs; $run++) {
    foreach ($arm in $arms) {
        $load = (Get-CimInstance Win32_Processor).LoadPercentage
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        if ($arm.Args.Count) { $p = Start-Process $arm.Exe -ArgumentList $arm.Args -PassThru }
        else { $p = Start-Process $arm.Exe -PassThru }
        $window = $null
        while ($sw.Elapsed.TotalSeconds -lt 30) {
            if ($arm.Name -eq "official") { $candidates = Get-Process claude -ErrorAction SilentlyContinue | Where-Object { $_.Path -like $officialRoot } }
            else { $candidates = Get-Process -Id $p.Id -ErrorAction SilentlyContinue }
            if ($candidates | Where-Object { $_.MainWindowHandle -ne 0 }) { $window = $sw.Elapsed.TotalSeconds; break }
            Start-Sleep -Milliseconds 20
        }
        Start-Sleep -Seconds $SettleSeconds
        $tree = Get-Tree $p.Id
        if ($arm.Name -eq "official") {
            $tree = @($tree) + @(Get-Official | Where-Object { $tree.ProcessId -notcontains $_.ProcessId })
        }
        $ids = @($tree | ForEach-Object { [int]$_.ProcessId })
        $cpu0 = Get-CpuSeconds $ids
        $idle = [System.Diagnostics.Stopwatch]::StartNew()
        Start-Sleep -Seconds $IdleSeconds
        $cpu1 = Get-CpuSeconds $ids
        $seconds = $idle.Elapsed.TotalSeconds
        $private = 0.0
        foreach ($id in $ids) {
            $c = Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$id"
            if ($c) { $private += [double]$c.WorkingSetPrivate }
        }
        $row = [pscustomobject]@{
            Run = $run; Arm = $arm.Name
            WindowSeconds = if ($window) { [math]::Round($window, 2) } else { $null }
            PrivateMB = [math]::Round($private / 1MB, 1)
            Processes = $ids.Count
            IdleCpuPercent = [math]::Round(($cpu1 - $cpu0) / $seconds * 100, 2)
            SystemLoad = $load
            Names = (($tree | Group-Object Name | ForEach-Object { "$($_.Name) x$($_.Count)" }) -join ", ")
        }
        $results += $row
        "run $run $($arm.Name): window $($row.WindowSeconds) s, $($row.PrivateMB) MB, $($row.Processes) processes, CPU $($row.IdleCpuPercent) %, load $load %"
        foreach ($id in $ids) { Stop-Process -Id $id -Force -ErrorAction SilentlyContinue }
        Start-Sleep -Seconds 4
        foreach ($left in Get-Official) { Stop-Process -Id $left.ProcessId -Force -ErrorAction SilentlyContinue }
    }
}

function Get-Median($values) {
    $s = @($values | Sort-Object)
    if (-not $s.Count) { return $null }
    ($s[[math]::Floor(($s.Count - 1) / 2)] + $s[[math]::Floor($s.Count / 2)]) / 2
}
""
"Official app: $Official"
foreach ($arm in $arms) {
    $r = @($results | Where-Object Arm -eq $arm.Name)
    foreach ($m in "WindowSeconds", "PrivateMB", "Processes", "IdleCpuPercent") {
        $v = @($r | ForEach-Object { $_.$m } | Where-Object { $null -ne $_ })
        $range = $v | Measure-Object -Minimum -Maximum
        "{0,-10} {1,-15} median {2}  min {3}  max {4}  (n={5})" -f $arm.Name, $m, (Get-Median $v), $range.Minimum, $range.Maximum, $v.Count
    }
    "{0,-10} last run: {1}" -f $arm.Name, $r[-1].Names
}
if ($Csv) { $results | Export-Csv -NoTypeInformation -Encoding utf8 $Csv }
