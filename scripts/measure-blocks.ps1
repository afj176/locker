# Run only against the disposable block-bench example.
[CmdletBinding()]
param([switch]$OverwriteScratch)

$ErrorActionPreference = 'Stop'
if (!$OverwriteScratch) { throw 'Pass -OverwriteScratch to replace the benchmark file /data/blob.' }
$url = 'http://127.0.0.1:8097/cgi-bin/io'
function Read-LockerBenchmark {
    $result = @(curl.exe --noproxy '*' -fsS --max-time 120 $url)
    if ($LASTEXITCODE -or $result.Count -ne 2 -or $result[0] -notmatch '^[a-z0-9-]+\s+1048576$' -or
        $result[1] -notmatch '^[a-f0-9]{64}  /data/blob$') { throw "Read failed. Reply $result" }
    $result
}
function Measure-LockerBlockIO([string]$op) {
    $time = [Diagnostics.Stopwatch]::StartNew()
    $reply = curl.exe --noproxy '*' -fsS -d x --max-time 120 "$($url)?$op"
    $ms = $time.Elapsed.TotalMilliseconds
    if ($LASTEXITCODE -or $reply -notmatch '^[a-z0-9-]+\s+1048576$') { throw "$op failed. Reply $reply" }
    [math]::Round($ms, 2)
}
$probe = @(curl.exe --noproxy '*' -fsS --max-time 120 $url)
if ($LASTEXITCODE -or ($probe[0] -ne 'empty' -and ($probe.Count -ne 2 -or
    $probe[1] -notmatch '^[a-f0-9]{64}  /data/blob$'))) { throw 'Start the block-bench fleet forwarder first.' }
$fill = Measure-LockerBlockIO 'fill'
$first = Read-LockerBenchmark
$patch = @(foreach ($i in 1..20) { Measure-LockerBlockIO 'patch' })
$after = Read-LockerBenchmark
if ($first[1] -eq $after[1]) { throw 'Digest did not change' }
$values = @($patch | Sort-Object)
[pscustomobject]@{
    fill_ms = $fill
    patch_ms = $patch
    median_ms = ($values[9] + $values[10]) / 2
    p95_ms = $values[18]
    initial = $first
    final = $after
} | ConvertTo-Json
