# Headless control-plane smoke test.
#
# Starts `Todnet.exe --headless`, reads the per-process port/token files,
# verifies that /api/state answers with the token, then asks the service to
# quit. Used by CI and usable locally after a debug build.
#
#   cargo build -p todnet-windows
#   powershell -ExecutionPolicy Bypass -File tools/smoke-test.ps1

param(
    [string]$Exe = (Join-Path $PSScriptRoot '..\target\debug\Todnet.exe'),
    [int]$TimeoutSec = 30
)

$ErrorActionPreference = 'Stop'

if (-not (Test-Path $Exe)) {
    throw "Executable not found: $Exe (build it with: cargo build -p todnet-windows)"
}

$appDir = Join-Path $env:APPDATA 'Todnet'
$portFile = Join-Path $appDir 'port'
$tokenFile = Join-Path $appDir 'api-token'
Remove-Item $portFile, $tokenFile -ErrorAction SilentlyContinue

$proc = Start-Process -FilePath $Exe -ArgumentList '--headless' -PassThru
try {
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ((Get-Date) -lt $deadline) {
        if ((Test-Path $portFile) -and (Test-Path $tokenFile)) { break }
        if ($proc.HasExited) { throw "Headless process exited early with code $($proc.ExitCode)" }
        Start-Sleep -Milliseconds 200
    }
    if (-not ((Test-Path $portFile) -and (Test-Path $tokenFile))) {
        throw "port/api-token files did not appear within ${TimeoutSec}s"
    }

    $addr = (Get-Content $portFile -Raw).Trim()
    $token = (Get-Content $tokenFile -Raw).Trim()
    if (-not $addr -or -not $token) { throw 'port or api-token file is empty' }
    $headers = @{ 'x-todnet-token' = $token }

    $stateResponse = Invoke-WebRequest -Uri "http://$addr/api/state" -Headers $headers `
        -UseBasicParsing -TimeoutSec 10
    if ($stateResponse.StatusCode -ne 200) {
        throw "/api/state returned HTTP $($stateResponse.StatusCode)"
    }
    $state = $stateResponse.Content | ConvertFrom-Json
    Write-Host "OK: /api/state answered (version=$($state.version), state=$($state.status.state))"

    $quitResponse = Invoke-WebRequest -Uri "http://$addr/api/quit" -Method POST -Headers $headers `
        -Body '{}' -ContentType 'application/json' -UseBasicParsing -TimeoutSec 10
    Write-Host "OK: /api/quit returned HTTP $($quitResponse.StatusCode)"

    if (-not $proc.WaitForExit(10000)) {
        throw 'Headless process did not exit after /api/quit'
    }
    Write-Host "OK: headless service exited cleanly (code $($proc.ExitCode))"
}
finally {
    if (-not $proc.HasExited) { $proc.Kill() }
    Remove-Item $portFile, $tokenFile -ErrorAction SilentlyContinue
}
