# Manual verification for Phase 0 item 0.1 (TUN kill-switch fail-closed).
#
# This cannot be automated in CI: it needs administrator rights, a working
# Wintun adapter, a live MASQUE tunnel and a blocked state. Run it on a Windows
# test machine while the app is connected in TUN mode with the kill switch on,
# then force an edge failure (e.g. block TCP/2499 to the edge with a firewall
# rule) so the UI reports "traffic is blocked (kill switch)".
#
#   powershell -ExecutionPolicy Bypass -File tools\verify-killswitch.ps1 `
#       -AdapterAlias Todnet -Target 1.1.1.1:443
#
# EXPECTED (fail closed):
#   - the virtual adapter still exists and still owns the 0.0.0.0/0 route;
#   - a raw TCP connection to the target FAILS;
#   - /api/state reports status.blocked = true.
# Any PASS on the connectivity probe while blocked means the kill switch is
# leaking; record that result and fix it in Phase 1 (item 1.1) before release.

param(
    [string]$AdapterAlias = 'Todnet',
    [string]$Target = '1.1.1.1:443',
    [string]$ApiAddr = ''
)

$ErrorActionPreference = 'Stop'

$principal = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this script from an elevated PowerShell prompt.'
}

$adapter = Get-NetAdapter -Name $AdapterAlias -ErrorAction SilentlyContinue
if (-not $adapter) {
    throw "Virtual adapter '$AdapterAlias' is missing after entering the blocked state (kill switch leaked)."
}
Write-Host "PASS: adapter '$AdapterAlias' still exists (status: $($adapter.Status))"

$route = Get-NetRoute -DestinationPrefix '0.0.0.0/0' -InterfaceIndex $adapter.ifIndex -ErrorAction SilentlyContinue
if (-not $route) {
    throw "Adapter '$AdapterAlias' no longer owns the default route (kill switch leaked)."
}
Write-Host "PASS: default route still points at interface index $($adapter.ifIndex)"

# A plain TCP connect is not enough: with a TUN adapter the userspace stack can
# complete the handshake locally even when nothing is forwarded. Send a real
# request and require that no response comes back.
$parts = $Target.Split(':')
$client = [Net.Sockets.TcpClient]::new()
try {
    $connect = $client.ConnectAsync($parts[0], [int]$parts[1])
    if (-not $connect.Wait([TimeSpan]::FromSeconds(5)) -or -not $client.Connected) {
        Write-Host "PASS: TCP connect to $Target was refused while blocked"
        return
    }
    Write-Host "INFO: TCP handshake completed locally (expected with the TUN stack); probing data flow"
    $stream = $client.GetStream()
    $stream.ReadTimeout = 5000
    $request = [Text.Encoding]::ASCII.GetBytes("GET / HTTP/1.0`r`nHost: $($parts[0])`r`n`r`n")
    $stream.Write($request, 0, $request.Length)
    $buf = New-Object byte[] 256
    try {
        $read = $stream.Read($buf, 0, $buf.Length)
        if ($read -gt 0) {
            throw "HTTP response from $Target ($read bytes) while blocked: traffic leaked."
        }
    }
    catch [System.IO.IOException] {
        Write-Host "PASS: no response from $Target while blocked (read timed out)"
    }
}
catch [System.Net.Sockets.SocketException] {
    Write-Host "PASS: TCP connection to $Target failed as expected ($($_.Exception.SocketErrorCode))"
}
finally {
    $client.Dispose()
}

$portFile = Join-Path $env:APPDATA 'Todnet\port'
if (-not $ApiAddr -and (Test-Path $portFile)) {
    $ApiAddr = (Get-Content $portFile -Raw).Trim()
}
$tokenFile = Join-Path $env:APPDATA 'Todnet\api-token'
if (Test-Path $tokenFile) {
    $token = (Get-Content $tokenFile -Raw).Trim()
    if ($token -and $ApiAddr) {
        try {
            $state = Invoke-RestMethod -Uri "http://$ApiAddr/api/state" `
                -Headers @{ 'x-todnet-token' = $token } -TimeoutSec 5
            Write-Host "INFO: reported state=$($state.status.state), blocked=$($state.status.blocked)"
            if (-not $state.status.blocked) {
                Write-Warning 'The app does not report status.blocked; the probe above may not have run in the blocked state.'
            }
        }
        catch {
            Write-Warning "Could not read /api/state at $ApiAddr : $_"
        }
    }
}

Write-Host 'Verification complete. Attach this output to Phase 0 item 0.1.'
