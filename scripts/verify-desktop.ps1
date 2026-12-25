#Requires -Version 7.4
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Directory,[switch]$IncludeNodes)
$ErrorActionPreference='Stop'
$root=Split-Path -Parent $PSScriptRoot
$Directory=(Resolve-Path -LiteralPath $Directory).Path
$public=[IO.File]::ReadAllBytes("$root\packaging\release-public.der")
$rsa=[Security.Cryptography.RSA]::Create()
try {
    $length=0
    $rsa.ImportRSAPublicKey($public,[ref]$length)
    $alg=[Security.Cryptography.HashAlgorithmName]::SHA256
    $pss=[Security.Cryptography.RSASignaturePadding]::Pss
    $envelope=Get-Content -LiteralPath "$Directory\locker-desktop-release.json" -Raw | ConvertFrom-Json
    $payload=[Convert]::FromBase64String($envelope.payload)
    if (!$rsa.VerifyData($payload,[Convert]::FromBase64String($envelope.signature),$alg,$pss)) { throw 'Invalid Desktop release signature' }
    $release=[Text.Encoding]::UTF8.GetString($payload)|ConvertFrom-Json -AsHashtable
    if ($release.product -cne 'locker-desktop-v1' -or $release.version -notmatch '^\d+\.\d+\.\d+$' -or
        $release.expires -le [DateTimeOffset]::UtcNow.ToUnixTimeSeconds() -or $release.files.Count -ne 5) {throw 'Invalid Desktop release'}
    $sums=Get-Content -LiteralPath "$Directory\SHA256SUMS-desktop"
    if ($sums.Count -ne 5) {throw 'Unexpected Desktop checksum list'}
    foreach ($name in $release.files.Keys) {
        if ($name -cnotmatch '^locker-desktop-(windows-x86_64\.exe|(linux|macos)-(x86_64|aarch64)\.run)$') {throw 'Unexpected installer name'}
        $data=[IO.File]::ReadAllBytes("$Directory\$name")
        $info=$release.files[$name]
        $hash=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($data)).ToLowerInvariant()
        if ($data.Length -ne $info.size -or $hash -cne $info.sha256 -or "$hash  $name" -cnotin $sums -or
            !$rsa.VerifyData($data,[IO.File]::ReadAllBytes("$Directory\$name.sig"),$alg,$pss)) {throw "Invalid installer signature or content for $name"}
    }
    Write-Host "Verified all five Locker Desktop $($release.version) installers and update metadata."
    if ($IncludeNodes) {
        foreach ($arch in 'x86_64','aarch64') {
            $file="$Directory\locker-node-$($release.version)-linux-$arch.tgz"
            if (!$rsa.VerifyData([IO.File]::ReadAllBytes($file),[IO.File]::ReadAllBytes("$file.sig"),$alg,$pss)) {
                throw "Invalid Linux node archive signature for $arch"
            }
        }
        Write-Host "Verified both matching Linux node archive signatures."
    }
} finally { $rsa.Dispose() }
