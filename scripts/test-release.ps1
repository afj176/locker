#Requires -Version 7.4
# Use on a clean Windows test account with WSL2, no installed package, and
# two signed versions in target/channel. Never removes or reimports the guest.
# 0.2.2 was the last version to update from this channel. A later -New is the
# one last version signed for it: once installed it follows the Desktop releases,
# so in place of the rollback check the test asks github.com for those.
[CmdletBinding()]
param([string]$Old='0.2.0',[string]$New='0.2.2')
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$root=Split-Path -Parent $PSScriptRoot
$base="$env:LOCALAPPDATA\Locker\package"
$cli="$base\bin\locker.exe"
if ((Test-Path -LiteralPath $cli) -or (Test-Path -LiteralPath "$base\guest")) {throw 'Use a clean, disposable installation.'}
$channel="$root\target\release-test-$PID"
$latest="$channel\latest\download\locker-release.json"
$name='locker-windows-x86_64.exe'
foreach ($ver in $Old,$New) {
    $dir="$channel\download\v$ver"
    New-Item -ItemType Directory -Path $dir -Force | Out-Null
    foreach ($file in $name,'locker-release.json') {
        Copy-Item -LiteralPath "$root\target\channel\download\v$ver\$file" -Destination $dir
    }
}
New-Item -ItemType Directory -Path "$channel\latest\download" -Force | Out-Null
$boot="$root\target\channel\download\v$Old\locker-bootstrap-windows-x86_64.exe"
function Set-LockerFeed([string]$ver) {
    Copy-Item -LiteralPath "$channel\download\v$ver\locker-release.json" -Destination $latest -Force
}
function Get-LockerMarker {
    $result = Invoke-RestMethod 'http://127.0.0.1:18092/' -TimeoutSec 5
    if ($result -notmatch '^[a-f0-9]{64}') { throw 'Missing volume data' }
    $result.Trim()
}
function Assert-LockerFailure([string[]]$options,[string]$message) {
    $PSNativeCommandUseErrorActionPreference=$false
    $output= & $cli @options 2>&1
    if (!$LASTEXITCODE -or "$output" -notmatch $message) {throw "Expected failure containing $message. Received $output"}
    Write-Host "Rejected $message"
}
Set-LockerFeed $Old
$file="$root\packaging\preserve\locker.toml"
& $boot install --from $channel --no-path $file
$marker=Get-LockerMarker
$processLine=(& $cli ps -p preserve | Select-String '^web\s+(\d+)').Matches[0].Groups[1].Value
Set-LockerFeed $New
$bad=Get-Content -LiteralPath $latest -Raw | ConvertFrom-Json
$bad.signature='AAAA'
$bad | ConvertTo-Json | Set-Content -LiteralPath $latest
Assert-LockerFailure @('update') 'signature'
Set-LockerFeed $New
$path="$channel\download\v$New\$name"
[IO.File]::AppendAllText($path,'tamper')
Assert-LockerFailure @('update') 'signed limit'
Copy-Item -LiteralPath "$root\target\channel\download\v$New\$name" -Destination $path -Force
& $cli update --auto off
& $cli update --check
if ((& $cli --version) -ne "locker $Old") { throw 'Check changed the installation' }
& $cli update --auto on
& $cli ps -p preserve
$deadline=[datetime]::UtcNow.AddSeconds(90)
do {
    Start-Sleep -Milliseconds 300
    if ([datetime]::UtcNow -gt $deadline) {throw "Background update failed. $(Get-Content "$base\distribution.json" -Raw)"}
    $receipt=Get-Content "$base\distribution.json" -Raw | ConvertFrom-Json
} until ($receipt.version -eq $New)
if ((& $cli --version) -ne "locker $New") {throw 'Wrong installed version'}
if (!(& $cli ps -p preserve | Select-String "^web\s+$processLine\s")) {throw 'Update restarted the worker'}
if ([version]$New -le [version]'0.2.2') {
    Set-LockerFeed $Old
    Assert-LockerFailure @('update') 'rollback'
    Set-LockerFeed $New
} else {
    $seen="$(& $cli update --check --from https://github.com/afj176/locker/releases)"
    if ($seen -notmatch '^Locker \d+\.\d+\.\d+ (is current|available )') {throw "Locker $New does not follow the Desktop releases. Received $seen"}
    if ((& $cli --version) -ne "locker $New") {throw 'Check changed the installation'}
    Write-Host "Follows the Desktop releases: $seen"
}
& $cli uninstall
if ((Test-Path -LiteralPath $cli) -or (Test-Path -LiteralPath "$base\distribution.json")) {throw 'Installation was not removed'}
if ((Get-LockerMarker) -ne $marker) {throw 'Uninstall broke the running workload'}
& $boot install --from $channel --no-path --install-only
if (!(& $cli ps -p preserve | Select-String "^web\s+$processLine\s")) {throw 'Reinstall restarted the worker'}
& $cli down -p preserve
& $cli up --pull never -f $file
if ((Get-LockerMarker) -ne $marker) {throw 'Volume data changed after restart'}
& $cli down -p preserve
& $cli uninstall
$last=if ([version]$New -le [version]'0.2.2') {'rollback protection'} else {'the move to the Desktop releases'}
Write-Host "Signed install, tamper checks, automatic upgrade, $last, live uninstall and volume round trip passed."
