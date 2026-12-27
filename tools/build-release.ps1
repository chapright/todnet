# Todnet - Windows release exporter.
# Builds Todnet.exe, signs it (when a certificate is supplied), zips it, and
# runs Inno Setup when available.
# Usage:
#   powershell -ExecutionPolicy Bypass -File tools/build-release.ps1 [-Version <version from Cargo.toml>] [-SkipBuild] -CertificatePath cert.pfx [-CertificatePassword secret]
#   Local unsigned build (never publish): add -AllowUnsigned

param(
    [string]$Version = "",
    [switch]$SkipBuild,
    # Local development only: produces an unsigned, unshippable build.
    [switch]$AllowUnsigned,
    # Fail the release when Inno Setup is unavailable instead of silently
    # shipping without an installer.
    [switch]$RequireInstaller,
    [string]$CertificatePath = "",
    [string]$CertificatePassword = $env:TODNET_CERT_PASSWORD,
    [string]$SignTool = ""
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot | Join-Path -ChildPath "." | Resolve-Path
Set-Location $Root

# One source of truth: the workspace manifest. An explicit -Version that
# disagrees with the binary's CARGO_PKG_VERSION is a release bug, not a rename.
$Cargo = Get-Content (Join-Path $Root "Cargo.toml") -Raw
# CQ-A-11e/CQ-W-13: read the version only from [workspace.package], not the
# first `version =` anywhere in the manifest.
$ManifestVersion = $null
$InWorkspacePackage = $false
foreach ($Line in ($Cargo -split "`r?`n")) {
    if ($Line -match '^\s*\[(.+)\]\s*$') {
        $InWorkspacePackage = ($Matches[1].Trim() -eq 'workspace.package')
        continue
    }
    if ($InWorkspacePackage -and -not $ManifestVersion -and
        $Line -match '^\s*version\s*=\s*"([^"]+)"') {
        $ManifestVersion = $Matches[1]
    }
}
if (-not $ManifestVersion) {
    throw "Could not read the workspace version from Cargo.toml [workspace.package]"
}
if (-not $Version) { $Version = $ManifestVersion }
if ($Version -ne $ManifestVersion) {
    throw "-Version $Version differs from Cargo.toml version $ManifestVersion. Update the manifest first."
}

$Dist = Join-Path $Root "dist"
New-Item -ItemType Directory -Force -Path $Dist | Out-Null

if (-not $SkipBuild) {
    Write-Host "Building Todnet.exe (release)..." -ForegroundColor Cyan
    cargo build --release -p todnet-windows
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
}

$Exe = Join-Path $Root "target\release\Todnet.exe"
if (-not (Test-Path $Exe)) {
    throw "Missing $Exe - run without -SkipBuild first."
}

Write-Host "Copying to dist..." -ForegroundColor Cyan
$DistExe = Join-Path $Dist "Todnet.exe"
Copy-Item -Force $Exe $DistExe

function Invoke-SignTool {
    param([string[]]$Targets)
    if (-not $CertificatePath) { return }
    if (-not $CertificatePassword) { throw "Certificate password is required for signing" }
    $tool = $SignTool
    if (-not $tool) {
        # Glob every installed Windows 10 SDK and take the newest signtool,
        # instead of hardcoding one SDK version that ages out.
        $sdkBin = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
        $found = Get-ChildItem -Path $sdkBin -Filter signtool.exe -Recurse -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match '\\x64\\signtool\.exe$' } |
            Sort-Object FullName -Descending |
            Select-Object -First 1
        if ($found) { $tool = $found.FullName }
    }
    if (-not $tool) { throw "signtool.exe not found; pass -SignTool <path>" }
    # Import temporarily into CurrentUser\My so the signing password never
    # appears on signtool's command line (process listings).
    $secure = ConvertTo-SecureString -String $CertificatePassword -AsPlainText -Force
    $cert = Import-PfxCertificate -FilePath $CertificatePath -CertStoreLocation "Cert:\CurrentUser\My" -Password $secure
    try {
        & $tool sign /sha1 $cert.Thumbprint /s My /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 $Targets
        if ($LASTEXITCODE -ne 0) { throw "Authenticode signing failed" }
    } finally {
        Remove-Item "Cert:\CurrentUser\My\$($cert.Thumbprint)" -Force -ErrorAction SilentlyContinue
    }
}

if ($CertificatePath) {
    Write-Host "Signing Todnet.exe..." -ForegroundColor Cyan
    Invoke-SignTool -Targets @($DistExe)
} elseif (-not $AllowUnsigned) {
    # A release must never be published unsigned by accident. Local builds
    # can opt out explicitly; CI always supplies a certificate.
    throw "No signing certificate supplied. Pass -CertificatePath/-CertificatePassword (or set TODNET_CERT_PASSWORD); use -AllowUnsigned only for local development."
} else {
    Write-Host "WARNING: unsigned development build (-AllowUnsigned). Do not publish these artifacts." -ForegroundColor Yellow
}

$Zip = Join-Path $Dist "Todnet-$Version-windows-x64.zip"
if (Test-Path $Zip) { Remove-Item $Zip -Force }
Compress-Archive -Force -Path @(
    $DistExe,
    (Join-Path $Root "README.md")
) -DestinationPath $Zip
Write-Host "Wrote $Zip" -ForegroundColor Green

$Iss = Join-Path $Root "installer\Todnet.iss"
$iscc = Get-Command iscc -ErrorAction SilentlyContinue
if (-not $iscc) {
    foreach ($candidate in @(
        "${env:ProgramFiles}\Inno Setup 6\ISCC.exe",
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
        "${env:LOCALAPPDATA}\Programs\Inno Setup 6\ISCC.exe"
    )) {
        if (Test-Path $candidate) { $iscc = Get-Item $candidate; break }
    }
}
if ($iscc) {
    Write-Host "Running Inno Setup..." -ForegroundColor Cyan
    $isccExe = if ($iscc -is [System.Management.Automation.CommandInfo]) { $iscc.Source } else { $iscc.FullName }
    & $isccExe "/DMyAppVersion=$Version" $Iss
    if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed" }
    $Setup = Join-Path $Dist "Todnet-$Version-setup.exe"
    if ($CertificatePath -and (Test-Path $Setup)) {
        Write-Host "Signing installer..." -ForegroundColor Cyan
        Invoke-SignTool -Targets @($Setup)
    }
    Write-Host "Installer written to dist/" -ForegroundColor Green
} elseif ($RequireInstaller) {
    throw "Inno Setup (ISCC.exe) not found but -RequireInstaller was given; refusing to ship without an installer."
} else {
    Write-Host "Inno Setup not found - skipping installer (zip still exported)." -ForegroundColor Yellow
}

# Only checksum this release's artifacts. Never publish a private key, and
# never include stale files left in dist by an earlier build.
$ReleaseFiles = @("Todnet.exe", "Todnet-$Version-windows-x64.zip")
if (Test-Path (Join-Path $Dist "Todnet-$Version-setup.exe")) {
    $ReleaseFiles += "Todnet-$Version-setup.exe"
}
$sumFile = Join-Path $Dist "SHA256SUMS.txt"
$lines = foreach ($name in $ReleaseFiles) {
    $full = Join-Path $Dist $name
    if (Test-Path $full) {
        $h = (Get-FileHash $full -Algorithm SHA256).Hash.ToLower()
        "$h  $name"
    }
}
# UTF-8 without a BOM: sha256sum -c must work on the first line too.
[System.IO.File]::WriteAllLines($sumFile, $lines, (New-Object System.Text.UTF8Encoding($false)))
Write-Host "Wrote $sumFile" -ForegroundColor Green
# RES-W-10: record artifact sizes so exe/zip/installer growth is auditable
# in the release log instead of discovered by users' disks.
Write-Host "Artifact sizes:" -ForegroundColor Cyan
foreach ($name in $ReleaseFiles) {
    $full = Join-Path $Dist $name
    if (Test-Path $full) {
        $len = (Get-Item $full).Length
        Write-Host ("  {0}: {1} bytes ({2} MiB)" -f $name, $len, [math]::Round($len / 1MB, 2))
    }
}
Write-Host "Done." -ForegroundColor Green
