#Requires -Version 7.4
# Sign exactly one stable version. No private material is read into the workspace.
[CmdletBinding()]
param([ValidateRange(1,365)][int]$LifetimeDays=180)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$root=Split-Path -Parent $PSScriptRoot
$public=Join-Path $root 'packaging\release-public.der'
$channel=Join-Path $root 'target\channel'
$dist=Join-Path $root 'target\dist'
$cli=Join-Path $root 'target\x86_64-pc-windows-msvc\release\locker.exe'
$version=(& $cli --version).Replace('locker ','').Trim()
if ($version -notmatch '^[0-9]+\.[0-9]+\.[0-9]+$') { throw 'Unrecognized Locker version' }
$dir="$channel\download\v$version"
if (Test-Path -LiteralPath $dir) { throw "A signed build for $version already exists. Bump the version before signing again." }
$files=[ordered]@{}
$bootstrap=@{
    'locker-bootstrap-windows-x86_64.exe' = $cli
    'locker-bootstrap-linux-x86_64' = "$root\target\x86_64-unknown-linux-musl\release\locker"
    'locker-bootstrap-linux-aarch64' = "$root\target\aarch64-unknown-linux-musl\release\locker"
    'locker-bootstrap-macos-x86_64' = "$root\target\x86_64-apple-darwin\release\locker"
    'locker-bootstrap-macos-aarch64' = "$root\target\aarch64-apple-darwin\release\locker"
}
$key=[Security.Cryptography.CngKey]::Open('Locker-release-v1')
$rsa=[Security.Cryptography.RSACng]::new($key)
try {
    if (![Linq.Enumerable]::SequenceEqual([IO.File]::ReadAllBytes($public),$rsa.ExportRSAPublicKey())) { throw 'Wrong signing identity' }
    $check = $null
    $sums = Get-Content -LiteralPath "$dist\SHA256SUMS"
    if ($sums.Count -ne 5) {throw 'Expected all five installers'}
    foreach ($line in $sums) {
        if ($line -notmatch '^([0-9a-f]{64})  (locker-(?:windows-x86_64\.exe|(?:linux|macos)-(?:x86_64|aarch64)\.run))$') { throw 'Unexpected artifact path' }
        $name=$Matches[2]
        if ($Matches[1] -ne (Get-FileHash -LiteralPath "$dist\$name").Hash -or $files.Contains($name)) { throw "Unverified artifact $name" }
        $files[$name]="$dist\$name"
    }
    foreach ($name in ($bootstrap.Keys | Sort-Object)) { $files[$name]=$bootstrap[$name] }
    $files['SHA256SUMS']="$dist\SHA256SUMS"
    $manifest=[ordered]@{
        product='locker-stable-v1'
        version=$version
        expires=[DateTimeOffset]::UtcNow.AddDays($LifetimeDays).ToUnixTimeSeconds()
        files=[ordered]@{}
    }
    foreach ($name in $files.Keys) {
        $manifest.files[$name]=[ordered]@{
            size=(Get-Item -LiteralPath $files[$name]).Length
            sha256=(Get-FileHash -LiteralPath $files[$name]).Hash.ToLowerInvariant()
        }
    }
    $bytes=[Text.Encoding]::UTF8.GetBytes(($manifest | ConvertTo-Json -Depth 6 -Compress))
    $sig=$rsa.SignData($bytes, [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pss)
    $envelope=[ordered]@{payload=[Convert]::ToBase64String($bytes); signature=[Convert]::ToBase64String($sig)}
    New-Item -ItemType Directory -Path $dir -Force | Out-Null
    foreach ($name in $files.Keys) {
        $dest=Join-Path $dir $name
        Copy-Item -LiteralPath $files[$name] -Destination $dest
        if ((Get-FileHash -LiteralPath $dest).Hash -ne $manifest.files[$name].sha256) {throw 'Package changed while signing'}
    }
    $metadata='locker-release.json'
    [IO.File]::WriteAllText("$dir\$metadata",($envelope | ConvertTo-Json -Compress))
    New-Item -ItemType Directory -Path "$channel\latest\download" -Force | Out-Null
    Copy-Item -LiteralPath "$dir\$metadata" -Destination "$channel\latest\download\$metadata.new"
    [IO.File]::Move("$channel\latest\download\$metadata.new","$channel\latest\download\$metadata",$true)
    Write-Host "Signed Locker $version in $dir"
} finally {
    $rsa.Dispose()
    $key.Dispose()
}
