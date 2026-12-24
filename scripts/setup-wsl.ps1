#Requires -Version 7.2
# One-time import. Never modifies or unregisters an existing distribution.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$destination = Join-Path $env:LOCALAPPDATA 'Locker\WSL'
$work = Join-Path $root 'target\wsl'
$release = 'alpine-minirootfs-3.25.1-x86_64.tar.gz'
$hash = 'b1382140c8e6c1b83d2aa7a1e2f1ea96d049110e9e75f79ea64af63ec0fa5a53'
$archive = Join-Path $work $release

$names = wsl.exe --list --quiet
if ($LASTEXITCODE -ne 0) { throw "Could not list WSL distributions." }
$names = $names | ForEach-Object { $_.Replace([string][char]0, '').Trim() }
if ($names -contains 'Locker' -or (Test-Path -LiteralPath $destination)) {
    throw "Locker or its install directory already exists. Use scripts/deploy.ps1 to update the runtime."
}
New-Item -ItemType Directory -Path $work -Force | Out-Null
if (!(Test-Path -LiteralPath $archive)) {
    Invoke-WebRequest -Uri "https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/$release" -OutFile $archive
}
if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $hash) {
    throw "Checksum mismatch for $archive"
}
Write-Host "Verified $release"
New-Item -ItemType Directory -Path $destination | Out-Null
wsl.exe --import Locker $destination $archive --version 2
if ($LASTEXITCODE -ne 0) { throw 'WSL import failed.' }

$bootstrap = (Get-Content -LiteralPath (Join-Path $PSScriptRoot 'bootstrap.sh') -Raw).Replace([string][char]13, '')
# End with a comment so PowerShell's final CRLF cannot add a stray CR command.
($bootstrap + [char]10 + '# end') | wsl.exe --distribution Locker --user root --cd / --exec /bin/sh -eu
if ($LASTEXITCODE -ne 0) { throw 'Bootstrap failed. Check the Locker distribution.' }
# Only restart the newly imported distribution to apply its private wsl.conf.
wsl.exe --terminate Locker
if ($LASTEXITCODE -ne 0) { throw 'Could not restart Locker.' }
wsl.exe --distribution Locker --cd / --exec /bin/sh -ec 'id; test "$(id -u)" = 1000; test ! -e /mnt/c/Windows; cat /etc/alpine-release; uname -r'
if ($LASTEXITCODE -ne 0) { throw 'Locker distribution verification failed.' }
Write-Host "Locker WSL2 installed in $destination. Run scripts/deploy.ps1 to install the runtime."
