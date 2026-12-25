$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
$PluginsRoot = Join-Path $RepoRoot "plugins-examples"
$ManifestPath = Join-Path $PluginsRoot "Cargo.toml"
$DistDir = Join-Path $PluginsRoot "dist"
$ReleaseDir = Join-Path $PluginsRoot "target\wasm32-unknown-unknown\release"

$Targets = rustup target list --installed
if (-not ($Targets -contains "wasm32-unknown-unknown")) {
    Write-Host "Installing wasm32-unknown-unknown target..."
    rustup target add wasm32-unknown-unknown
}

Write-Host "Building Thredox WASM plugins (release, wasm32-unknown-unknown)..."
cargo build --manifest-path $ManifestPath --target wasm32-unknown-unknown --release
if ($LASTEXITCODE -ne 0) {
    throw "cargo build failed with exit code $LASTEXITCODE"
}

New-Item -ItemType Directory -Force -Path $DistDir | Out-Null

$PluginMap = @(
    @{ Src = "thredox_hub.wasm"; Dst = "thredox-hub.wasm" },
    @{ Src = "thredox_maintenance.wasm"; Dst = "thredox-maintenance.wasm" },
    @{ Src = "thredox_announcer.wasm"; Dst = "thredox-announcer.wasm" },
    @{ Src = "thredox_limbo_example.wasm"; Dst = "thredox-limbo-example.wasm" }
)

Write-Host "`nBuilt WASM plugins in ${DistDir}:"
foreach ($item in $PluginMap) {
    $srcPath = Join-Path $ReleaseDir $item.Src
    $dstPath = Join-Path $DistDir $item.Dst
    Copy-Item -Path $srcPath -Destination $dstPath -Force
    $sizeBytes = (Get-Item $dstPath).Length
    $sizeKb = [Math]::Round($sizeBytes / 1024.0, 2)
    Write-Host ("  - {0,-28} {1,8} KB ({2} bytes)" -f $item.Dst, $sizeKb, $sizeBytes)
}
