#Requires -Version 7.4
# Offline protocol test. Only public keys and disposable test files leave this process.
# Run on Windows in the unsigned package job. No CNG, network, OIDC or Azure access.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Version)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$source=Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$work=Join-Path $source ("target/vault-test-"+[guid]::NewGuid().ToString('N'))
$null=New-Item -ItemType Directory -Path "$work/scripts/ci","$work/packaging","$work/target"
$testKey=[Security.Cryptography.RSA]::Create(3072)
$wrongKey=[Security.Cryptography.RSA]::Create(3072)
$fixtureId='https://offline.vault.azure.net/keys/fixture/0123456789abcdef0123456789abcdef'
$ledger=@{count=0}
function az {
    if ($args[0] -ne 'account' -or $args[1] -ne 'get-access-token') {throw 'Unexpected live request'}
    $global:LASTEXITCODE=0
    'fixture'
}
function Invoke-RestMethod {
    param($Method,$Uri,$ContentType,$Headers,$Body,$MaximumRedirection)
    if ($Uri -cne "$fixtureId/sign?api-version=2025-07-01" -or $Method -ne 'Post' -or
        $Headers.Authorization -cne 'Bearer fixture' -or $MaximumRedirection -ne 0) {throw 'Unexpected vault request'}
    $req=$Body | ConvertFrom-Json
    if ($req.alg -cne 'PS256' -or $req.value -cnotmatch '^[A-Za-z0-9_-]{43}$') {throw 'Wrong vault digest'}
    $digest=[Convert]::FromBase64String($req.value.Replace('-','+').Replace('_','/')+'=')
    $sig=$activeKey.SignHash($digest,[Security.Cryptography.HashAlgorithmName]::SHA256,[Security.Cryptography.RSASignaturePadding]::Pss)
    $ledger.count++
    @{kid=$fixtureId;value=[Convert]::ToBase64String($sig).TrimEnd('=').Replace('+','-').Replace('/','_')}
}
try {
    foreach ($s in 'ci/trust.ps1','ci/vault.ps1','ci/test-cloud-migration.ps1','sign-desktop.ps1','verify-desktop.ps1','check-desktop.py','check-packages.py','check-linux-packages.py','mac_header.py') {
        Copy-Item -LiteralPath "$source/scripts/$s" -Destination "$work/scripts/$s"
    }
    Copy-Item "$source/packaging/release-public.der" "$work/packaging/"
    # The package check holds the Linux packages against these files of the checkout.
    Copy-Item -LiteralPath "$source/packaging/linux" -Destination "$work/packaging/linux" -Recurse
    Copy-Item -LiteralPath "$source/LICENSE" -Destination "$work/LICENSE"
    @{bridge='0.0.1';public_der=[Convert]::ToBase64String($testKey.ExportRSAPublicKey())} |
        ConvertTo-Json -Compress | Set-Content "$work/packaging/desktop-trust.json"
    . "$work/scripts/ci/vault.ps1"
    $activeKey=$wrongKey
    try {
        Test-LockerVaultConnection $fixtureId
        throw 'Unexpected connection accepted'
    } catch {
        if ($_.Exception.Message -ne 'Unexpected signer for test challenge') {throw}
    }
    $activeKey=$testKey
    Test-LockerVaultConnection $fixtureId
    if ($ledger.count -ne 2) {throw 'Expected one signature per challenge'}
    $ledger.count=0
    & "$work/scripts/ci/test-cloud-migration.ps1" -KeyId $fixtureId
    if ($ledger.count -ne 8) {throw 'Expected seven inert file proofs and one expired envelope'}
    $ledger.count=0
    # Mirror only the release inputs expected by the privileged signer.
    foreach ($name in 'desktop-dist/*.exe','desktop-dist/*.run','desktop-dist/*.deb','desktop-dist/*.rpm','desktop-stage/locker-desktop.exe',
        'x86_64-pc-windows-msvc/release/locker.exe','package/*/linux.tgz','package/x86_64/windows.tgz',
        'dist/locker-linux-*.run','desktop-licenses.txt') {
        foreach ($f in Get-ChildItem -Path "$source/target/$name" -File) {
            $dest=Join-Path $work ([IO.Path]::GetRelativePath($source,$f.FullName))
            $null=New-Item -ItemType Directory -Force -Path (Split-Path -Parent $dest)
            Copy-Item -LiteralPath $f.FullName -Destination $dest
        }
    }
    # Unsigned builds precede the Apple job. Use inert package placeholders only here.
    foreach ($cpu in 'x86_64','aarch64') {
        Set-Content -LiteralPath "$work/target/desktop-dist/locker-desktop-macos-$cpu.pkg" -Value "xar!fixture-$cpu"
    }
    $null=New-Item -ItemType Directory -Path "$work/desktop"
    Copy-Item -LiteralPath "$source/desktop/ui" -Destination "$work/desktop/ui" -Recurse
    $activeKey=$wrongKey
    try {
        & "$work/scripts/sign-desktop.ps1" -ExpectedVersion $Version -VaultKeyId $fixtureId
        throw 'Unexpected signature accepted'
    } catch {
        if ($_.Exception.Message -notlike 'Vault signature does not match*') {throw}
    }
    $activeKey=$testKey
    & "$work/scripts/sign-desktop.ps1" -ExpectedVersion $Version -VaultKeyId $fixtureId
    $result="$work/target/desktop-channel/download/v$Version"
    # One refused signature, then eleven installers, two node archives and the manifest.
    if ($ledger.count -ne 15 -or !(Test-Path "$result/locker-desktop-v2.json") -or
        (Test-Path "$result/locker-desktop-release.json")) {throw 'Unexpected signing operations or feed'}
    & "$work/scripts/verify-desktop.ps1" -Directory $result -IncludeNodes
    $pkg="$result/locker-desktop-macos-aarch64.pkg"
    $valid=[IO.File]::ReadAllBytes($pkg)
    [IO.File]::AppendAllText($pkg,'x')
    try {
        & "$work/scripts/verify-desktop.ps1" -Directory $result -IncludeNodes
        throw 'Changed installer accepted'
    } catch {
        if ($_.Exception.Message -notlike 'Invalid installer signature or content*') {throw}
    }
    [IO.File]::WriteAllBytes($pkg,$valid)
    [IO.File]::AppendAllText("$result/locker-node-$Version-linux-aarch64.tgz",'x')
    try {
        & "$work/scripts/verify-desktop.ps1" -Directory $result -IncludeNodes
        throw 'Changed archive accepted'
    } catch {
        if ($_.Exception.Message -ne 'Signed node digest mismatch') {throw}
    }
    Write-Host 'Offline signing, mismatched key and altered archive checks passed.'
} finally {
    $testKey.Dispose()
    $wrongKey.Dispose()
    $resolved=(Resolve-Path -LiteralPath $work).Path
    if ((Split-Path -Parent $resolved) -eq (Resolve-Path "$source/target").Path -and
        (Split-Path -Leaf $resolved) -match '^vault-test-[a-f0-9]{32}$') {
        Remove-Item -LiteralPath $resolved -Recurse -Force
    }
}
