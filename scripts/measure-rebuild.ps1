# Use the real Locker protocol and fresh state on two local paths.
# The harness replaces peer addresses and never connects to a running fleet.
[CmdletBinding()]
param(
    [string]$File = (Join-Path $PSScriptRoot '../examples/rebuild/locker.toml'),
    [ValidateRange(1,32)][int]$MiB = 8,
    [ValidateRange(1,10000)][int]$Patches = 2048,
    [switch]$Summary
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$filePath = (Resolve-Path -LiteralPath $File).Path
$previous = @{}
foreach ($key in 'LOCKER_BENCH_FILE','LOCKER_BENCH_MIB','LOCKER_BENCH_PATCHES') {
    $previous[$key] = [Environment]::GetEnvironmentVariable($key)
}
Push-Location -LiteralPath $root
try {
    $env:LOCKER_BENCH_FILE = $filePath
    $env:LOCKER_BENCH_MIB = "$MiB"
    $env:LOCKER_BENCH_PATCHES = "$Patches"
    $output = cargo test --offline --release --locked -p locker --bin locker rebuild_write_benchmark -- --ignored --nocapture
    if ($LASTEXITCODE) { throw "Benchmark failed. $output" }
    $row = @($output | Where-Object { $_ -match '^RESULT ' })
    if ($row.Count -ne 1) { throw 'Missing benchmark result' }
    $result = $row[0].Substring(7) | ConvertFrom-Json
    if ($Summary) {
        foreach ($phase in 'healthy','rebuilding','after') {
            $result.$phase.PSObject.Properties.Remove('latency_ns')
        }
    }
    $result | ConvertTo-Json -Depth 6 -Compress
} finally {
    Pop-Location
    foreach ($key in $previous.Keys) {
        [Environment]::SetEnvironmentVariable($key, $previous[$key])
    }
}
