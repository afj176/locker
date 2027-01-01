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

# Locker older than the bridge reads this manifest and no other, and only the
# workstation key can sign it. The publisher carries it forward as it is and
# cannot renew it, so its end date stops no release: holding one back would not
# help those installations. From that date they refuse the manifest and need the
# current installer. The two months before it are when a later one can be signed.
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
            $payload.expires -isnot [long] -or $payload.expires -le 0) {throw 'Wrong bridge'}
        $end=[DateTimeOffset]::FromUnixTimeSeconds($payload.expires)
        $date=$end.ToString('yyyy-MM-dd')
        $left=($end-[DateTimeOffset]::UtcNow).TotalDays
        if ($left -le 0) {
            Write-Warning "The bridge manifest ended on $date. Locker older than $Bridge refuses it and needs the current installer."
        } elseif ($left -le 60) {
            $text="The bridge manifest ends on $date. From then Locker older than $Bridge cannot update by itself and needs the current installer. Only the workstation key can sign one with a later date. Releases keep publishing either way."
            Write-Warning $text
            if ($env:GITHUB_ACTIONS -ceq 'true') {Write-Host "::warning title=The bridge manifest ends on $date::$text"}
        }
    } finally { $rsa.Dispose() }
}
