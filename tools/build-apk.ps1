# Todnet - Android APK exporter.
# Requires: JDK 17+ on PATH, ANDROID_HOME set (SDK with platform + NDK),
#           rustup target aarch64-linux-android installed, and a release
#           keystore. The old debug-key fallback has been removed: a debug
#           signed APK must never be shipped as a release.
# Usage:
#   powershell -ExecutionPolicy Bypass -File tools/build-apk.ps1 [-Version <version from Cargo.toml>] [-Abi arm64-v8a]
# Credentials can come from env vars instead of the command line:
#   TODNET_ANDROID_KEYSTORE, TODNET_ANDROID_STORE_PASS, TODNET_ANDROID_KEY_PASS

[CmdletBinding()]
param(
    [string]$Version = "",
    [string]$Abi = "arm64-v8a",
    [string]$Keystore = $env:TODNET_ANDROID_KEYSTORE,
    # CQ-A-12: signing passwords are env-only (TODNET_ANDROID_STORE_PASS /
    # TODNET_ANDROID_KEY_PASS). There is deliberately no -StorePass/-KeyPass
    # parameter: plaintext passwords on a command line land in process
    # listings and shell history.
    [string]$KeyAlias = "todnet"
)

$ErrorActionPreference = "Stop"

if (-not $env:ANDROID_HOME) {
    throw "ANDROID_HOME is not set. Install Android cmdline-tools + NDK, then set ANDROID_HOME."
}
if (-not (Get-Command java -ErrorAction SilentlyContinue)) {
    throw "java not found on PATH. Install JDK 17+."
}
if (-not $Keystore -or -not (Test-Path $Keystore)) {
    throw "A release keystore is required. Pass -Keystore <path> or set TODNET_ANDROID_KEYSTORE."
}
if (-not $env:TODNET_ANDROID_STORE_PASS) {
    throw "Set TODNET_ANDROID_STORE_PASS in the environment (signing passwords are env-only; there is no -StorePass parameter)."
}

$Root = Split-Path -Parent $PSScriptRoot | Join-Path -ChildPath "." | Resolve-Path
Set-Location $Root

# One source of truth, matching build-release.ps1. Read the version only
# from the [workspace.package] table (CQ-A-11e): a bare first-match regex
# silently picks a dependency's version if the manifest ever reorders.
$Cargo = Get-Content (Join-Path $Root "Cargo.toml") -Raw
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
# CQ-A-11a: exactly three numeric parts, or throw. The old Get-Part mapped
# any non-numeric/missing part to 0, so 1.3.17-beta.1 derived versionCode
# 10300 — colliding with 1.3.0 and downgrading vs 1.3.17 (Android refuses).
$Parts = $Version.Split('.')
if ($Parts.Count -ne 3) {
    throw "version must be exactly major.minor.patch (three numeric parts); got '$Version'"
}
foreach ($Part in $Parts) {
    if ($Part -notmatch '^\d+$') {
        throw "version parts must be numeric for versionCode derivation; got '$Version'"
    }
}
$Major = [long]$Parts[0]; $Minor = [long]$Parts[1]; $Patch = [long]$Parts[2]
# 1.0.0 -> 10000, 1.2.7 -> 10207. Monotonic across minor/major bumps
# (the old *1000/*10 form collided at 1.2.10 vs 1.3.0 and went backwards
# at 1.10.0, which Android refuses as a downgrade).
if ($Minor -gt 99 -or $Patch -gt 99) { throw "version minor/patch parts must be <= 99 for versionCode derivation" }
if ($Major -gt 210000) { throw "version major part too large for versionCode (aapt2 limit 2100000000)" }
$VersionCode = [int]($Major * 10000 + $Minor * 100 + $Patch)
# Monotonic guard: a released versionCode can never be reused or downgraded,
# and a local test APK may be rebuilt at the same versionCode only while that
# version is still unreleased (no vX.Y.Z tag locally or on origin).
function Get-VersionCode([string]$Semver) {
    $p = $Semver.Split('.')
    if ($p.Count -ne 3 -or ($p | Where-Object { $_ -notmatch '^\d+$' }).Count -ne 0) { return $null }
    $m = [long]$p[0]; $n = [long]$p[1]; $r = [long]$p[2]
    if ($n -gt 99 -or $r -gt 99 -or $m -gt 210000) { return $null }
    return [int]($m * 10000 + $n * 100 + $r)
}

$ReleasedTags = @()
$InGitRepo = $false
try {
    git rev-parse --is-inside-work-tree 2>$null | Out-Null
    $InGitRepo = ($LASTEXITCODE -eq 0)
} catch { $InGitRepo = $false }
if ($InGitRepo) {
    $ReleasedTags = @(git tag -l 'v*' 2>$null | ForEach-Object { $_.Substring(1) })
    try {
        $RemoteTags = @(git ls-remote --tags origin 'refs/tags/v*' 2>$null |
            ForEach-Object { ($_ -split 'refs/tags/v')[-1].Trim() })
        $ReleasedTags += $RemoteTags
    } catch { # offline: local tags still apply
    }
}
$ReleasedCodes = @(10317) # highest historical versionCode shipped in v1.3.17
$TargetIsReleased = $false
foreach ($tagVersion in ($ReleasedTags | Where-Object { $_ } | Select-Object -Unique)) {
    $code = Get-VersionCode $tagVersion
    if ($null -ne $code) {
        $ReleasedCodes += $code
        if ($tagVersion -eq $Version) { $TargetIsReleased = $true }
    }
}
$MinReleasedVersionCode = ($ReleasedCodes | Measure-Object -Maximum).Maximum
if ($VersionCode -le $MinReleasedVersionCode) {
    throw "versionCode $VersionCode is not higher than the last released versionCode $MinReleasedVersionCode; bump the Cargo.toml workspace version"
}
if ($TargetIsReleased) {
    throw "version $Version is already tagged as a release; published versions cannot be rebuilt or reused"
}
# Local dist/ APKs: reject a lower code (downgrade of an installed build);
# allow an equal code only for an unreleased version (test rebuild).
$DistDir = Join-Path $Root 'dist'
if ($env:ANDROID_HOME -and (Test-Path $DistDir)) {
    $AaptTool = Get-ChildItem (Join-Path $env:ANDROID_HOME 'build-tools') -Filter 'aapt.exe' -Recurse -ErrorAction SilentlyContinue |
        Sort-Object -Descending -Property { try { [version](Split-Path (Split-Path $_.FullName -Parent) -Leaf) } catch { [version]'0.0' } } |
        Select-Object -First 1 -ExpandProperty FullName
    if ($AaptTool) {
        foreach ($ExistingApk in Get-ChildItem $DistDir -Filter '*.apk' -File) {
            $Badging = & $AaptTool dump badging $ExistingApk.FullName 2>$null | Out-String
            $Match = [regex]::Match($Badging, "versionCode='(\d+)'")
            if ($Match.Success) {
                $ExistingCode = [int]$Match.Groups[1].Value
                if ($VersionCode -lt $ExistingCode) {
                    throw "versionCode $VersionCode is lower than $ExistingCode in $($ExistingApk.Name); that would downgrade an installed APK"
                }
                if ($VersionCode -eq $ExistingCode -and $TargetIsReleased) {
                    throw "versionCode $VersionCode is already released in $($ExistingApk.Name); published versions cannot be reused"
                }
            }
        }
    }
}

$TargetConfig = @{
    "arm64-v8a"   = @{ Target = "aarch64-linux-android"; Clang = "aarch64-linux-android" }
    "armeabi-v7a" = @{ Target = "armv7-linux-androideabi"; Clang = "armv7a-linux-androideabi" }
    "x86_64"      = @{ Target = "x86_64-linux-android"; Clang = "x86_64-linux-android" }
}
if (-not $TargetConfig.ContainsKey($Abi)) { throw "unknown ABI $Abi" }
$Target = $TargetConfig[$Abi].Target
$ClangPrefix = $TargetConfig[$Abi].Clang

function Sort-ByVersionDesc($Items) {
    # CQ-A-11d: lexical sort puts "9.x" above "27.x"; sort dir names as
    # [version] instead (non-version names sort as 0.0).
    $Items | Sort-Object -Descending -Property {
        try { [version]$_.Name } catch { [version]'0.0' }
    }
}
$NdkCandidates = Get-ChildItem (Join-Path $env:ANDROID_HOME "ndk") -Directory -ErrorAction SilentlyContinue
$Ndk = Sort-ByVersionDesc ($NdkCandidates | Where-Object {
    Test-Path (Join-Path $_.FullName "toolchains\llvm\prebuilt\windows-x86_64\bin")
}) | Select-Object -First 1
if (-not $Ndk) { throw "No usable NDK found under $env:ANDROID_HOME\ndk" }
$NdkHome = $Ndk.FullName

$Toolchain = Join-Path $NdkHome "toolchains\llvm\prebuilt\windows-x86_64\bin"
$Clang = Get-ChildItem $Toolchain -Filter "${ClangPrefix}*-clang.cmd" -ErrorAction SilentlyContinue |
    Sort-Object Name -Descending | Select-Object -First 1 -ExpandProperty FullName
if (-not $Clang) { throw "No Android clang wrapper found in $Toolchain for $Abi" }
$EnvSuffix = $Target -replace '-','_'
$env:ANDROID_NDK_HOME = $NdkHome
$env:ANDROID_NDK = $NdkHome
Set-Item "env:CC_$EnvSuffix" $Clang
Set-Item "env:CXX_$EnvSuffix" $Clang
Set-Item "env:AR_$EnvSuffix" (Join-Path $Toolchain "llvm-ar.exe")
$LinkerVar = "CARGO_TARGET_$($EnvSuffix.ToUpper())_LINKER"
Set-Item "env:$LinkerVar" $Clang
Set-Item "env:CARGO_TARGET_$($EnvSuffix.ToUpper())_CC" $Clang
Set-Item "env:CARGO_TARGET_$($EnvSuffix.ToUpper())_CXX" $Clang
Set-Item "env:CARGO_TARGET_$($EnvSuffix.ToUpper())_AR" (Join-Path $Toolchain "llvm-ar.exe")
Set-Item "env:CARGO_TARGET_$($EnvSuffix.ToUpper())_RANLIB" (Join-Path $Toolchain "llvm-ranlib.exe")

$RustFlagsVar = "CARGO_TARGET_$($EnvSuffix.ToUpper())_RUSTFLAGS"
$ExistingFlags = (Get-Item "env:$RustFlagsVar" -ErrorAction SilentlyContinue).Value
$PageFlag = "-C link-arg=-Wl,-z,max-page-size=16384"
if ($ExistingFlags) {
    Set-Item "env:$RustFlagsVar" "$ExistingFlags $PageFlag"
} else {
    Set-Item "env:$RustFlagsVar" $PageFlag
}

Write-Host "Building libtodnet_android.so for $Target (NDK: $NdkHome)..." -ForegroundColor Cyan
cargo build --locked --release -p todnet-android --lib --target $Target
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

$SoSrc = Join-Path $Root "target\$Target\release\libtodnet_android.so"
if (-not (Test-Path $SoSrc)) { throw "Missing $SoSrc" }

$ReadElf = Join-Path $Toolchain "llvm-readelf.exe"
if (-not (Test-Path $ReadElf)) {
    # CQ-A-11b: never skip the 16 KB check silently — without readelf the
    # guarantee would rest on zipalign alone.
    throw "llvm-readelf.exe not found in $Toolchain; cannot verify 16 KB LOAD alignment"
}
$LoadLines = & $ReadElf -l $SoSrc | Select-String "^\s*LOAD\s"
foreach ($line in $LoadLines) {
    if ($line.Line -match "0x([0-9a-fA-F]+)\s*$") {
        $align = [Convert]::ToInt64($Matches[1], 16)
        if ($align -lt 0x4000) {
            throw "libtodnet_android.so has LOAD alignment 0x$($align.ToString('x')) < 0x4000 (not 16 KB page compatible)"
        }
    }
}

$Dist = Join-Path $Root "dist"
New-Item -ItemType Directory -Force -Path $Dist | Out-Null

$BuildTools = Sort-ByVersionDesc (Get-ChildItem (Join-Path $env:ANDROID_HOME "build-tools") -Directory -ErrorAction SilentlyContinue |
    Where-Object { Test-Path (Join-Path $_.FullName "aapt2.exe") }) | Select-Object -First 1
if (-not $BuildTools) { throw "No usable build-tools (aapt2.exe) under $env:ANDROID_HOME\build-tools" }
$BT = $BuildTools.FullName
$aapt2 = Join-Path $BT "aapt2.exe"
if (-not (Test-Path $aapt2)) { $aapt2 = Join-Path $BT "aapt2" }
$zipalign = Join-Path $BT "zipalign.exe"
if (-not (Test-Path $zipalign)) { $zipalign = Join-Path $BT "zipalign" }
$apksigner = Join-Path $BT "apksigner.bat"
if (-not (Test-Path $apksigner)) { $apksigner = Join-Path $BT "apksigner" }

$Stage = Join-Path $Root "dist\apk-stage"
New-Item -ItemType Directory -Force -Path $Stage | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $Stage "res") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $Stage "gen") | Out-Null

# Checked-in manifest; substitute version placeholders from Cargo.toml.
$ManifestTemplate = Get-Content (Join-Path $Root "apps\android\AndroidManifest.xml") -Raw
$Manifest = $ManifestTemplate.Replace('__VERSION_CODE__', $VersionCode.ToString()).Replace('__VERSION_NAME__', $Version)
$Manifest | Set-Content (Join-Path $Stage "AndroidManifest.xml") -Encoding utf8

$Apk = Join-Path $Dist "Todnet-$Version-android-$Abi.apk"
$Unsigned = Join-Path $Dist "Todnet-$Version-android-$Abi-unsigned.apk"
if (Test-Path $Unsigned) { Remove-Item $Unsigned -Force }

Write-Host "Compiling resources..." -ForegroundColor Cyan
$AndroidApi = "35"
$AndroidJar = Join-Path $env:ANDROID_HOME "platforms\android-$AndroidApi\android.jar"
if (-not (Test-Path $AndroidJar)) { throw "android-$AndroidApi platform jar not found at $AndroidJar (install platform $AndroidApi)" }
if (-not (Test-Path (Join-Path $BT "d8.bat"))) { throw "d8 not found in $BT" }
$ResZip = Join-Path $Stage "res.zip"
& $aapt2 compile --dir (Join-Path $Root "apps\android\res") -o $ResZip
if ($LASTEXITCODE -ne 0) { throw "aapt2 compile failed" }

Write-Host "Linking APK..." -ForegroundColor Cyan
$LibDir = Join-Path $Stage "lib\$Abi"
New-Item -ItemType Directory -Force -Path $LibDir | Out-Null
Copy-Item $SoSrc (Join-Path $LibDir "libtodnet_android.so") -Force
& $aapt2 link -o $Unsigned -I $AndroidJar --manifest (Join-Path $Stage "AndroidManifest.xml") --java (Join-Path $Stage "gen") --min-sdk-version 26 --target-sdk-version $AndroidApi $ResZip
if ($LASTEXITCODE -ne 0) { throw "aapt2 link failed" }

Write-Host "Compiling the Java host activity..." -ForegroundColor Cyan
if (-not (Get-Command javac -ErrorAction SilentlyContinue)) { throw "javac not found on PATH. Install JDK 17+." }
$ClassesDir = Join-Path $Stage "classes"
New-Item -ItemType Directory -Force -Path $ClassesDir | Out-Null
& javac --release 11 -encoding UTF-8 -Xlint:all -cp $AndroidJar -sourcepath "$(Join-Path $Root "apps\android\java");$(Join-Path $Stage "gen")" -d $ClassesDir `
    (Join-Path $Root "apps\android\java\org\todnet\rust\MainActivity.java") `
    (Join-Path $Root "apps\android\java\org\todnet\rust\TodnetVpnService.java") `
    (Join-Path $Root "apps\android\java\org\todnet\rust\TodnetTileService.java")
if ($LASTEXITCODE -ne 0) { throw "javac failed" }
$DexDir = Join-Path $Stage "dex"
New-Item -ItemType Directory -Force -Path $DexDir | Out-Null
$ClassFiles = Get-ChildItem $ClassesDir -Recurse -Filter *.class | ForEach-Object { $_.FullName }
& (Join-Path $BT "d8.bat") --min-api 26 --lib $AndroidJar --output $DexDir $ClassFiles
if ($LASTEXITCODE -ne 0) { throw "d8 failed" }
if (-not (Test-Path (Join-Path $DexDir "classes.dex"))) { throw "d8 produced no classes.dex" }

# RES-A-08: keep libtodnet_android.so STORED (uncompressed) for the sideload
# APK. AndroidManifest sets extractNativeLibs="false" so the dynamic loader
# mmaps the 16 KB-aligned .so straight from the APK without extracting a copy
# to /data on install; trading ~2x download size for faster install/cold load.
Write-Host "Adding native lib (uncompressed STORED for direct mmap)..." -ForegroundColor Cyan
if (-not (Get-Command jar -ErrorAction SilentlyContinue)) { throw "jar not found on PATH. Install JDK 17+." }
& jar uf0 $Unsigned -C $Stage "lib/$Abi/libtodnet_android.so"
if ($LASTEXITCODE -ne 0) { throw "jar failed to store native lib" }

Write-Host "Adding Java host dex..." -ForegroundColor Cyan
Add-Type -AssemblyName System.IO.Compression | Out-Null
Add-Type -AssemblyName System.IO.Compression.FileSystem | Out-Null
$zip = [System.IO.Compression.ZipFile]::Open($Unsigned, [System.IO.Compression.ZipArchiveMode]::Update)
$dexEntry = $zip.CreateEntry("classes.dex", [System.IO.Compression.CompressionLevel]::Optimal)
$dexOut = $dexEntry.Open()
$dexIn = [System.IO.File]::OpenRead((Join-Path $DexDir "classes.dex"))
$dexIn.CopyTo($dexOut)
$dexIn.Dispose()
$dexOut.Dispose()
$zip.Dispose()

Write-Host "Aligning..." -ForegroundColor Cyan
$Aligned = Join-Path $Dist "Todnet-$Version-android-$Abi-aligned.apk"
if (Test-Path $Aligned) { Remove-Item $Aligned -Force }
$PrevEAP = $ErrorActionPreference
$ErrorActionPreference = "Continue"
$ZipAlignHelp = (& $zipalign 2>&1 | Out-String)
$ErrorActionPreference = $PrevEAP
$UseP16 = $ZipAlignHelp -cmatch "\s-P\b"
if (-not $UseP16) {
    # CQ-A-11c: falling back to -p (4 KB) would silently produce an APK
    # that cannot load on 16 KB-page devices — the point of this build.
    throw "zipalign in $BT lacks -P (16 KB page alignment); update Android build-tools instead of shipping a 4 KB-aligned APK"
}
& $zipalign -P 16 -f 4 $Unsigned $Aligned
if ($LASTEXITCODE -ne 0) { throw "zipalign failed" }

Write-Host "Signing with the release keystore..." -ForegroundColor Cyan
# Passwords go through the environment (env:), never "pass:" CLI args that
# would expose them in process listings (CQ-A-12). The key password
# defaults to the store password. Both env vars are cleared in `finally`
# so an interactive session that ran this script does not retain them.
if (-not $env:TODNET_ANDROID_KEY_PASS) {
    $env:TODNET_ANDROID_KEY_PASS = $env:TODNET_ANDROID_STORE_PASS
}
try {
    & $apksigner sign --ks $Keystore --ks-key-alias $KeyAlias --v1-signing-enabled false --v2-signing-enabled true --v3-signing-enabled true --ks-pass "env:TODNET_ANDROID_STORE_PASS" --key-pass "env:TODNET_ANDROID_KEY_PASS" $Aligned
    if ($LASTEXITCODE -ne 0) { throw "apksigner failed" }
} finally {
    Remove-Item Env:TODNET_ANDROID_STORE_PASS -ErrorAction SilentlyContinue
    Remove-Item Env:TODNET_ANDROID_KEY_PASS -ErrorAction SilentlyContinue
}
Copy-Item $Aligned $Apk -Force
if (Test-Path "$Aligned.idsig") { Remove-Item "$Aligned.idsig" -Force }

Write-Host "Verifying the APK..." -ForegroundColor Cyan
& $apksigner verify --verbose $Apk
if ($LASTEXITCODE -ne 0) { throw "apksigner verify failed" }
& $zipalign -c -P 16 4 $Apk
if ($LASTEXITCODE -ne 0) { throw "zipalign verification failed" }

Remove-Item $Aligned -Force
Remove-Item $Unsigned -Force
Remove-Item -Recurse -Force $Stage -ErrorAction SilentlyContinue
$ApkBytes = (Get-Item $Apk).Length
$SoBytes = (Get-Item $SoSrc).Length
Write-Host ("Artifact sizes: APK {0:N0} B ({1:N2} MiB), .so (STORED) {2:N0} B ({3:N2} MiB)" -f $ApkBytes, ($ApkBytes / 1MB), $SoBytes, ($SoBytes / 1MB)) -ForegroundColor Gray
Write-Host "Wrote $Apk" -ForegroundColor Green
