# A versioned Azure Key Vault key URI and an OIDC-authenticated Azure CLI.
function Get-LockerVaultSignature([string] $KeyId, [byte[]] $Data) {
    if ($KeyId -cnotmatch '^https://[a-z0-9-]+\.vault\.azure\.net/keys/[a-zA-Z0-9-]+/[a-f0-9]{32}$') {
        throw 'Expected a pinned Azure Key Vault key version'
    }
    $digest=[Security.Cryptography.SHA256]::HashData($Data)
    $body=@{alg='PS256';value=[Convert]::ToBase64String($digest).TrimEnd('=').Replace('+','-').Replace('/','_')}
    $token=az account get-access-token --resource https://vault.azure.net --query accessToken -o tsv
    if ($LASTEXITCODE -or !$token) {throw 'Azure sign-in required'}
    $headers=@{Authorization="Bearer $token"}
    $result=Invoke-RestMethod -Method Post -Uri "$KeyId/sign?api-version=2025-07-01" -ContentType application/json -Headers $headers -Body ($body | ConvertTo-Json -Compress) -MaximumRedirection 0
    if ($result.kid -cne $KeyId) {throw 'Wrong Key Vault signing key'}
    $encoded=$result.value.Replace('-','+').Replace('_','/')
    return ,([Convert]::FromBase64String($encoded.PadRight(4*[math]::Ceiling($encoded.Length/4),'=')))
}


# No caller-supplied bytes, build artifacts, signatures or tokens in output.
function Test-LockerVaultConnection([string] $KeyId) {
    $policy=Get-Content -Raw -LiteralPath "$PSScriptRoot/../../packaging/desktop-trust.json" | ConvertFrom-Json
    $der=[Convert]::FromBase64String($policy.public_der)
    $rsa=[Security.Cryptography.RSA]::Create()
    try {
        $size=0
        $rsa.ImportRSAPublicKey($der,[ref]$size)
        if ($rsa.KeySize -ne 3072 -or $size -ne $der.Length) {throw 'Invalid pinned update key'}
        $message=[Text.Encoding]::UTF8.GetBytes('Locker OIDC test only '+[guid]::NewGuid().ToString())
        $signature=Get-LockerVaultSignature $KeyId $message
        $pss=[Security.Cryptography.RSASignaturePadding]::Pss
        if (!$rsa.VerifyData($message,$signature,'SHA256',$pss)) {throw 'Unexpected signer for test challenge'}
        $message[0]=0
        if ($rsa.VerifyData($message,$signature,'SHA256',$pss)) {throw 'Accepted altered challenge'}
        Write-Host 'Verified one random challenge against the pinned public key and rejected modified data.'
    } finally { $rsa.Dispose() }
}
