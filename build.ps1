#Requires -Version 7.0
[CmdletBinding()]
param(
    [ValidateSet('Debug', 'Release')][string]$Configuration = 'Release',
    [string]$CargoCommand = 'cargo',
    [string]$TargetDirectory = (Join-Path $PSScriptRoot 'target'),
    [string]$OutputDirectory = (Join-Path $PSScriptRoot "dist/$Configuration"),
    [switch]$Embedded
)

$ErrorActionPreference = 'Stop'
$previousTemp, $previousTmp = $env:TEMP, $env:TMP
try {
    $env:TEMP = $env:TMP = (New-Item -ItemType Directory -Force -Path (Join-Path $PSScriptRoot '.temp/build')).FullName
    $arguments = @('build', '--workspace', '--locked', '--all-features', '--bins',
        '--manifest-path', (Join-Path $PSScriptRoot 'Cargo.toml'), '--target-dir', $TargetDirectory)
    if ($Embedded) { $arguments += @('--exclude', 'meridian-cli') }
    if ($Configuration -eq 'Release') { $arguments += '--release' }
    & $CargoCommand @arguments
    if ($LASTEXITCODE) { throw "Meridian build failed with exit code $LASTEXITCODE" }

    $bin = Join-Path $TargetDirectory $Configuration.ToLowerInvariant()
    $steamApi = Get-ChildItem -LiteralPath (Join-Path $bin 'build') -Filter 'steam_api64.dll' -Recurse -File |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if (!$steamApi) { throw 'Steamworks runtime missing from the Cargo build.' }
    $steam = Join-Path $OutputDirectory 'data/multiplayer/steam'
    New-Item -ItemType Directory -Force -Path $steam | Out-Null
    Copy-Item -LiteralPath (Join-Path $bin 'multiplayer_engine.exe') -Destination $OutputDirectory -Force
    if (!$Embedded) {
        Copy-Item -LiteralPath (Join-Path $bin 'meridian.exe'), (Join-Path $PSScriptRoot 'LICENSE'), (Join-Path $PSScriptRoot 'THIRD-PARTY.txt') -Destination $OutputDirectory -Force
    }
    $files = @(
        $steamApi.FullName
        Join-Path $bin 'meridian_steam.exe'
        Join-Path $bin 'lan_adapter.exe'
        Join-Path $PSScriptRoot 'crates/sdk/wintun/wintun.dll'
        Join-Path $PSScriptRoot 'crates/sdk/wintun/LICENSE.txt'
        Join-Path $PSScriptRoot 'plugins/steam/icon.png'
        Join-Path $PSScriptRoot 'plugins/steam/plugin.toml'
        Join-Path $PSScriptRoot 'plugins/steam/lang'
    )
    Copy-Item -LiteralPath $files -Destination $steam -Recurse -Force
    Write-Host "Meridian $Configuration -> $OutputDirectory"
} finally {
    $env:TEMP, $env:TMP = $previousTemp, $previousTmp
}
