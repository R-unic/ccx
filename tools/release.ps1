# Decides whether ccx is due a release, and if so prepares it: next version, Cargo.toml / Cargo.lock bump,
# CHANGELOG.md section and release notes. It does NOT build, commit, tag or publish; .github/workflows/release.yml does
# that after the build succeeds. Runs the same on a laptop (-DryRun) and in CI. Rules and how to steer them: docs/09-releases.md.
#
#   powershell -File tools\release.ps1 -DryRun            what would be released now, nothing written
#   powershell -File tools\release.ps1 -Force -Bump patch prepare a release even if few changes are pending
#
# A release is due when at least -Threshold user-visible commits have landed since the last v* tag, or any has been
# waiting longer than -MaxAgeDays. Commit subjects decide the rest:
#   feat: / unprefixed  -> Features (minor bump)      fix: / "Fix ..."  -> Fixes (patch bump if only fixes)
#   perf: refactor:     -> Other changes              docs: readme: test: chore: ci: build: style: -> hidden, not counted
#   "type!:" or a "BREAKING CHANGE" line in the body -> major bump (minor while the version is 0.x)
#   "[skip release]" anywhere in the message hides a commit.
param(
    [int]$Threshold = 3,
    [int]$MaxAgeDays = 14,
    [ValidateSet("auto", "patch", "minor", "major")][string]$Bump = "auto",
    [switch]$Force,
    [switch]$DryRun,
    [string]$NotesFile = "release-notes.md",
    [string]$Repo = $(if ($env:GITHUB_REPOSITORY) { $env:GITHUB_REPOSITORY } else { "R-unic/ccx" })
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

function Out-Flag([string]$name, [string]$value) {
    if ($env:GITHUB_OUTPUT) { "$name=$value" | Add-Content -Path $env:GITHUB_OUTPUT -Encoding utf8 }
}
function Read-Raw([string]$path) { [System.IO.File]::ReadAllText((Join-Path $root $path)) }
function Write-Raw([string]$path, [string]$text) { [System.IO.File]::WriteAllText((Join-Path $root $path), $text, (New-Object System.Text.UTF8Encoding($false))) }
function Write-Plan([string]$text) { Write-Host $text; if ($env:GITHUB_STEP_SUMMARY) { $text | Add-Content -Path $env:GITHUB_STEP_SUMMARY -Encoding utf8 } }

$headerText = "# Changelog`n`nAll notable changes to ccx. Releases are cut automatically from the commit history (docs/09-releases.md).`n`n"
# Put a new section above the previous ones (below the header).
function Add-Section([string]$section) {
    $path = Join-Path $root "CHANGELOG.md"
    $log = if (Test-Path $path) { (Read-Raw "CHANGELOG.md") -replace "`r`n", "`n" } else { $headerText }
    $i = $log.IndexOf("`n## ")
    if ($i -lt 0) { $log = $log.TrimEnd() + "`n`n" + $section } else { $log = $log.Substring(0, $i + 1) + $section + "`n" + $log.Substring($i + 1) }
    Write-Raw "CHANGELOG.md" $log
}

# ---- where we are -----------------------------------------------------------------------------------------------
$cargo = Read-Raw "Cargo.toml"
$m = [regex]::Match($cargo, '(?m)^version\s*=\s*"(\d+)\.(\d+)\.(\d+)"')
if (-not $m.Success) { throw "no workspace version in Cargo.toml" }
$cur = @([int]$m.Groups[1].Value, [int]$m.Groups[2].Value, [int]$m.Groups[3].Value)
$curText = $cur -join "."

# Newest v* tag reachable from HEAD (no stderr noise when there is none, which Windows PowerShell 5.1 would treat as fatal).
$lastTag = @(& git tag --merged HEAD --list "v*" --sort=-v:refname) | Select-Object -First 1
$today = (Get-Date).ToString("yyyy-MM-dd")

# First ever release: publish the version in Cargo.toml as it is, so the update channel has something to point at.
if (-not $lastTag) {
    $version = $curText
    Write-Plan "No v* tag yet: releasing $version as the first release."
    if (-not $DryRun) {
        Add-Section "## [$version] - $today`n`nFirst tagged release.`n"
        Write-Raw $NotesFile "First tagged release of ccx.`n"
    }
    Out-Flag released ($(if ($DryRun) { "false" } else { "true" })); Out-Flag version $version; Out-Flag tag "v$version"
    return
}

# ---- what changed since the last release ------------------------------------------------------------------------
$hidden = "docs", "doc", "readme", "test", "tests", "chore", "ci", "build", "style"
$raw = (& git log --no-merges --format="%H%x1f%s%x1f%b%x1f%ct%x1e" "$lastTag..HEAD") -join "`n"
$entries = @()
foreach ($rec in ($raw -split [char]0x1e)) {
    $f = $rec.Trim() -split [char]0x1f
    if ($f.Count -lt 4) { continue }
    $sha = $f[0]; $subject = $f[1].Trim(); $body = $f[2]; $ts = [int64]$f[3]
    if ($subject -match '^chore\(release\)' -or "$subject $body" -match '\[skip release\]') { continue }
    $type = $null; $scope = $null; $bang = $false; $desc = $subject
    if ($subject -match '^(?<t>[A-Za-z]+)(\((?<s>[^)]*)\))?(?<b>!)?:\s*(?<d>.+)$') {
        $type = $Matches.t.ToLower(); $scope = $Matches.s; $bang = [bool]$Matches.b; $desc = $Matches.d
    }
    if ($type -in $hidden) { continue }
    if ($type -eq "feat") { $section = "Features" }
    elseif ($type -eq "fix") { $section = "Fixes" }
    elseif ($type -in "perf", "refactor") { $section = "Other changes" }
    else {
        # Free-form subject (this repo's history): "Fix ..." is a fix, anything else a feature. An unknown "word:" prefix stays in the text.
        $desc = $subject
        $section = if ($subject -match '^(fix|fixed|fixes|bugfix)\b') { "Fixes" } else { "Features" }
    }
    $desc = $desc.Trim().TrimEnd(".")
    if ($desc.Length -gt 0) { $desc = $desc.Substring(0, 1).ToUpper() + $desc.Substring(1) }
    if ($scope) { $desc = "${scope}: $desc" }
    $entries += [pscustomobject]@{ Sha = $sha.Substring(0, 7); Section = $section; Text = $desc; Breaking = ($bang -or $body -match 'BREAKING[ -]CHANGE'); Time = $ts }
}

$count = @($entries).Count
$oldestAge = 0
if ($count) { $oldestAge = ([DateTimeOffset]::UtcNow.ToUnixTimeSeconds() - ($entries | Measure-Object Time -Minimum).Minimum) / 86400 }
$due = $Force -or $count -ge $Threshold -or ($count -ge 1 -and $oldestAge -ge $MaxAgeDays)
Write-Plan "Since ${lastTag}: $count user-visible change(s), oldest $([math]::Floor($oldestAge)) day(s); due at $Threshold changes or $MaxAgeDays days."
if ($count -eq 0 -or -not $due) {
    Write-Plan "No release due."
    Out-Flag released false
    return
}

# ---- next version -----------------------------------------------------------------------------------------------
$level = $Bump
if ($level -eq "auto") {
    if ($entries | Where-Object { $_.Breaking }) { $level = if ($cur[0] -ge 1) { "major" } else { "minor" } }
    elseif ($entries | Where-Object { $_.Section -ne "Fixes" }) { $level = "minor" }
    else { $level = "patch" }
}
$next = switch ($level) {
    "major" { @(($cur[0] + 1), 0, 0) }
    "minor" { @($cur[0], ($cur[1] + 1), 0) }
    default { @($cur[0], $cur[1], ($cur[2] + 1)) }
}
$version = $next -join "."
Write-Plan "Next version: $curText -> $version ($level)."

# ---- changelog section ------------------------------------------------------------------------------------------
$nl = "`n"
$sb = New-Object System.Text.StringBuilder
foreach ($s in "Features", "Fixes", "Other changes") {
    $items = @($entries | Where-Object { $_.Section -eq $s })
    if ($items.Count -eq 0) { continue }
    [void]$sb.Append("### $s$nl$nl")
    foreach ($e in $items) { [void]$sb.Append("- $($e.Text) (``$($e.Sha)``)$nl") }
    [void]$sb.Append($nl)
}
$section = "## [$version] - $today$nl$nl" + $sb.ToString().TrimEnd() + $nl
$notes = $sb.ToString().TrimEnd() + "$nl$nl" + "**Full changelog**: https://github.com/$Repo/compare/$lastTag...v$version$nl"
Write-Plan "$nl$section"

if ($DryRun) { Out-Flag released false; return }

# ---- write ------------------------------------------------------------------------------------------------------
Write-Raw "Cargo.toml" ([regex]::new('(?m)^version\s*=\s*"[^"]+"').Replace($cargo, "version = `"$version`"", 1))
# Workspace members carry the version in Cargo.lock too; change those entries so `cargo build --locked` stays valid.
$lock = Read-Raw "Cargo.lock"
$lock = [regex]::Replace($lock, '(?m)(^name = "(?:ccx-[a-z-]+|mock-claude|mock-cswap)"\r?\nversion = ")[^"]+(")', "`${1}$version`${2}")
Write-Raw "Cargo.lock" $lock
Add-Section $section
Write-Raw $NotesFile $notes

Out-Flag released true; Out-Flag version $version; Out-Flag tag "v$version"
