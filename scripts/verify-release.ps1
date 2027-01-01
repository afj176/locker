#Requires -Version 7.4
# Independent offline check from a trusted checkout. Download the release assets
# into one directory, or pass the directory produced by sign-release.ps1.
# This is the manifest of the standalone CLI's own channel. Only the standalone
# CLI 0.2.2 reads it: every later version follows the Desktop manifest, also the
# version a last manifest here would install. -AllowExpired is for the publisher,
# which carries the file forward as it is: an expired one is still the file its
# key signed.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Directory,[switch]$ManifestOnly,[switch]$AllowExpired)
$ErrorActionPreference='Stop'
$root = Split-Path -Parent $PSScriptRoot
$pub = [IO.File]::ReadAllBytes("$root/packaging/release-public.der")
$rsa=[Security.Cryptography.RSA]::Create()
try {
    $length=0
    $rsa.ImportRSAPublicKey($pub,[ref]$length)
    $envelope=Get-Content -LiteralPath "$Directory\locker-release.json" -Raw | ConvertFrom-Json
    $payload=[Convert]::FromBase64String($envelope.payload)
    $signature=[Convert]::FromBase64String($envelope.signature)
    if (!$rsa.VerifyData($payload,$signature,[Security.Cryptography.HashAlgorithmName]::SHA256,[Security.Cryptography.RSASignaturePadding]::Pss)) {
        throw 'Bad Locker release signature'
    }
    $manifest=[Text.Encoding]::UTF8.GetString($payload) | ConvertFrom-Json -AsHashtable
    if ($manifest.product -ne 'locker-stable-v1' -or $manifest.version -notmatch '^\d+\.\d+\.\d+$' -or
        $manifest.expires -isnot [long]) { throw 'Invalid release' }
    $expired=$manifest.expires -le [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    if ($expired) {
        $ended=[DateTimeOffset]::FromUnixTimeSeconds($manifest.expires).ToString('yyyy-MM-dd')
        if (!$AllowExpired) { throw "Expired release: the standalone CLI manifest for $($manifest.version) ended on $ended" }
        Write-Warning "The standalone CLI manifest for $($manifest.version) expired on $ended. The standalone CLI 0.2.2 refuses it and stays as it is."
    }
    if ($manifest.files.Count -ne 11) { throw 'Expected five installers, five bootstrap executables and SHA256SUMS' }
    if ($ManifestOnly) {
        Write-Host "Verified the signature$(if (!$expired) {' and expiry'}) of the standalone CLI manifest for $($manifest.version)."
        return
    }
    foreach ($name in $manifest.files.Keys) {
        if ($name -notmatch '^(locker-[a-z0-9_.-]+|SHA256SUMS)$') {throw 'Invalid release filename'}
        $info=$manifest.files[$name]
        $file=Get-Item -LiteralPath "$Directory\$name"
        if ($file.Length -ne $info.size -or (Get-FileHash -LiteralPath $file.FullName).Hash -ne $info.sha256) {
            throw "Release file mismatch for $name"
        }
    }
    Write-Host "Verified Locker $($manifest.version) signature and $($manifest.files.Count) files."
} finally {
    $rsa.Dispose()
}
