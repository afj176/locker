#Requires -Version 7.2
# Warm, sequential round trips through the published web port to Redis.
[CmdletBinding()]
param([ValidateRange(1, 10000)][int]$Runs = 100)
$ErrorActionPreference = 'Stop'
$handler = [Net.Http.HttpClientHandler]::new()
$handler.UseProxy = $false
$client = [Net.Http.HttpClient]::new($handler)
$client.Timeout = [TimeSpan]::FromSeconds(5)
$url = 'http://127.0.0.1:8080/health'
try {
    $baseline = $client.GetStringAsync($url).GetAwaiter().GetResult()
    $health = $baseline | ConvertFrom-Json
    if ($health.hostname -ne 'web' -or $health.redis -ne 'pong') { throw 'Unexpected Mailroom health response.' }
    $samples = foreach ($request in 1..$Runs) {
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $answer = $client.GetStringAsync($url).GetAwaiter().GetResult()
        $clock.Stop()
        if ($answer -ne $baseline) { throw "Unexpected response to request $request." }
        $clock.Elapsed.TotalMilliseconds
    }
    $ordered = @($samples | Sort-Object)
    [pscustomobject]@{
        Endpoint = $url
        Requests = $Runs
        MedianMs = [Math]::Round(($ordered[[Math]::Floor(($Runs-1)/2)] + $ordered[[Math]::Floor($Runs/2)]) / 2, 2)
        P95Ms = [Math]::Round($ordered[[Math]::Ceiling($Runs*0.95)-1], 2)
    }
} finally {
    $client.Dispose()
}
