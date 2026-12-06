# Optional: install sccache and turn it on for this user (caches compiled dependencies across clean builds).
# The repo never requires it. Undo with: -Off
param([switch]$Off)
$ErrorActionPreference = 'Stop'
if ($Off) {
    [Environment]::SetEnvironmentVariable('RUSTC_WRAPPER', $null, 'User')
    Write-Host 'sccache disabled for new shells.'
    return
}
if (-not (Get-Command sccache -ErrorAction SilentlyContinue)) {
    if (Get-Command scoop -ErrorAction SilentlyContinue) { scoop install sccache }
    elseif (Get-Command winget -ErrorAction SilentlyContinue) { winget install --id Mozilla.sccache -e }
    elseif (Get-Command cargo -ErrorAction SilentlyContinue) { cargo install sccache --locked }
    else { throw 'Install scoop, winget or cargo first, then re-run.' }
}
if (-not (Get-Command sccache -ErrorAction SilentlyContinue)) { throw 'sccache installed but is not on PATH yet; open a new shell and re-run.' }
[Environment]::SetEnvironmentVariable('RUSTC_WRAPPER', 'sccache', 'User')
Write-Host 'sccache enabled for new shells (RUSTC_WRAPPER=sccache). Stats: sccache --show-stats'
