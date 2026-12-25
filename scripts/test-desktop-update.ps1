#Requires -Version 7.4
# Run in a Windows test account with an older, managed Desktop installation
# already pointing to the local staged channel. Leave the upgraded window open.
[CmdletBinding()]
param([Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$root=Split-Path -Parent $PSScriptRoot
$channel="$root\target\desktop-channel"
$folder="$channel\download\v$Version"
& "$root\scripts\verify-desktop.ps1" -Directory $folder
$base="$env:LOCALAPPDATA\Locker\package"
$cli="$base\bin\locker.exe"
$app="$base\bin\locker-desktop.exe"
$shortcut="$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Locker Desktop.lnk"
$receipt="$base\distribution.json"
$installed=& $cli update --status --json | ConvertFrom-Json
if (!$installed.desktop -or !$installed.automatic -or [version]$installed.version -ge [version]$Version -or
    $installed.source.Replace('\\?\','') -ne $channel -or (Test-Path Env:LOCKER_NO_UPDATE)) {
    throw 'Use an older Desktop test installation with automatic updates on the staged channel'
}
$name="deskqa$([guid]::NewGuid().ToString('N').Substring(0,12))"
$dir=(New-Item -ItemType Directory -Path "$root\target\$name").FullName
$manifest="$dir\locker.toml"
$metadata='locker-desktop-release.json'
$previous="$channel\download\v$($installed.version)\$metadata"
if ((Get-FileHash "$channel\latest\download\$metadata").Hash -ne (Get-FileHash "$folder\$metadata").Hash) {
    throw 'The requested release does not match the local feed'
}
if (!(Test-Path -LiteralPath $previous)) { throw 'Missing previous signed manifest' }
if ((& $cli inspect -p $name | ConvertFrom-Json).active) { throw 'Project name collision' }
[IO.File]::WriteAllText($manifest,@'
[worker]
image = "alpine:3.22"
command = ["sh", "-c", "echo still-running; exec sleep 600"]
memory_mb = 64
'@)
$started=$false
try {
    & $cli update --check
    & $cli up -f $manifest
    $started=$true
    $original=(& $cli inspect -p $name | ConvertFrom-Json).instances[0].pid
    if (!$original) { throw 'Missing test worker PID' }
    # Make the next daily check due. Starting the window must perform the update.
    & $cli update --auto on
    $window=Start-Process -FilePath $app -WorkingDirectory "$base\bin" -PassThru
    $deadline=[DateTime]::UtcNow.AddSeconds(90)
    do {
        Start-Sleep -Milliseconds 300
        $status=Get-Content -Raw -LiteralPath $receipt | ConvertFrom-Json
        if ($status.result -like 'update failed:*') { throw $status.result }
        if ([DateTime]::UtcNow -gt $deadline) { throw 'Desktop update timeout' }
    } until ($status.version -eq $Version)
    if ($window.HasExited -or !$status.desktop -or $status.result -ne "updated to Locker $Version") {
        throw 'Expected a background update with the original window still open'
    }
    $after=(& $cli inspect -p $name --logs | ConvertFrom-Json).instances[0]
    if ($after.pid -ne $original -or $after.state -ne 'running' -or $after.log -notmatch 'still-running') {
        throw 'The test worker changed during upgrade'
    }
    if ((Get-Item -LiteralPath $app).VersionInfo.ProductVersion -ne $Version -or
        (& $cli --version) -ne "locker $Version" -or
        (New-Object -ComObject WScript.Shell).CreateShortcut($shortcut).TargetPath -ne $app) {
        throw 'Installed app, shortcut or CLI mismatch'
    }
    & $cli run --builtin echo upgraded-runtime-ok
    $probe=New-Item -ItemType Directory -Path "$dir\latest\download" -Force
    Copy-Item -LiteralPath $previous -Destination $probe.FullName
    $PSNativeCommandUseErrorActionPreference=$false
    $result=& $cli update --check --from $dir 2>&1
    if (!$LASTEXITCODE -or "$result" -notmatch 'refusing rollback') { throw 'Rollback check failed' }
    Write-Host "Desktop $($installed.version) to $Version passed. Worker PID $original survived. Rollback rejected."
} finally {
    $PSNativeCommandUseErrorActionPreference=$true
    if ($started) { & $cli down -p $name }
    Remove-Item -LiteralPath $manifest
    if (Test-Path -LiteralPath "$dir\latest\download\$metadata") {
        Remove-Item -LiteralPath "$dir\latest\download\$metadata"
    }
}
