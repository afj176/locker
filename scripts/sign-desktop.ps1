#Requires -Version 7.4
# Sign each *complete* installer and a separate update envelope with Locker's
# non-exportable Windows or Azure Key Vault key. No private material is written into the checkout.
[CmdletBinding()]
param([ValidateRange(1,365)][int] $LifetimeDays=180,
      [ValidateNotNullOrEmpty()][string] $VaultKeyId,
      [string] $ExpectedVersion)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$root=Split-Path -Parent $PSScriptRoot
$channel="$root\target\desktop-channel"
$dist="$root\target\desktop-dist"
# Never execute a downloaded program on either signing host.
$version=if ($ExpectedVersion) {
    $ExpectedVersion
} elseif (!$VaultKeyId) {
    ((cargo metadata --manifest-path "$root/Cargo.toml" --no-deps --locked --format-version 1 | ConvertFrom-Json).packages |
        Where-Object name -eq 'locker').version
} else {throw 'A pinned version is required'}
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw 'Expected a stable version' }
$dest="$channel\download\v$version"
if (Test-Path -LiteralPath $dest) { throw "Refusing to re-sign Desktop $version" }
$artifacts=@('locker-desktop-windows-x86_64.exe','locker-desktop-linux-x86_64.run','locker-desktop-linux-aarch64.run',
             'locker-desktop-macos-x86_64.run','locker-desktop-macos-aarch64.run')
. "$PSScriptRoot/ci/trust.ps1"
$pin=Get-LockerDesktopTrust $version
if ($pin.Cloud -ne [bool]$VaultKeyId) {throw 'The signer is not authorized for this release version'}
if ([version]$version -gt [version]'0.2.16') {
    $artifacts+=@('locker-desktop-macos-x86_64.pkg','locker-desktop-macos-aarch64.pkg')
}
# Package managers read these. They hold the same programs as the Linux bundles.
$artifacts+=@('locker-desktop-linux-x86_64.deb','locker-desktop-linux-aarch64.deb',
              'locker-desktop-linux-x86_64.rpm','locker-desktop-linux-aarch64.rpm')
$metadata=$pin.Manifest
if ($pin.Bridge -and !$VaultKeyId) {
    if ($version -cne $pin.Bridge) {throw 'Only the pinned bridge may use the workstation key'}
    python "$root/scripts/ci/check-pins.py"
    & "$root/scripts/ci/authenticode.ps1" -Files @(
        "$dist/locker-desktop-windows-x86_64.exe","$root/target/desktop-stage/locker-desktop.exe",
        "$root/target/x86_64-pc-windows-msvc/release/locker.exe"
    )
}
$manifest=[ordered]@{product='locker-desktop-v1'; version=$version
    expires=[DateTimeOffset]::UtcNow.AddDays($LifetimeDays).ToUnixTimeSeconds();files=[ordered]@{}}
$stage="$channel\building-$([guid]::NewGuid().ToString('N'))"
$key=$null
if ($VaultKeyId) {
    . "$PSScriptRoot/ci/vault.ps1"
    $rsa=[Security.Cryptography.RSA]::Create()
    $read=0
    $rsa.ImportRSAPublicKey($pin.Public,[ref]$read)
} else {
    $key=[Security.Cryptography.CngKey]::Open('Locker-release-v1')
    $rsa=[Security.Cryptography.RSACng]::new($key)
}
function New-LockerSignature([byte[]] $Bytes) {
    if (!$VaultKeyId) {return ,$rsa.SignData($Bytes,$alg,$pss)}
    $sig=Get-LockerVaultSignature $VaultKeyId $Bytes
    if (!$rsa.VerifyData($Bytes,$sig,$alg,$pss)) {throw 'Vault signature does not match the pinned release key'}
    return ,$sig
}
try {
    if (![Linq.Enumerable]::SequenceEqual($pin.Public,$rsa.ExportRSAPublicKey())) {throw 'Wrong signing identity'}
    python "$root\scripts\check-desktop.py" $version
    New-Item -ItemType Directory -Path $stage | Out-Null
    $alg=[Security.Cryptography.HashAlgorithmName]::SHA256
    $pss=[Security.Cryptography.RSASignaturePadding]::Pss
    $sums=foreach ($name in $artifacts) {
        $file="$stage\$name"
        Copy-Item -LiteralPath "$dist\$name" -Destination $file
        $data=[IO.File]::ReadAllBytes($file)
        $digest=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($data)).ToLowerInvariant()
        $manifest.files[$name]=[ordered]@{size=$data.Length;sha256=$digest}
        [IO.File]::WriteAllBytes("$file.sig",(New-LockerSignature $data))
        "$digest  $name"
    }
    [IO.File]::WriteAllText("$stage\SHA256SUMS-desktop",($sums -join [char]10)+[char]10)
    # Bind the portable archives to the Desktop version and architecture.
    foreach ($arch in 'x86_64','aarch64') {
        $file="$stage\locker-node-$version-linux-$arch.tgz"
        Copy-Item -LiteralPath "$root\target\package\$arch\linux.tgz" -Destination $file
        $data=[IO.File]::ReadAllBytes($file)
        $manifest.files[[IO.Path]::GetFileName($file)]=[ordered]@{size=$data.Length;sha256=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($data)).ToLowerInvariant()}
        [IO.File]::WriteAllBytes("$file.sig",(New-LockerSignature $data))
    }
    $bytes=[Text.Encoding]::UTF8.GetBytes(($manifest|ConvertTo-Json -Depth 6 -Compress))
    $envelope=[ordered]@{payload=[Convert]::ToBase64String($bytes); signature=[Convert]::ToBase64String((New-LockerSignature $bytes))}
    [IO.File]::WriteAllText("$stage\$metadata",($envelope|ConvertTo-Json -Compress))
    if ($version -ceq $pin.Bridge) {
        # Both URLs initially return the identical final CNG envelope.
        Copy-Item -LiteralPath "$stage/$metadata" -Destination "$stage/locker-desktop-v2.json"
    }
    & "$root\scripts\verify-desktop.ps1" -Directory $stage -IncludeNodes
    New-Item -ItemType Directory -Force -Path "$channel\download","$channel\latest\download" |Out-Null
    [IO.Directory]::Move($stage,$dest)
    Copy-Item -LiteralPath "$dest\$metadata" -Destination "$channel\latest\download\$metadata.new"
    [IO.File]::Move("$channel\latest\download\$metadata.new","$channel\latest\download\$metadata",$true)
    if ($version -ceq $pin.Bridge) {
        Copy-Item -LiteralPath "$dest/locker-desktop-v2.json" -Destination "$channel/latest/download/locker-desktop-v2.json"
    }
    Write-Host "Signed Locker Desktop $version in $dest"
} finally {
    $rsa.Dispose()
    if ($key) { $key.Dispose() }
}
