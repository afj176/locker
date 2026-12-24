#Requires -Version 7.2
# Sends one parcel and restarts the running Mailroom demo, keeping its named volume.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$locker = Join-Path $root 'target\release\locker.exe'
$project = Join-Path $root 'examples\counter\locker.toml'
$baseUri = 'http://127.0.0.1:8080'

function Get-MailroomHealth {
    foreach ($attempt in 1..30) {
        try {
            $health = Invoke-RestMethod -Uri "$baseUri/health" -NoProxy -TimeoutSec 2
            if ($health.redis -eq 'pong' -and $health.hostname -eq 'web') { return }
        } catch {
            # The WSL localhost relay may still be picking up the new listener.
        }
        Start-Sleep -Milliseconds 150
    }
    throw 'Windows could not reach the Mailroom and Redis.'
}

$status = & $locker ps -p counter
if ($LASTEXITCODE -ne 0 -or !($status -match '^web\s+.*127\.0\.0\.1:8080->8000') -or !($status -match '^redis\s+')) {
    throw 'Start examples/counter/locker.toml first.'
}
Get-MailroomHealth
$before = (Invoke-RestMethod -Uri "$baseUri/api/count" -NoProxy -TimeoutSec 4).count
$written = (Invoke-RestMethod -Uri "$baseUri/api/increment" -NoProxy -TimeoutSec 4 -Method Post -Headers @{'X-Locker'='delivery'}).count
if ($written -ne ($before + 1)) { throw "Unexpected increment from $before to $written" }
Write-Host "Redis incremented from $before to $written."
& $locker down -p counter
if ($LASTEXITCODE -ne 0) { throw 'Shutdown failed.' }
try {
    wsl.exe -d Locker --user locker --cd / --exec /bin/sh -ec 'cd /sys/fs/cgroup/locker-wsl-v1; test ! -d counter.web; test ! -d counter.redis'
    if ($LASTEXITCODE -ne 0) { throw 'Service cgroups survived shutdown.' }
    $reachable = $true
    try {
        $null = Invoke-RestMethod -Uri "$baseUri/health" -NoProxy -TimeoutSec 2
    } catch { $reachable = $false }
    if ($reachable) { throw 'The web server is still accepting requests.' }
    Write-Host 'Shutdown released the service cgroups and stopped HTTP.'
} finally {
    & $locker up -f $project --pull never
    if ($LASTEXITCODE -ne 0) { throw 'Offline restart failed.' }
}
Get-MailroomHealth
$restored = (Invoke-RestMethod -Uri "$baseUri/api/count" -NoProxy -TimeoutSec 4).count
if ($restored -ne $written) { throw "Expected $written parcels after restart, got $restored." }
Write-Host "Redis restored $restored parcels after an offline restart."
& $locker ps -p counter
if ($LASTEXITCODE -ne 0) { throw 'Could not inspect the restarted project.' }
