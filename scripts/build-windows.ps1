<#
.SYNOPSIS
  Build native Windows x64 NSIS (.exe) and MSI (.msi) installers for cairn with bundled
  cairn-plugin-spanner sidecar, normalizing outputs into dist-windows/ with SHA-256 checksums.

.DESCRIPTION
  Run this script from a native Windows NTFS checkout (e.g. C:\src\cairn) for fastest build speed
  and reliable NSIS/WiX execution. Avoid building directly over \\wsl.localhost\ 9P shares.
#>
[CmdletBinding()]
param(
    [string]$OutDir = "dist-windows",
    [switch]$SkipTests
)

$ErrorActionPreference = "Stop"

$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
Push-Location $RepoRoot

try {
    Write-Host "=== 1. Checking Rust, Node, and pnpm toolchains ===" -ForegroundColor Cyan
    $targetTriple = (rustc -vV | Select-String "^host:" | ForEach-Object { $_.ToString().Split(":")[1].Trim() })
    if (-not $targetTriple) {
        throw "Failed to detect Rust host target triple from `rustc -vV`."
    }
    Write-Host "Rust host triple: $targetTriple"

    Write-Host "=== 2. Installing frontend dependencies & building dist ===" -ForegroundColor Cyan
    pnpm install --frozen-lockfile
    if ($LASTEXITCODE -ne 0) { throw "pnpm install failed" }
    pnpm typecheck
    if ($LASTEXITCODE -ne 0) { throw "pnpm typecheck failed" }
    if (-not $SkipTests) {
        pnpm test
        if ($LASTEXITCODE -ne 0) { throw "pnpm test failed" }
    }
    pnpm build
    if ($LASTEXITCODE -ne 0) { throw "pnpm build failed" }

    Write-Host "=== 3. Building & staging cairn-plugin-spanner sidecar ===" -ForegroundColor Cyan
    cargo build --release -p cairn-plugin-spanner
    if ($LASTEXITCODE -ne 0) { throw "cargo build -p cairn-plugin-spanner failed" }

    $binDir = Join-Path $RepoRoot "apps\desktop\src-tauri\binaries"
    New-Item -ItemType Directory -Force -Path $binDir | Out-Null
    $sidecarSrc = Join-Path $RepoRoot "target\release\cairn-plugin-spanner.exe"
    $sidecarDst = Join-Path $binDir "cairn-plugin-spanner-$targetTriple.exe"
    Copy-Item -Force $sidecarSrc $sidecarDst
    Write-Host "Staged sidecar: $sidecarDst"

    if (-not $SkipTests) {
        Write-Host "=== 4. Running workspace Rust tests ===" -ForegroundColor Cyan
        cargo test --workspace
        if ($LASTEXITCODE -ne 0) { throw "cargo test --workspace failed" }
    }

    Write-Host "=== 5. Building Tauri v2 NSIS + MSI Windows installers ===" -ForegroundColor Cyan
    $env:CI = "true"
    pnpm --filter @cairn/desktop exec tauri build --bundles nsis,msi --config '{"build":{"beforeBuildCommand":""}}'
    if ($LASTEXITCODE -ne 0) { throw "tauri build failed" }

    Write-Host "=== 6. Normalizing installers into $OutDir/ ===" -ForegroundColor Cyan
    $dest = Join-Path $RepoRoot $OutDir
    New-Item -ItemType Directory -Force -Path $dest | Out-Null

    $nsisFile = Get-ChildItem -Path (Join-Path $RepoRoot "target\release\bundle\nsis") -Filter "*.exe" | Select-Object -First 1
    $msiFile = Get-ChildItem -Path (Join-Path $RepoRoot "target\release\bundle\msi") -Filter "*.msi" | Select-Object -First 1
    if (-not $nsisFile) { throw "NSIS .exe installer not found in target\release\bundle\nsis" }
    if (-not $msiFile) { throw "MSI .msi installer not found in target\release\bundle\msi" }

    $outNsis = Join-Path $dest "cairn-windows-x64-setup.exe"
    $outMsi = Join-Path $dest "cairn-windows-x64.msi"
    Copy-Item -Force $nsisFile.FullName $outNsis
    Copy-Item -Force $msiFile.FullName $outMsi

    Write-Host "`n=== Build Complete — Normalized Windows Installers ===" -ForegroundColor Green
    foreach ($f in @($outNsis, $outMsi)) {
        $hash = (Get-FileHash -Algorithm SHA256 -Path $f).Hash.ToLowerInvariant()
        $sizeMb = [Math]::Round((Get-Item $f).Length / 1MB, 2)
        Write-Host ("  {0} ({1} MiB)  SHA256: {2}" -f (Split-Path -Leaf $f), $sizeMb, $hash)
    }
    Write-Host "`nRun `.\$OutDir\cairn-windows-x64-setup.exe` to install cairn for the current user (no UAC admin prompt required)."
}
finally {
    Pop-Location
}
