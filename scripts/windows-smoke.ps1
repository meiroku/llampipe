<#
.SYNOPSIS
  Smoke test of llampipe.exe on one Windows PC (loopback only).

.DESCRIPTION
  Starts an echo server standing in for ggml-rpc-server on 127.0.0.1:50052,
  then `llampipe worker` and (a few seconds later) `llampipe server`, both on
  127.0.0.1 with fixed P2P ports, waits for [READY] on both sides and sends
  data through 127.0.0.1:50050 several times (each session reuses the same
  P2P connection). Exits with 0 on success.

  This only checks that the executable works on Windows. It is not the
  release E2E test on the two real PCs (see docs/E2E.md).

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts\windows-smoke.ps1 -Exe .\llampipe.exe
#>
param(
    [string]$Exe = ".\target\x86_64-pc-windows-msvc\release\llampipe.exe",
    [int]$StartDelaySeconds = 3,
    [int]$ReadyTimeoutSeconds = 60
)

$ErrorActionPreference = "Stop"
$Exe = (Resolve-Path $Exe).Path
$logDir = Join-Path ([System.IO.Path]::GetTempPath()) ("llampipe-smoke-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $logDir | Out-Null
$procs = @()
$failed = $false

function Start-Llampipe([string]$name, [string[]]$arguments) {
    $p = Start-Process -FilePath $Exe -ArgumentList $arguments -NoNewWindow -PassThru `
        -RedirectStandardOutput (Join-Path $logDir "$name.out.log") `
        -RedirectStandardError (Join-Path $logDir "$name.err.log")
    $script:procs += $p
    return $p
}

function Wait-Ready([string]$name) {
    $deadline = (Get-Date).AddSeconds($ReadyTimeoutSeconds)
    $log = Join-Path $logDir "$name.out.log"
    while ((Get-Date) -lt $deadline) {
        if ((Test-Path $log) -and (Select-String -Path $log -Pattern "\[READY\]" -Quiet)) { return $true }
        Start-Sleep -Milliseconds 200
    }
    return $false
}

function Invoke-Roundtrip([int]$size, [int]$seed) {
    $data = New-Object byte[] $size
    (New-Object System.Random $seed).NextBytes($data)
    $client = [System.Net.Sockets.TcpClient]::new()
    $client.Connect("127.0.0.1", 50050)
    $stream = $client.GetStream()
    $received = New-Object System.IO.MemoryStream
    $reader = $stream.CopyToAsync($received)
    $stream.Write($data, 0, $data.Length)
    $client.Client.Shutdown([System.Net.Sockets.SocketShutdown]::Send)
    if (-not $reader.Wait(60000)) { throw "timeout waiting for the echo" }
    $client.Close()
    $got = $received.ToArray()
    return ($got.Length -eq $data.Length) -and [System.Linq.Enumerable]::SequenceEqual($data, $got)
}

$echo = Start-Job -ScriptBlock {
    $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 50052)
    $listener.Start()
    while ($true) {
        $c = $listener.AcceptTcpClient()
        $s = $c.GetStream()
        $buf = New-Object byte[] 65536
        while (($n = $s.Read($buf, 0, $buf.Length)) -gt 0) { $s.Write($buf, 0, $n) }
        $c.Client.Shutdown([System.Net.Sockets.SocketShutdown]::Send)
        $c.Close()
    }
}

try {
    Start-Sleep -Seconds 2
    & $Exe --version
    Start-Llampipe "worker" @("worker", "--bind", "127.0.0.1:51001", "--peer", "127.0.0.1:52001", "--target", "127.0.0.1:50052") | Out-Null
    Start-Sleep -Seconds $StartDelaySeconds
    Start-Llampipe "server" @("server", "--bind", "127.0.0.1:52001", "--peer", "127.0.0.1:51001", "--listen", "127.0.0.1:50050") | Out-Null

    $t0 = Get-Date
    if (-not ((Wait-Ready "server") -and (Wait-Ready "worker"))) { throw "both sides did not reach [READY]" }
    Write-Host ("[PASS] both sides READY {0:N1}s after the server started" -f ((Get-Date) - $t0).TotalSeconds)

    $i = 0
    foreach ($size in @(1, 1000, 1048576, 8388608)) {
        $i++
        if (-not (Invoke-Roundtrip $size $i)) { throw "data mismatch for $size bytes" }
        Write-Host "[PASS] $size bytes echoed through the tunnel"
    }
    $connects = (Select-String -Path (Join-Path $logDir "server.out.log") -Pattern "P2P connected").Count
    if ($connects -ne 1) { throw "expected one P2P connection, saw $connects" }
    Write-Host "[PASS] all sessions used one P2P connection"
}
catch {
    Write-Host "[FAIL] $_"
    $failed = $true
}
finally {
    foreach ($p in $procs) { if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force } }
    Stop-Job $echo -ErrorAction SilentlyContinue | Out-Null
    Remove-Job $echo -Force -ErrorAction SilentlyContinue | Out-Null
    foreach ($f in Get-ChildItem $logDir) {
        Write-Host "----- $($f.Name)"
        Get-Content $f.FullName | Write-Host
    }
}
if ($failed) { exit 1 }
exit 0
