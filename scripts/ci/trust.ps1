# Only trust the public keys in the reviewed checkout. Never read pins from an artifact.
function Get-LockerDesktopTrust([string] $Version) {
    $dir = Join-Path $PSScriptRoot '../../packaging'
    $original = [IO.File]::ReadAllBytes((Join-Path $dir 'release-public.der'))
    $policy = Get-Content -Raw -LiteralPath (Join-Path $dir 'desktop-trust.json') | ConvertFrom-Json
    $stable = '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$'
    if ($Version -cnotmatch $stable) {throw 'Invalid release version'}
    $public = $original
    $cloud = $false
    if ($null -ne $policy) {
        if ($policy.bridge -cnotmatch $stable -or $policy.PSObject.Properties.Name.Count -ne 2) {throw 'Invalid Desktop bridge policy'}
        $der = [Convert]::FromBase64String($policy.public_der)
        $rsa = [Security.Cryptography.RSA]::Create()
        try {
            $length=0
            $rsa.ImportRSAPublicKey($der,[ref]$length)
            if ($length -ne $der.Length -or $rsa.KeySize -ne 3072 -or
                [Linq.Enumerable]::SequenceEqual($original,$der) -or
                ![Linq.Enumerable]::SequenceEqual($der,$rsa.ExportRSAPublicKey())) {throw 'Invalid cloud signing pin'}
        } finally { $rsa.Dispose() }
        $cloud = [version]$Version -gt [version]$policy.bridge
        if ($cloud) { $public = $der }
    }
    $manifest = if ($cloud) {'locker-desktop-v2.json'} else {'locker-desktop-release.json'}
    return [pscustomobject]@{Public=$public;Cloud=$cloud;Bridge=$policy.bridge;Manifest=$manifest}
}

function Assert-LockerBridge([string]$File,[string]$Bridge) {
    $pin = Get-LockerDesktopTrust $Bridge
    if ($pin.Bridge -cne $Bridge) { throw 'Bridge version is not pinned' }
    $rsa = [Security.Cryptography.RSA]::Create()
    try {
        $length=0
        $rsa.ImportRSAPublicKey($pin.Public,[ref]$length)
        $envelope=Get-Content -LiteralPath $File -Raw|ConvertFrom-Json
        $data=[Convert]::FromBase64String($envelope.payload)
        if (!$rsa.VerifyData($data,[Convert]::FromBase64String($envelope.signature),'SHA256',[Security.Cryptography.RSASignaturePadding]::Pss)) {throw 'Invalid bridge signature'}
        $payload=[Text.Encoding]::UTF8.GetString($data)|ConvertFrom-Json -AsHashtable
        if ($payload.product -cne 'locker-desktop-v1' -or $payload.version -cne $Bridge -or $payload.files.Count -ne 7 -or
            $payload.expires -le [DateTimeOffset]::UtcNow.AddDays(14).ToUnixTimeSeconds()) {throw 'Wrong bridge or less than two weeks remain to renew it'}
    } finally { $rsa.Dispose() }
}
