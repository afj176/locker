#Requires -Version 7.4
# What the publisher accepts as the bridge manifest, and what it says near and
# past the manifest's end date. Offline: the keys are made here, and a copy of
# trust.ps1 reads them as its pins. No key store, network or secret.
$ErrorActionPreference='Stop'
$source=Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$work=Join-Path $source ('target/bridge-test-'+[guid]::NewGuid().ToString('N'))
$null=New-Item -ItemType Directory -Path "$work/scripts/ci","$work/packaging"
$legacy=[Security.Cryptography.RSA]::Create(3072)
$cloud=[Security.Cryptography.RSA]::Create(3072)
$actions=$env:GITHUB_ACTIONS
$bridge='0.2.15'
$made=@{}

# Writes a manifest that ends $Days from now and notes that day in $made.date.
function New-Bridge {
    param($Key=$legacy,[string]$Version=$bridge,[double]$Days=200,[int]$Files=7,[string]$Product='locker-desktop-v1',[switch]$Changed)
    $end=[DateTimeOffset]::UtcNow.AddDays($Days)
    $made.date=$end.ToString('yyyy-MM-dd')
    $manifest=[ordered]@{product=$Product;version=$Version;expires=$end.ToUnixTimeSeconds();files=[ordered]@{}}
    for ($i=1; $i -le $Files; $i++) {$manifest.files["file-$i"]=[ordered]@{size=1;sha256='0'*64}}
    $json=$manifest|ConvertTo-Json -Compress -Depth 6
    $sig=$Key.SignData([Text.Encoding]::UTF8.GetBytes($json),[Security.Cryptography.HashAlgorithmName]::SHA256,[Security.Cryptography.RSASignaturePadding]::Pss)
    if ($Changed) {$json=$json.Replace('"size":1','"size":2')}
    $file=Join-Path $work ('bridge-'+[guid]::NewGuid().ToString('N')+'.json')
    @{payload=[Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($json));signature=[Convert]::ToBase64String($sig)} |
        ConvertTo-Json -Compress | Set-Content -LiteralPath $file
    $file
}
# Everything the check says: its warnings, and the lines it writes for GitHub.
function Get-Said([string]$File,[string]$Version=$bridge) {
    ,@(Assert-LockerBridge $File $Version 3>&1 6>&1 | ForEach-Object {"$_"})
}
function Assert-Refused([string]$Message,[string]$File,[string]$Version=$bridge) {
    try {
        $null=Get-Said $File $Version
    } catch {
        if ($_.Exception.Message -cne $Message) {throw "Expected '$Message'. Received '$($_.Exception.Message)'"}
        return
    }
    throw "Accepted a manifest that should fail with '$Message'"
}

try {
    Copy-Item -LiteralPath "$source/scripts/ci/trust.ps1" -Destination "$work/scripts/ci/trust.ps1"
    [IO.File]::WriteAllBytes("$work/packaging/release-public.der",$legacy.ExportRSAPublicKey())
    @{bridge=$bridge;public_der=[Convert]::ToBase64String($cloud.ExportRSAPublicKey())} |
        ConvertTo-Json -Compress | Set-Content -LiteralPath "$work/packaging/desktop-trust.json"
    . "$work/scripts/ci/trust.ps1"

    # More than two months from its end date the manifest passes and nothing is said.
    $env:GITHUB_ACTIONS='true'
    foreach ($days in 200,60.5) {
        if ((Get-Said (New-Bridge -Days $days)).Count) {throw "Said something about a manifest with $days days left"}
    }

    # In its last two months the release is told, on GitHub as an annotation.
    # 13 days is inside the two weeks in which publishing used to stop.
    foreach ($days in 59.5,13.5,0.5) {
        $said=Get-Said (New-Bridge -Days $days)
        $date=$made.date
        if ($said.Count -ne 2 -or $said[0] -cnotlike "The bridge manifest ends on $date. *Releases keep publishing either way." -or
            $said[1] -cnotlike "::warning title=The bridge manifest ends on $date::The bridge manifest ends on $date. *") {
            throw "Unexpected words with $days days left: $($said -join ' | ')"
        }
    }
    $env:GITHUB_ACTIONS=$null
    $said=Get-Said (New-Bridge -Days 13.5)
    if ($said.Count -ne 1 -or $said[0] -cnotlike 'The bridge manifest ends on *') {throw 'Unexpected words away from GitHub'}

    # Past its end date it still passes. There is no annotation: nothing is left to do in time.
    $env:GITHUB_ACTIONS='true'
    foreach ($days in -0.5,-400) {
        $said=Get-Said (New-Bridge -Days $days)
        if ($said.Count -ne 1 -or $said[0] -cne "The bridge manifest ended on $($made.date). Locker older than $bridge refuses it and needs the current installer.") {
            throw "Unexpected words $(-$days) days past the end: $($said -join ' | ')"
        }
    }

    # What it is must still hold at any age: the workstation key's signature
    # over the pinned bridge version and its seven files.
    foreach ($days in 200,13.5,-0.5) {
        Assert-Refused 'Invalid bridge signature' (New-Bridge -Days $days -Key $cloud)
        Assert-Refused 'Invalid bridge signature' (New-Bridge -Days $days -Changed)
        Assert-Refused 'Wrong bridge' (New-Bridge -Days $days -Version '0.2.14')
        Assert-Refused 'Wrong bridge' (New-Bridge -Days $days -Version '0.2.16')
        Assert-Refused 'Wrong bridge' (New-Bridge -Days $days -Files 6)
        Assert-Refused 'Wrong bridge' (New-Bridge -Days $days -Files 8)
        Assert-Refused 'Wrong bridge' (New-Bridge -Days $days -Product 'locker-stable-v1')
    }
    Assert-Refused 'Bridge version is not pinned' (New-Bridge -Version '0.2.16') '0.2.16'
    Write-Host 'The bridge manifest passes before, near and past its end date. A wrong signer, version, product or file count does not.'
} finally {
    $env:GITHUB_ACTIONS=$actions
    $legacy.Dispose()
    $cloud.Dispose()
    Remove-Item -LiteralPath $work -Recurse -Force
}
