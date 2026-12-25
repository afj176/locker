#Requires -Version 7.4
# Never accept caller-selected files, version, expiration or data to sign.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$KeyId)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
. "$PSScriptRoot/trust.ps1"
. "$PSScriptRoot/vault.ps1"
$bridge=[version](Get-LockerDesktopTrust '0.0.0').Bridge
if (!$bridge) {throw 'Missing bridge policy'}
$version="$($bridge.Major).$($bridge.Minor).$($bridge.Build+1)"
$old=Get-LockerDesktopTrust $bridge.ToString()
$new=Get-LockerDesktopTrust $version
if ($old.Cloud -or !$new.Cloud -or $old.Manifest -cne 'locker-desktop-release.json' -or
    $new.Manifest -cne 'locker-desktop-v2.json') {throw 'Wrong trust boundary'}

$cloud=[Security.Cryptography.RSA]::Create()
$legacy=[Security.Cryptography.RSA]::Create()
function Test-LockerCloudProof([byte[]]$Data) {
    $proof=Get-LockerVaultSignature $KeyId $Data
    $pss=[Security.Cryptography.RSASignaturePadding]::Pss
    $changed=$Data.Clone()
    $changed[0]=$changed[0] -bxor 1
    if (!$cloud.VerifyData($Data,$proof,'SHA256',$pss) -or
        $legacy.VerifyData($Data,$proof,'SHA256',$pss) -or
        $cloud.VerifyData($changed,$proof,'SHA256',$pss)) {throw 'Cloud proof or trust boundary failed'}
    return ,$proof
}
try {
    $read=0
    $cloud.ImportRSAPublicKey($new.Public,[ref]$read)
    $legacy.ImportRSAPublicKey($old.Public,[ref]$read)
    # The update is expired even if someone obtains the runner's temporary files.
    $manifest=[ordered]@{product='locker-desktop-v1';version=$version;expires=1;files=[ordered]@{}}
    $nonce=[guid]::NewGuid()
    foreach ($name in 'locker-desktop-windows-x86_64.exe','locker-desktop-linux-x86_64.run',
        'locker-desktop-linux-aarch64.run','locker-desktop-macos-x86_64.run','locker-desktop-macos-aarch64.run',
        "locker-node-$version-linux-x86_64.tgz","locker-node-$version-linux-aarch64.tgz") {
        $data=[Text.Encoding]::UTF8.GetBytes("Inert Locker test $nonce $name")
        $null=Test-LockerCloudProof $data
        $hash=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($data)).ToLowerInvariant()
        $manifest.files[$name]=[ordered]@{size=$data.Length;sha256=$hash}
    }
    $payload=[Text.Encoding]::UTF8.GetBytes(($manifest|ConvertTo-Json -Compress -Depth 6))
    $sig=Test-LockerCloudProof $payload
    $envelope=@{payload=[Convert]::ToBase64String($payload);signature=[Convert]::ToBase64String($sig)}
    $testDir=[IO.Directory]::CreateTempSubdirectory('locker-expired-')
    $file=Join-Path $testDir.FullName $new.Manifest
    try {
        $envelope | ConvertTo-Json -Compress | Set-Content -LiteralPath $file
        try {
            & "$PSScriptRoot/../verify-desktop.ps1" -Directory $testDir.FullName -IncludeNodes
            throw 'Expired metadata accepted'
        } catch {
            if ($_.Exception.Message -cne 'Invalid Desktop release') {throw}
        }
    } finally {
        [IO.File]::Delete($file)
        $testDir.Delete()
    }
    Write-Host "Verified eight Key Vault signatures for $bridge -> $version. Rejected changed data, legacy key and expired metadata."
} finally {
    $cloud.Dispose()
    $legacy.Dispose()
}
