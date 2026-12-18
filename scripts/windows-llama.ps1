<#
.SYNOPSIS
  Checks `llampipe worker --rpc-server` on Windows with an official
  llama.cpp release (loopback only, one PC).

.DESCRIPTION
  -LlamaDir is an extracted official llama.cpp Windows release
  (llama-<tag>-bin-win-cpu-x64.zip) and -Model a small GGUF model.

  1. "exe alone": ggml-rpc-server.exe copied into a folder WITHOUT the DLLs
     of its release. Expected: llampipe stops with exit code 1 and explains
     that a DLL is missing (STATUS_DLL_NOT_FOUND) instead of restarting
     forever. The DLLs ggml-rpc-server.exe imports are listed (dumpbin).
  2. "llama.cpp folder": llampipe.exe copied into the release folder,
     `llampipe worker 127.0.0.1 --rpc-server` + `llampipe server 127.0.0.1`
     (0.2.0 short form). llama.cpp lists the RPC device and generates text
     through the tunnel.
  3. ggml-rpc-server.exe is killed: llampipe restarts it and generation
     works again.
  4. llampipe itself is force-killed (TerminateProcess, as from Task
     Manager): ggml-rpc-server must end with it.

  This runs on one PC only; it is not the release E2E on two real PCs.
#>
param(
    [string]$Exe = ".\target\x86_64-pc-windows-msvc\release\llampipe.exe",
    [Parameter(Mandatory = $true)][string]$LlamaDir,
    [Parameter(Mandatory = $true)][string]$Model,
    [string]$Dumpbin = "",
    [int]$TimeoutSeconds = 60
)

$ErrorActionPreference = "Stop"
$Exe = (Resolve-Path $Exe).Path
$LlamaDir = (Resolve-Path $LlamaDir).Path
$Model = (Resolve-Path $Model).Path
$work = Join-Path ([System.IO.Path]::GetTempPath()) ("llampipe-llama-" + [guid]::NewGuid())
$logDir = Join-Path $work "logs"
New-Item -ItemType Directory -Path $logDir | Out-Null
$procs = @()
$failed = $false

# No "System Error" message boxes for a missing DLL: child processes inherit
# this error mode (a person at the PC would see the box naming the DLL).
Add-Type -Namespace Win32 -Name ErrMode -MemberDefinition '[DllImport("kernel32.dll")] public static extern uint SetErrorMode(uint mode);'
[Win32.ErrMode]::SetErrorMode(0x0003) | Out-Null

function Start-Logged([string]$name, [string]$file, [string[]]$arguments, [string]$cwd) {
    $p = Start-Process -FilePath $file -ArgumentList $arguments -NoNewWindow -PassThru `
        -WorkingDirectory $cwd `
        -RedirectStandardOutput (Join-Path $logDir "$name.out.log") `
        -RedirectStandardError (Join-Path $logDir "$name.err.log")
    $script:procs += $p
    return $p
}

function Get-Log([string]$name) {
    $text = ""
    foreach ($s in @("out", "err")) {
        $f = Join-Path $logDir "$name.$s.log"
        if (Test-Path $f) { $text += (Get-Content $f -Raw) + "`n" }
    }
    return $text
}

function Wait-Pattern([string]$name, [string]$pattern, [int]$count = 1) {
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline) {
        if (([regex]::Matches((Get-Log $name), $pattern)).Count -ge $count) { return $true }
        Start-Sleep -Milliseconds 200
    }
    return $false
}

function Pass([string]$msg) { Write-Host "[PASS] $msg" }

function Find-Tool {
    foreach ($n in @("llama-completion.exe", "llama-cli.exe")) {
        $p = Join-Path $LlamaDir $n
        if (Test-Path $p) { return $p }
    }
    throw "no llama-completion.exe / llama-cli.exe in $LlamaDir"
}

function Invoke-Llama([string]$name, [string[]]$arguments) {
    $p = Start-Logged $name (Find-Tool) $arguments $LlamaDir
    if (-not $p.WaitForExit(300000)) { throw "$name did not finish" }
    $p.WaitForExit()
    return @{ Code = $p.ExitCode; Out = (Get-Content (Join-Path $logDir "$name.out.log") -Raw); All = (Get-Log $name) }
}

function Invoke-Generation([string]$name) {
    $r = Invoke-Llama $name @("-m", "`"$Model`"", "--rpc", "127.0.0.1:50050", "-ngl", "99", "-n", "32",
        "-p", "`"Once upon a time`"", "-no-cnv", "-s", "1", "--temp", "0")
    $text = ("" + $r.Out).Trim()
    if ($r.Code -ne 0 -or $text.Length -le "Once upon a time".Length) {
        throw "$name failed (exit $($r.Code)): $text"
    }
    return $text.Replace("`n", " ")
}

try {
    $rpcExe = Join-Path $LlamaDir "ggml-rpc-server.exe"
    if (-not (Test-Path $rpcExe)) { throw "no ggml-rpc-server.exe in $LlamaDir" }
    & $Exe --version

    # ---- 1. ggml-rpc-server.exe without its DLLs -------------------------
    if ($Dumpbin -and (Test-Path $Dumpbin)) {
        Write-Host "DLLs imported by ggml-rpc-server.exe:"
        & $Dumpbin /nologo /dependents $rpcExe | Select-String "\.dll" | ForEach-Object { Write-Host "   $($_.Line.Trim())" }
    }
    $alone = Join-Path $work "alone"
    New-Item -ItemType Directory -Path $alone | Out-Null
    Copy-Item $Exe, $rpcExe $alone
    $p = Start-Logged "alone-worker" (Join-Path $alone "llampipe.exe") @(
        "worker", "127.0.0.1", "--bind", "127.0.0.1:51061", "--target", "127.0.0.1:50062", "--rpc-server") $alone
    if (-not $p.WaitForExit($TimeoutSeconds * 1000)) { throw "exe alone: llampipe did not stop (restarting forever?)" }
    $p.WaitForExit()
    $log = Get-Log "alone-worker"
    if ($p.ExitCode -ne 1 -or $log -notmatch "DLL") {
        throw "exe alone: expected exit code 1 with a missing-DLL explanation, got $($p.ExitCode):`n$log"
    }
    Pass "ggml-rpc-server.exe alone (without the DLLs of its release) does not run: llampipe exits 1 and explains the missing DLL"
    ($log -split "`n" | Select-String "ERROR") | ForEach-Object { Write-Host "       $($_.Line)" }

    # ---- 2. llampipe.exe inside the llama.cpp folder ---------------------
    Copy-Item $Exe $LlamaDir
    $lp = Join-Path $LlamaDir "llampipe.exe"
    $worker = Start-Logged "worker" $lp @("worker", "127.0.0.1", "--rpc-server") $LlamaDir
    Start-Sleep -Seconds 2
    Start-Logged "server" $lp @("server", "127.0.0.1") $LlamaDir | Out-Null
    if (-not ((Wait-Pattern "server" "\[READY\]") -and (Wait-Pattern "worker" "\[READY\]"))) {
        throw "both sides did not reach [READY]"
    }
    if (-not (Wait-Pattern "worker" "\[RPC\].*endpoint")) { throw "ggml-rpc-server did not start" }
    Pass "worker --rpc-server started the official ggml-rpc-server.exe; both sides READY (short CLI on loopback)"

    $r = Invoke-Llama "list-devices" @("--rpc", "127.0.0.1:50050", "--list-devices")
    $dev = ($r.All -split "`n" | Where-Object { $_.Trim().StartsWith("RPC0") } | Select-Object -First 1)
    if (-not $dev -or $dev -notmatch "127\.0\.0\.1:50050") { throw "RPC device not listed:`n$($r.All)" }
    Pass "llama.cpp --list-devices through the tunnel: $($dev.Trim())"

    $text = Invoke-Generation "generate-1"
    Pass "llama.cpp generation through llampipe + ggml-rpc-server: '$($text.Substring(0, [Math]::Min(60, $text.Length)))'"

    # ---- 3. ggml-rpc-server killed -> restarted ---------------------------
    Get-Process -Name "ggml-rpc-server" | Stop-Process -Force
    if (-not (Wait-Pattern "worker" "ggml-rpc-server exited")) { throw "exit not noticed" }
    if (-not (Wait-Pattern "worker" "\[RPC\].*endpoint" 2)) { throw "ggml-rpc-server was not restarted" }
    $text = Invoke-Generation "generate-2"
    Pass "ggml-rpc-server killed -> restarted by llampipe; generation works again"

    # ---- 4. llampipe force-killed -> ggml-rpc-server ends too (job object) -
    Stop-Process -Id $worker.Id -Force
    $deadline = (Get-Date).AddSeconds(10)
    do {
        Start-Sleep -Milliseconds 200
        $left = @(Get-Process -Name "ggml-rpc-server" -ErrorAction SilentlyContinue)
    } while ($left.Count -gt 0 -and (Get-Date) -lt $deadline)
    if ($left.Count -gt 0) { throw "ggml-rpc-server survived a force-killed llampipe" }
    Pass "llampipe force-killed (TerminateProcess) -> ggml-rpc-server ended with it"
}
catch {
    Write-Host "[FAIL] $_"
    $failed = $true
}
finally {
    foreach ($p in $procs) { if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue } }
    Get-Process -Name "ggml-rpc-server" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    foreach ($f in Get-ChildItem $logDir) {
        if ($f.Length -eq 0) { continue }
        Write-Host "----- $($f.Name)"
        Get-Content $f.FullName -TotalCount 200 | Write-Host
    }
}
if ($failed) { exit 1 }
exit 0
