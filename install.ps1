# Install the ESH toolchain on Windows (PowerShell). Needs Rust (cargo) and a C compiler.
#   .\install.ps1                         install this checkout
#   $env:ESH_REPO="<git url>"; .\install.ps1   clone into %USERPROFILE%\.esh\toolchain
$ErrorActionPreference = 'Stop'
$eshHome = if ($env:ESH_HOME) { $env:ESH_HOME } else { Join-Path $HOME '.esh' }
$toolchain = $PSScriptRoot
if ($env:ESH_REPO) {
    $toolchain = Join-Path $eshHome 'toolchain'
    $channel = if ($env:ESH_CHANNEL) { $env:ESH_CHANNEL } else { 'nightly' }
    if (Test-Path (Join-Path $toolchain '.git')) { git -C $toolchain pull --ff-only }
    else { git clone --branch $channel $env:ESH_REPO $toolchain }
}
$binDir = Join-Path $toolchain 'bin'
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if (-not ($userPath -split ';' | Where-Object { $_ -eq $binDir })) {
    [Environment]::SetEnvironmentVariable('Path', "$binDir;$userPath", 'User')
    Write-Host "Added $binDir to your user PATH (open a new terminal)."
}
Write-Host "Installed esh (toolchain: $toolchain)"
& (Join-Path $binDir 'esh.ps1') doctor
