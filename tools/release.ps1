# Todnet release helper.
#
# Checks a clean tree and passing tests, sets the workspace version in
# Cargo.toml, stamps the changelog date, commits and creates an annotated
# vX.Y.Z tag. NEVER pushes — review the commit/tag and push only with approval.
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File tools/release.ps1 -Version 1.4.0

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Version
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot | Resolve-Path
Set-Location $Root

function Get-WorkspaceVersion {
    $cargo = Get-Content (Join-Path $Root 'Cargo.toml') -Raw
    $inPackage = $false
    foreach ($line in ($cargo -split "`r?`n")) {
        if ($line -match '^\s*\[(.+)\]\s*$') {
            $inPackage = ($Matches[1].Trim() -eq 'workspace.package')
            continue
        }
        if ($inPackage -and $line -match '^\s*version\s*=\s*"([^"]+)"') {
            return $Matches[1]
        }
    }
    throw 'Could not read [workspace.package] version from Cargo.toml'
}

function Assert-SemverHigher([string]$Candidate, [string]$Current) {
    $parts = $Candidate.Split('.')
    if ($parts.Count -ne 3 -or ($parts | Where-Object { $_ -notmatch '^\d+$' }).Count -ne 0) {
        throw "Version '$Candidate' must be exactly MAJOR.MINOR.PATCH with numeric parts"
    }
    $c = $Candidate.Split('.') | ForEach-Object { [long]$_ }
    $p = $Current.Split('.') | ForEach-Object { [long]$_ }
    for ($i = 0; $i -lt 3; $i++) {
        if ($c[$i] -gt $p[$i]) { return }
        if ($c[$i] -lt $p[$i]) {
            throw "Version $Candidate is not higher than current $Current; published versions cannot be reused or downgraded"
        }
    }
    throw "Version $Candidate equals current $Current; bump the version before releasing"
}

$Current = Get-WorkspaceVersion
Assert-SemverHigher $Version $Current

$vp = $Version.Split('.') | ForEach-Object { [long]$_ }
if ($vp[1] -gt 99 -or $vp[2] -gt 99) {
    throw 'minor and patch must be <= 99 for monotonic Android versionCode derivation'
}
$VersionCode = $vp[0] * 10000 + $vp[1] * 100 + $vp[2]
if ($VersionCode -le 10317) {
    throw "Derived versionCode $VersionCode is not higher than the last released 10317"
}

# 1. Clean tree.
$status = git status --porcelain
if ($LASTEXITCODE -ne 0) { throw 'git status failed' }
if ($status) { throw "Working tree is not clean; commit or stash changes before releasing:`n$status" }
$branch = git rev-parse --abbrev-ref HEAD
if ($LASTEXITCODE -ne 0 -or $branch -eq 'HEAD') { throw 'Detached HEAD; check out main before releasing' }
if ($branch -ne 'main') { throw "Releases must be prepared on main (current: $branch)" }
foreach ($key in @('user.name', 'user.email')) {
    git config --get $key | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "git $key is not configured; set it before releasing" }
}

# 2. Tag must not already exist locally or on origin.
$Tag = "v$Version"
git rev-parse --verify --quiet "refs/tags/$Tag" | Out-Null
if ($LASTEXITCODE -eq 0) { throw "Tag $Tag already exists locally; published tags cannot be reused" }
$remoteTags = git ls-remote --tags origin "refs/tags/$Tag" 2>$null
if ($LASTEXITCODE -eq 0 -and $remoteTags) { throw "Tag $Tag already exists on origin; published tags cannot be reused" }

# 3. Changelog must have user-visible notes for this release.
$changelogPath = Join-Path $Root 'CHANGELOG.md'
if (-not (Test-Path $changelogPath)) { throw 'CHANGELOG.md is missing' }
$changelog = Get-Content $changelogPath -Raw
$planned = "## $Version - TBD"
$hasPlanned = $changelog.Contains($planned)
if (-not $hasPlanned -and -not $changelog.Contains('## Unreleased')) {
    throw "CHANGELOG.md has neither '$planned' nor '## Unreleased'"
}
$section = if ($hasPlanned) {
    $start = $changelog.IndexOf($planned)
    $next = $changelog.IndexOf("`n## ", $start + $planned.Length)
    if ($next -lt 0) { $changelog.Substring($start) } else { $changelog.Substring($start, $next - $start) }
} else {
    $start = $changelog.IndexOf('## Unreleased')
    $next = $changelog.IndexOf("`n## ", $start + 13)
    if ($next -lt 0) { $changelog.Substring($start) } else { $changelog.Substring($start, $next - $start) }
}
if (-not ($section -match '(?m)^-\s+\S')) {
    throw "No changelog entries found for $Version; every user-visible change needs a line"
}

# 4. Passing tests and checks.
Write-Host "Running verification for $Tag (versionCode $VersionCode)..." -ForegroundColor Cyan
New-Item -ItemType Directory -Force -Path (Join-Path $Root 'target\debug\examples') | Out-Null
$cargo = Get-Command cargo -ErrorAction Stop
& $cargo fmt --all -- --check
if ($LASTEXITCODE -ne 0) { throw 'cargo fmt failed' }
& $cargo clippy --workspace --all-targets -- -D warnings
if ($LASTEXITCODE -ne 0) { throw 'cargo clippy failed' }
& $cargo test --locked --workspace
if ($LASTEXITCODE -ne 0) { throw 'cargo test failed' }
& node --test (Join-Path $Root 'ui\tests\*.test.mjs')
if ($LASTEXITCODE -ne 0) { throw 'UI regression tests failed' }
& $cargo build -p todnet-windows
if ($LASTEXITCODE -ne 0) { throw 'debug build failed' }
& (Join-Path $PSScriptRoot 'smoke-test.ps1')
if (-not $?) { throw 'smoke test failed' }

# 5. Set version and stamp changelog date, commit and tag locally only.
# Any failure from here restores the pre-release tree so nothing is half-changed.
$Date = (Get-Date).ToUniversalTime().ToString('yyyy-MM-dd')
$committed = $false
$tagged = $false
try {
    $cargoPath = Join-Path $Root 'Cargo.toml'
    $original = [IO.File]::ReadAllText($cargoPath)
    $updated = $original
    $inPackage = $false
    $replaced = $false
    $offset = 0
    foreach ($line in ($original -split "(?<=\n)")) {
        $bare = $line.TrimEnd("`r", "`n")
        if ($bare -match '^\s*\[(.+)\]\s*$') {
            $inPackage = ($Matches[1].Trim() -eq 'workspace.package')
            $offset += $line.Length
            continue
        }
        if ($inPackage -and -not $replaced -and $bare -match '^(\s*version\s*=\s*")([^"]+)(")') {
            $valueOffset = $offset + $Matches[1].Length
            $updated = $updated.Remove($valueOffset, $Matches[2].Length).Insert($valueOffset, $Version)
            $replaced = $true
            break
        }
        $offset += $line.Length
    }
    if (-not $replaced) { throw 'Failed to update [workspace.package] version in Cargo.toml' }
    [IO.File]::WriteAllText($cargoPath, $updated, (New-Object System.Text.UTF8Encoding($false)))
    # --locked builds require Cargo.lock to carry the new workspace package version.
    & $cargo update --workspace --offline
    if ($LASTEXITCODE -ne 0) { throw 'cargo update --workspace --offline failed' }

    if ($hasPlanned) {
        $updated = $changelog.Replace($planned, "## $Version - $Date")
    } else {
        $fresh = "## Unreleased`n`n### Added`n`n### Changed`n`n### Fixed`n`n### Security`n`n"
        $updated = $changelog.Replace('## Unreleased', "## $Version - $Date`n`n" + $fresh.TrimEnd())
    }
    $nl = if ($changelog.Contains("`r`n")) { "`r`n" } else { "`n" }
    [IO.File]::WriteAllText($changelogPath, $updated.Replace("`r`n", "`n").Replace("`n", $nl), (New-Object System.Text.UTF8Encoding($false)))

    git add Cargo.toml Cargo.lock CHANGELOG.md
    if ($LASTEXITCODE -ne 0) { throw 'git add failed' }
    git commit -m "release: $Tag"
    if ($LASTEXITCODE -ne 0) { throw 'git commit failed' }
    $committed = $true
    git tag -a $Tag -m "Todnet $Tag"
    if ($LASTEXITCODE -ne 0) { throw 'git tag failed' }
    $tagged = $true
} catch {
    # Roll back completely on any failure after files were touched.
    if ($tagged) { git tag -d $Tag | Out-Null }
    if ($committed) { git reset --hard HEAD~1 | Out-Null }
    else {
        git reset -q HEAD -- Cargo.toml Cargo.lock CHANGELOG.md | Out-Null
        git checkout -- Cargo.toml Cargo.lock CHANGELOG.md | Out-Null
    }
    throw
}

Write-Host "`n$Tag is committed and tagged locally ($Date, versionCode $VersionCode). Nothing was pushed." -ForegroundColor Green
Write-Host 'Review, then push only with explicit approval:' -ForegroundColor Yellow
Write-Host "  git push origin main"
Write-Host "  git push origin $Tag"
