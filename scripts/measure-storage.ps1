# Exercise Locker's real TLS and disk protocol. No image pull or active fleet.
[CmdletBinding()]
param(
    [string]$File = (Join-Path $PSScriptRoot '../examples/storage-lab/locker.toml'),
    [ValidateRange(1, 2048)][int]$MiB = 1,
    [ValidateRange(1, 10000)][int]$Patches = 20,
    [switch]$Compressible,
    [switch]$Summary
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$filePath = (Resolve-Path -LiteralPath $File).Path
$previous = @{}
foreach ($key in 'LOCKER_BENCH_FILE','LOCKER_BENCH_MIB','LOCKER_BENCH_TEXT','LOCKER_BENCH_PATCHES') {
    $previous[$key] = [Environment]::GetEnvironmentVariable($key)
}
Push-Location -LiteralPath $root
try {
    $env:LOCKER_BENCH_FILE = $filePath
    $env:LOCKER_BENCH_MIB = "$MiB"
    $env:LOCKER_BENCH_PATCHES = "$Patches"
    $env:LOCKER_BENCH_TEXT = if ($Compressible) { '1' } else { $null }
    Write-Host "Atlas and Cedar use temporary directories under $root"
    Write-Host "Birch uses $([IO.Path]::GetTempPath())"
    $output = cargo test --release --locked -p locker --bin locker physical_volume_benchmark -- --ignored --nocapture
    if ($LASTEXITCODE) { throw "Benchmark failed. $output" }
    $row = @($output | Where-Object { $_ -match '^RESULT ' })
    if ($row.Count -ne 1) { throw 'Missing benchmark result' }
    $result = $row[0].Substring(7) | ConvertFrom-Json
    $rate = [Math]::Round(1000 * $result.mib / $result.fill_ms, 2)
    $result | Add-Member -NotePropertyName throughput_mib_s -NotePropertyValue $rate
    if ($result.patch_ms.Count) {
        $sorted = @($result.patch_ms | Sort-Object)
        $result | Add-Member -NotePropertyName samples -NotePropertyValue $sorted.Count
        $result | Add-Member -NotePropertyName p99_ms -NotePropertyValue $sorted[[math]::Ceiling(0.99 * $sorted.Count) - 1]
        $result | Add-Member -NotePropertyName p999_ms -NotePropertyValue $sorted[[math]::Ceiling(0.999 * $sorted.Count) - 1]
        $result | Add-Member -NotePropertyName max_ms -NotePropertyValue $sorted[-1]
    }
    if ($Summary) {
        $result = $result | Select-Object -Property * -ExcludeProperty patch_ms,applied
    }
    $result | ConvertTo-Json -Depth 5 -Compress
} finally {
    Pop-Location
    foreach ($key in $previous.Keys) {
        [Environment]::SetEnvironmentVariable($key, $previous[$key])
    }
}
