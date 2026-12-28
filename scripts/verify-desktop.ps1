#Requires -Version 7.4
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Directory,[switch]$IncludeNodes)
$ErrorActionPreference='Stop'
$root=Split-Path -Parent $PSScriptRoot
$Directory=(Resolve-Path -LiteralPath $Directory).Path
. "$PSScriptRoot/ci/trust.ps1"
$metadata=if (Test-Path -LiteralPath "$Directory/locker-desktop-v2.json") {'locker-desktop-v2.json'} else {'locker-desktop-release.json'}
$envelope=Get-Content -LiteralPath "$Directory/$metadata" -Raw | ConvertFrom-Json
$payload=[Convert]::FromBase64String($envelope.payload)
$release=[Text.Encoding]::UTF8.GetString($payload)|ConvertFrom-Json -AsHashtable
$pin=Get-LockerDesktopTrust $release.version
if ($metadata -cne $pin.Manifest) {
    if ($release.version -cne $pin.Bridge -or
        (Get-FileHash "$Directory/$metadata").Hash -ne (Get-FileHash "$Directory/locker-desktop-release.json").Hash) {
        throw 'Unexpected manifest or bridge alias mismatch'
    }
}
$public=$pin.Public
$rsa=[Security.Cryptography.RSA]::Create()
try {
    $length=0
    $rsa.ImportRSAPublicKey($public,[ref]$length)
    $alg=[Security.Cryptography.HashAlgorithmName]::SHA256
    $pss=[Security.Cryptography.RSASignaturePadding]::Pss
    if (!$rsa.VerifyData($payload,[Convert]::FromBase64String($envelope.signature),$alg,$pss)) { throw 'Invalid Desktop release signature' }
    if ($release.product -cne 'locker-desktop-v1' -or $release.version -notmatch '^\d+\.\d+\.\d+$' -or
        $release.expires -le [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()) {throw 'Invalid Desktop release'}
    # Before native Mac packages, the manifest held five installers plus optional nodes.
    $native=[version]$release.version -gt [version]'0.2.16'
    # Releases through 0.2.22 have no Linux packages. A release has all four or
    # none of them, and the publisher refuses a new one that has none.
    $packages=@($release.files.Keys | Where-Object {$_ -cmatch '^locker-desktop-linux-(x86_64|aarch64)\.(deb|rpm)$'})
    if ($packages.Count -notin 0,4 -or ($packages.Count -and !$native)) {throw 'Unexpected Linux packages'}
    $count=$(if ($native) {7} else {5})+$packages.Count
    $bound=$release.files.Count -eq ($count+2)
    if (!$bound -and ($release.files.Count -ne 5 -or [version]$release.version -gt [version]'0.2.9')) {throw 'Unexpected release file count'}
    $sums=Get-Content -LiteralPath "$Directory\SHA256SUMS-desktop"
    if ($sums.Count -ne $count) {throw 'Unexpected Desktop checksum list'}
    foreach ($name in $release.files.Keys) {
        if ($bound -and $name -cin @("locker-node-$($release.version)-linux-x86_64.tgz","locker-node-$($release.version)-linux-aarch64.tgz")) {continue}
        if ($name -cnotmatch '^locker-desktop-(windows-x86_64\.exe|(linux|macos)-(x86_64|aarch64)\.run)$' -and
            !($native -and $name -cmatch '^locker-desktop-macos-(x86_64|aarch64)\.pkg$') -and
            $name -cnotin $packages) {throw 'Unexpected installer name'}
        $data=[IO.File]::ReadAllBytes("$Directory\$name")
        $info=$release.files[$name]
        $hash=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($data)).ToLowerInvariant()
        if ($data.Length -ne $info.size -or $hash -cne $info.sha256 -or "$hash  $name" -cnotin $sums -or
            !$rsa.VerifyData($data,[IO.File]::ReadAllBytes("$Directory\$name.sig"),$alg,$pss)) {throw "Invalid installer signature or content for $name"}
    }
    if (@($release.files.Keys | Where-Object {$_ -clike 'locker-desktop-*'}).Count -ne $count) {throw 'Missing Desktop installer'}
    Write-Host "Verified all $count Locker Desktop $($release.version) installers and update metadata."
    if ($IncludeNodes) {
        foreach ($arch in 'x86_64','aarch64') {
            $file="$Directory\locker-node-$($release.version)-linux-$arch.tgz"
            $info=$release.files[[IO.Path]::GetFileName($file)]
            if ($bound -and (!$info -or $info.size -ne (Get-Item -LiteralPath $file).Length -or $info.sha256 -ne (Get-FileHash -LiteralPath $file).Hash)) {throw 'Signed node digest mismatch'}
            if (!$rsa.VerifyData([IO.File]::ReadAllBytes($file),[IO.File]::ReadAllBytes("$file.sig"),$alg,$pss)) {
                throw "Invalid Linux node archive signature for $arch"
            }
        }
        Write-Host "Verified both matching Linux node archive signatures."
    }
} finally { $rsa.Dispose() }
