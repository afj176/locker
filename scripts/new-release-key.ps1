#Requires -Version 7.4
# One-time setup on the signing workstation. Only the public key leaves CNG.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$public = Join-Path (Split-Path -Parent $PSScriptRoot) 'packaging\release-public.der'
$name = 'Locker-release-v1'
if (![Security.Cryptography.CngKey]::Exists($name)) {
    if (Test-Path -LiteralPath $public) { throw 'The trusted public key already exists. Use the original signing account.' }
    $params = [Security.Cryptography.CngKeyCreationParameters]::new()
    $params.KeyUsage = [Security.Cryptography.CngKeyUsages]::Signing
    $params.ExportPolicy = [Security.Cryptography.CngExportPolicies]::None
    $size = [Security.Cryptography.CngProperty]::new('Length', [BitConverter]::GetBytes([int]3072), 0)
    $params.Parameters.Add($size)
    $key = [Security.Cryptography.CngKey]::Create([Security.Cryptography.CngAlgorithm]::Rsa, $name, $params)
} else {
    $key = [Security.Cryptography.CngKey]::Open($name)
}
$rsa = [Security.Cryptography.RSACng]::new($key)
try {
    $bytes = $rsa.ExportRSAPublicKey()
    if (Test-Path -LiteralPath $public) {
        if (![Linq.Enumerable]::SequenceEqual([IO.File]::ReadAllBytes($public),$bytes)) { throw 'Signing key mismatch' }
    } else {
        $stream = [IO.File]::Open($public,'CreateNew')
        try { $stream.Write($bytes) } finally { $stream.Dispose() }
    }
    Get-FileHash -LiteralPath $public
} finally {
    $rsa.Dispose()
    $key.Dispose()
}
