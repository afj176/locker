#Requires -Version 7.4
# Adds the signed Locker Remote app to a published release, for phones that
# install it without Google Play. It adds one file and replaces none.
# -WhatIf runs every check and leaves the release alone.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string] $Version,
    [Parameter(Mandatory)][string] $Apk
)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$repo='afj176/locker'
$name='locker-remote-android.apk'
# Android updates an installed app only from a file with the same signer, so every
# release must carry this one: the SHA-256 of the upload key's certificate.
$signer='cb9cdf8c68e5d33143aa485dd46aaac1a73e3f4eda731792a8d79c0b4ac8ea51'

$sdk=$env:ANDROID_HOME ? $env:ANDROID_HOME : "$env:LOCALAPPDATA/Android/Sdk"
$tools=Get-ChildItem "$sdk/build-tools" -Directory -ErrorAction SilentlyContinue | Sort-Object {[version]$_.Name} | Select-Object -Last 1
if (!$tools) {throw 'Install the Android build tools, or set ANDROID_HOME'}
$signers=@(& (Join-Path $tools.FullName ($IsWindows ? 'apksigner.bat' : 'apksigner')) verify --print-certs $Apk |
    Select-String 'certificate SHA-256 digest: ([0-9a-f]{64})')
if ($signers.Count -ne 1 -or $signers[0].Matches[0].Groups[1].Value -cne $signer) {throw 'The app is not signed with the upload key alone'}
$badge=(& (Join-Path $tools.FullName 'aapt2') dump badging $Apk | Select-Object -First 1)
if ($badge -cnotmatch "^package: name='wiki\.locker\.remote' versionCode='\d+' versionName='$([regex]::Escape($Version))'") {
    throw "Expected Locker Remote $Version, found: $badge"
}

$release=gh api "repos/$repo/releases/tags/v$Version" | ConvertFrom-Json
if ($release.draft -or $release.prerelease) {throw "v$Version is not a published release"}
if ($release.assets | Where-Object name -CEQ $name) {throw "v$Version already has $name"}
$file=Join-Path ([IO.Path]::GetTempPath()) $name
Copy-Item -LiteralPath $Apk -Destination $file -Force -WhatIf:$false
if ($PSCmdlet.ShouldProcess("v$Version", "Add $name")) {
    gh release upload "v$Version" $file --repo $repo
    $asset=@((gh api "repos/$repo/releases/tags/v$Version" | ConvertFrom-Json).assets | Where-Object name -CEQ $name)
    if ($asset.Count -ne 1 -or $asset[0].state -ne 'uploaded' -or $asset[0].size -ne (Get-Item -LiteralPath $file).Length -or
        $asset[0].digest -ne "sha256:$((Get-FileHash -LiteralPath $file).Hash)") {throw "GitHub holds a different $name"}
}
"Locker Remote $Version, $([math]::Round((Get-Item -LiteralPath $file).Length / 1MB, 1)) MB, signed by $signer"
