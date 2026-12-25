#Requires -Version 7.4
# Check the trusted chain and RFC3161 countersignature on every delivered PE.
[CmdletBinding()]
param([Parameter(Mandatory)][string[]]$Files)
$ErrorActionPreference='Stop'
$tool = (Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin\*\x64\signtool.exe' |
    Sort-Object FullName | Select-Object -Last 1).FullName
if (!$tool -or !$Files.Count) {throw 'Expected Windows SDK SignTool and input files'}
$issuer = $null
foreach ($f in $Files) {
    $s = Get-AuthenticodeSignature -LiteralPath $f
    if ($s.Status -ne 'Valid' -or $s.SignatureType -ne 'Authenticode' -or !$s.TimeStamperCertificate) {
        throw "Expected trusted, timestamped Authenticode signature for $f"
    }
    if ($issuer -and $s.SignerCertificate.Subject -cne $issuer) {throw 'Inconsistent Windows publisher'}
    $issuer = $s.SignerCertificate.Subject
    & $tool verify /pa /all /tw /q $f
    if ($LASTEXITCODE) {throw "Windows signature check failed for $f"}
    Write-Host "Verified trusted signer and timestamp for $(Split-Path -Leaf $f)"
}
