<#
.SYNOPSIS
    Package cairn Windows x64 binaries (cairn-desktop.exe + cairn-plugin-spanner.exe) into a
    Microsoft Store-ready MSIX archive using Windows SDK makeappx.exe.

.DESCRIPTION
    Partner Center automatically re-signs uploaded MSIX packages with Microsoft's trusted
    Store certificate (so Windows 11 Smart App Control allows installation with zero warnings).
    Leave -SignCertThumbprint unset when building for Partner Center upload.

.EXAMPLE
    .\scripts\build-msix.ps1 `
      -IdentityName "12345YourName.cairn" `
      -Publisher "CN=XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX" `
      -PublisherDisplayName "Your Name" `
      -Version "0.3.0.0"
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$IdentityName,

    [Parameter(Mandatory = $true)]
    [string]$Publisher,

    [Parameter(Mandatory = $true)]
    [string]$PublisherDisplayName,

    [Parameter(Mandatory = $false)]
    [string]$DisplayName = "cairn",

    [Parameter(Mandatory = $false)]
    [string]$Version = "0.3.0.0",

    [Parameter(Mandatory = $false)]
    [string]$DesktopExe = "",

    [Parameter(Mandatory = $false)]
    [string]$SpannerExe = "",

    [Parameter(Mandatory = $false)]
    [string]$OutFile = "",

    [Parameter(Mandatory = $false)]
    [string]$SignCertThumbprint = "",

    [Parameter(Mandatory = $false)]
    [switch]$AllowUnpinnedSidecar
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$MsixDir = Join-Path $RepoRoot "apps\desktop\src-tauri\msix"
$TemplatePath = Join-Path $MsixDir "AppxManifest.xml.template"
$AssetsDir = Join-Path $MsixDir "Assets"

if (-not (Test-Path $TemplatePath)) {
    throw "AppxManifest template not found: $TemplatePath"
}

if ([string]::IsNullOrWhiteSpace($Version)) {
    $ConfJson = Get-Content (Join-Path $RepoRoot "apps\desktop\src-tauri\tauri.conf.json") -Raw | ConvertFrom-Json
    $Version = [string]$ConfJson.version
}

$CleanVersion = $Version.Trim().TrimStart("v")
$VersionMatch = [regex]::Match($CleanVersion, '^(\d+)\.(\d+)\.(\d+)(?:\.(\d+))?')
if (-not $VersionMatch.Success) {
    throw "Invalid semver version '$Version'; expected MAJOR.MINOR.PATCH"
}
$BuildPart = if ($VersionMatch.Groups[4].Success -and $VersionMatch.Groups[4].Value) {
    $VersionMatch.Groups[4].Value
} else {
    "0"
}
$Version4Part = "{0}.{1}.{2}.{3}" -f $VersionMatch.Groups[1].Value, $VersionMatch.Groups[2].Value, $VersionMatch.Groups[3].Value, $BuildPart
if ($BuildPart -ne "0") {
    throw "Microsoft Store rejects MSIX versions with a non-zero revision (got '$Version4Part'). Bump MAJOR.MINOR.PATCH instead (e.g. 0.3.0.0)."
}

$TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $RepoRoot "target" }
if ([string]::IsNullOrWhiteSpace($DesktopExe)) {
    $DesktopExe = Join-Path $TargetDir "release\cairn-desktop.exe"
}
if ([string]::IsNullOrWhiteSpace($SpannerExe)) {
    $Candidate1 = Join-Path $RepoRoot "apps\desktop\src-tauri\binaries\cairn-plugin-spanner-x86_64-pc-windows-msvc.exe"
    $Candidate2 = Join-Path $TargetDir "release\cairn-plugin-spanner.exe"
    $SpannerExe = if (Test-Path $Candidate1) { $Candidate1 } else { $Candidate2 }
}

if (-not (Test-Path $DesktopExe)) {
    throw "Desktop executable not found: $DesktopExe"
}
if (-not (Test-Path $SpannerExe)) {
    throw "Spanner sidecar executable not found: $SpannerExe"
}

# Verify the bundled cairn-plugin-spanner.exe SHA-256 matches the build-time digest pinned
# inside cairn-desktop.exe (CAIRN_BUNDLED_SPANNER_SHA256) so Store/local MSIX builds never
# ship a mismatched or unpinned sidecar that fails closed at runtime.
$SpannerHash = (Get-FileHash -Algorithm SHA256 -Path $SpannerExe).Hash.ToLowerInvariant()
$DesktopBytes = [System.IO.File]::ReadAllBytes($DesktopExe)
$DesktopAscii = [System.Text.Encoding]::ASCII.GetString($DesktopBytes)
$HasPinnedSpannerHash = $DesktopAscii.IndexOf($SpannerHash, [System.StringComparison]::Ordinal) -ge 0
if (-not $HasPinnedSpannerHash) {
    $PinMsg = "Bundled cairn-plugin-spanner.exe ($SpannerExe, SHA-256: $SpannerHash) does NOT match any build-pinned CAIRN_BUNDLED_SPANNER_SHA256 embedded in $DesktopExe. Stage cairn-plugin-spanner-x86_64-pc-windows-msvc.exe into apps\desktop\src-tauri\binaries\ BEFORE compiling cairn-desktop.exe so build.rs pins the matching digest."
    if ($AllowUnpinnedSidecar) {
        Write-Warning "$PinMsg (continuing due to -AllowUnpinnedSidecar)"
    } else {
        throw "$PinMsg Pass -AllowUnpinnedSidecar only for local non-Store debugging."
    }
} else {
    Write-Host "Verified Spanner sidecar SHA-256 ($SpannerHash) is pinned in $DesktopExe"
}

if ([string]::IsNullOrWhiteSpace($OutFile)) {
    $OutDir = Join-Path $RepoRoot "dist-msix"
    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
    $OutFile = Join-Path $OutDir "cairn-windows-x64.msix"
} else {
    $ParentDir = Split-Path -Parent $OutFile
    if ($ParentDir) {
        New-Item -ItemType Directory -Force -Path $ParentDir | Out-Null
    }
}

# Locate Windows SDK makeappx.exe (and optional signtool.exe)
$MakeAppx = (Get-Command "makeappx.exe" -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Source)
if (-not $MakeAppx) {
    $SdkBins = Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\bin\*\x64\makeappx.exe" -ErrorAction SilentlyContinue |
        Sort-Object FullName -Descending
    if ($SdkBins) {
        $MakeAppx = $SdkBins[0].FullName
    }
}
if (-not $MakeAppx) {
    throw "makeappx.exe not found. Install the Windows 10/11 SDK (App Certification Kit / MSIX Packaging Tools)."
}

function Escape-XmlAttr([string]$Value) {
    return [System.Security.SecurityElement]::Escape($Value.Trim())
}

$StageDir = Join-Path ([System.IO.Path]::GetTempPath()) ("cairn-msix-stage-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

try {
    Copy-Item -Path $DesktopExe -Destination (Join-Path $StageDir "cairn-desktop.exe") -Force
    Copy-Item -Path $SpannerExe -Destination (Join-Path $StageDir "cairn-plugin-spanner.exe") -Force
    Copy-Item -Path $AssetsDir -Destination (Join-Path $StageDir "Assets") -Recurse -Force

    $ManifestContent = Get-Content -Path $TemplatePath -Raw -Encoding UTF8
    $ManifestContent = $ManifestContent.Replace("{{IDENTITY_NAME}}", (Escape-XmlAttr $IdentityName))
    $ManifestContent = $ManifestContent.Replace("{{PUBLISHER}}", (Escape-XmlAttr $Publisher))
    $ManifestContent = $ManifestContent.Replace("{{PUBLISHER_DISPLAY_NAME}}", (Escape-XmlAttr $PublisherDisplayName))
    $ManifestContent = $ManifestContent.Replace("{{DISPLAY_NAME}}", (Escape-XmlAttr $DisplayName))
    $ManifestContent = $ManifestContent.Replace("{{VERSION_4PART}}", (Escape-XmlAttr $Version4Part))

    $Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText((Join-Path $StageDir "AppxManifest.xml"), $ManifestContent, $Utf8NoBom)

    Write-Host "Packing MSIX ($Version4Part) using $MakeAppx ..."
    & $MakeAppx pack /o /d $StageDir /p $OutFile
    if ($LASTEXITCODE -ne 0) {
        throw "makeappx pack failed with exit code $LASTEXITCODE"
    }

    if (-not [string]::IsNullOrWhiteSpace($SignCertThumbprint)) {
        $SignTool = Join-Path (Split-Path -Parent $MakeAppx) "signtool.exe"
        if (-not (Test-Path $SignTool)) {
            throw "signtool.exe not found next to makeappx.exe"
        }
        Write-Host "Signing MSIX for local testing with certificate $SignCertThumbprint ..."
        & $SignTool sign /fd SHA256 /sha1 $SignCertThumbprint $OutFile
        if ($LASTEXITCODE -ne 0) {
            throw "signtool failed with exit code $LASTEXITCODE"
        }
    }

    $Hash = (Get-FileHash -Algorithm SHA256 -Path $OutFile).Hash.ToLowerInvariant()
    $SizeMB = [Math]::Round((Get-Item $OutFile).Length / 1MB, 2)
    Write-Host "Created MSIX: $OutFile ($SizeMB MiB, SHA-256: $Hash)"
} finally {
    if (Test-Path $StageDir) {
        Remove-Item -Recurse -Force -Path $StageDir
    }
}
