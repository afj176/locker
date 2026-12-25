#Requires -Version 7.4
# One-time operator task. Read only public data from the specific Azure key version.
[CmdletBinding()]
param([Parameter(Mandatory)][ValidatePattern('^https://[a-z0-9-]+\.vault\.azure\.net/keys/[a-zA-Z0-9-]+/[a-f0-9]{32}$')][string]$KeyId,
      [Parameter(Mandatory)][ValidatePattern('^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$')][string]$Bridge,
      [ValidatePattern('^[0-9a-fA-F]{64}$')][string]$ApprovedFingerprint,
      [string]$AzureCli='az')
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$base=Join-Path $PSScriptRoot '../../packaging'
$policy=Join-Path $base 'desktop-trust.json'
if ((Get-Content $policy -Raw).Trim() -cne 'null') {throw 'A trust policy already exists. Refusing to replace it.'}
$old=[IO.File]::ReadAllBytes((Join-Path $base 'release-public.der'))
if ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($old)) -cne 'E7674201694E6922B4C10B2E3FEDF5D479CE97AEAA79B5AD3F2912B8E69240D8') {
    throw 'Original Locker key changed'
}
$tag=gh api repos/afj176/locker/releases/latest --jq .tag_name
if ($tag -cnotmatch '^v\d+\.\d+\.\d+$' -or [version]$Bridge -le [version]$tag.Substring(1)) {throw 'Expected a future bridge version'}
$dir=New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString('N')))
$rsa=[Security.Cryptography.RSA]::Create()
try {
    $file=Join-Path $dir.FullName 'public.pem'
    & $AzureCli keyvault key download --id $KeyId --encoding PEM --file $file
    $rsa.ImportFromPem([IO.File]::ReadAllText($file))
    $der=$rsa.ExportRSAPublicKey()
    if ($rsa.KeySize -ne 3072 -or [Linq.Enumerable]::SequenceEqual($der,$old)) {throw 'Use a distinct RSA-3072 key'}
    $hash=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($der))
    Write-Host "New PKCS#1 public key SHA256 $hash"
    if (!$ApprovedFingerprint) {Write-Host 'Preview only. Compare the fingerprint from a second trusted export.';return}
    if ($ApprovedFingerprint -ne $hash) {throw 'Public key fingerprint mismatch'}
    $record=[ordered]@{bridge=$Bridge;public_der=[Convert]::ToBase64String($der)}
    [IO.File]::WriteAllText($policy,($record|ConvertTo-Json -Compress)+[char]10)
    Write-Host 'Review and commit only packaging/desktop-trust.json before building the transition.'
} finally {
    $rsa.Dispose()
    if (Test-Path -LiteralPath $file) {Remove-Item -LiteralPath $file}
    [IO.Directory]::Delete($dir.FullName)
}
