# ESH toolchain launcher (PowerShell). Builds esh.exe with cargo when it is
# missing or older than the compiler sources (for example after `esh update`).
$root = Split-Path $PSScriptRoot -Parent
$binary = Join-Path $root 'target\release\esh.exe'
$stale = -not (Test-Path $binary)
if (-not $stale) {
    $built = (Get-Item $binary).LastWriteTime
    $stale = [bool](Get-ChildItem (Join-Path $root 'src'), (Join-Path $root 'Cargo.toml') -Recurse -File |
        Where-Object { $_.LastWriteTime -gt $built } | Select-Object -First 1)
}
if ($stale) {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        Write-Error "esh: Rust's cargo is required to build the toolchain (https://rustup.rs)"
        exit 1
    }
    Write-Host 'esh: building the toolchain (one time after install or update)...'
    cargo build --release --quiet --manifest-path (Join-Path $root 'Cargo.toml')
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
}
& $binary @args
exit $LASTEXITCODE
