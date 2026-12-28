#Requires -Version 7.4
# Cross-build all five Desktop bundles and the Linux packages on the Locker signing workstation.
[CmdletBinding()]
param(
    [switch] $CheckTargets,
    [switch] $ReuseRuntime,
    [switch] $RepackSignedWindows,
    [switch] $WindowsRehearsal,
    [switch] $ReuseDesktop,
    [ValidatePattern('^[a-fA-F0-9]{40}$')][string] $WindowsCertificate,
    [string] $SignedMacApps
)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$root=Split-Path -Parent $PSScriptRoot
$dist="$root\target\desktop-dist"
$stage="$root\target\desktop-stage"
$envBackup=@{}
foreach ($key in @('LOCKER_DESKTOP','LOCKER_DESKTOP_HASH','LOCKER_DESKTOP_LICENSES','LOCKER_VERSION',
    'LOCKER_GUEST','LOCKER_CLI','LOCKER_CLI_HASH','LOCKER_WSL_DISTRO','LOCKER_RELEASE','LOCKER_MAC_CPU','LOCKER_WINDOWS_RES',
    'LOCKER_LINUX_LIBS','LOCKER_LINUX_TARGET','LOCKER_LLD','PKG_CONFIG_ALLOW_CROSS','PKG_CONFIG',
    'CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER','CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER',
    'CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER','CARGO_TARGET_X86_64_APPLE_DARWIN_LINKER','MACOSX_DEPLOYMENT_TARGET',
    'CC_x86_64_apple_darwin','AR_x86_64_apple_darwin','CC_aarch64_apple_darwin','AR_aarch64_apple_darwin')) {
    $envBackup[$key]=[Environment]::GetEnvironmentVariable($key,'Process')
}
function Set-LockerPublisherSignature([string]$Path) {
    if (!$WindowsCertificate) { return }
    $tool=(Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin\*\x64\signtool.exe' | Sort-Object FullName | Select-Object -Last 1).FullName
    if (!$tool) {throw 'Windows SDK SignTool required'}
    & $tool sign /sha1 $WindowsCertificate /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 $Path
    & $tool verify /pa $Path
}
Push-Location $root
try {
    New-Item -ItemType Directory -Force -Path $stage,$dist | Out-Null
    if ($WindowsRehearsal -and (!$RepackSignedWindows -or $SignedMacApps)) {
        throw 'Use -WindowsRehearsal only with -RepackSignedWindows and no Mac apps'
    }
    if ($RepackSignedWindows) {
        if ((!$SignedMacApps -and !$WindowsRehearsal) -or $CheckTargets -or $ReuseDesktop -or $ReuseRuntime -or $WindowsCertificate) {
            throw 'Repack requires signed Mac apps and pre-signed Windows binaries'
        }
        $desktopVersion=((cargo metadata --locked --format-version 1 --no-deps|ConvertFrom-Json).packages|Where-Object name -eq locker).version
        $env:LOCKER_CLI="$root\target\x86_64-pc-windows-msvc\release\locker.exe"
        $env:LOCKER_WINDOWS_RES="$stage\locker.res"
        ./scripts/ci/authenticode.ps1 -Files @($env:LOCKER_CLI,"$stage\locker-desktop.exe")
    } else {
        if ($CheckTargets -and ($ReuseRuntime -or $ReuseDesktop -or $WindowsCertificate -or $SignedMacApps)) {throw 'Run -CheckTargets by itself'}
        if (!$CheckTargets) {
            if (!$ReuseRuntime) { & ./scripts/package.ps1 }
            python scripts/check-packages.py
        }
        $desktopVersion=((cargo metadata --locked --format-version 1 --no-deps|ConvertFrom-Json).packages|Where-Object name -eq locker).version
        $gui=(cargo metadata --manifest-path desktop/Cargo.toml --locked --format-version 1 --no-deps|ConvertFrom-Json).packages[0].version
        $env:LOCKER_CLI="$root\target\x86_64-pc-windows-msvc\release\locker.exe"
        if ($desktopVersion -ne $gui -or (!$CheckTargets -and (& $env:LOCKER_CLI --version) -ne "locker $desktopVersion")) { throw 'CLI and Desktop versions must match' }
        $resourceCompiler=(Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin\*\x64\rc.exe'|Sort-Object FullName|Select-Object -Last 1).FullName
        python scripts/desktop-icon.py $desktopVersion
        $env:LOCKER_WINDOWS_RES="$stage\locker.res"
        & $resourceCompiler /nologo /fo $env:LOCKER_WINDOWS_RES "$stage\locker.rc"
        cargo build --manifest-path desktop/Cargo.toml --release --locked
        if (!$ReuseDesktop) {
            . ./scripts/cross-linux.ps1
            python scripts/desktop-apple-libs.py
            python scripts/desktop-linux-libs.py
            $env:CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER="$root\scripts\desktop-macos.cmd"
            $env:CARGO_TARGET_X86_64_APPLE_DARWIN_LINKER="$root\scripts\desktop-macos.cmd"
            $env:CC_x86_64_apple_darwin="$root\scripts\desktop-objc.cmd"
            $env:CC_aarch64_apple_darwin=$env:CC_x86_64_apple_darwin
            $env:AR_x86_64_apple_darwin="$root\scripts\musl-ar.cmd"
            $env:AR_aarch64_apple_darwin=$env:AR_x86_64_apple_darwin
            $env:MACOSX_DEPLOYMENT_TARGET='12.0'
            $env:LOCKER_LLD="$(rustc --print sysroot)/lib/rustlib/x86_64-pc-windows-msvc/bin/gcc-ld/ld.lld.exe"
            $env:PKG_CONFIG_ALLOW_CROSS='1'
            $env:PKG_CONFIG="$root\scripts\desktop-pkg-config.cmd"
            $env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="$root\scripts\desktop-linux-link.cmd"
            $env:CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=$env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER
            foreach ($cpu in 'x86_64','aarch64') {
                $env:LOCKER_MAC_CPU=$cpu
                cargo build --manifest-path desktop/Cargo.toml --release --locked --target "$cpu-apple-darwin"
                $lib=if($cpu -eq 'x86_64'){'amd64'}else{'arm64'}
                $env:LOCKER_LINUX_LIBS="$root\target\desktop-libs\$lib"
                $env:LOCKER_LINUX_TARGET=$cpu
                cargo build --manifest-path desktop/Cargo.toml --release --locked --target "$cpu-unknown-linux-gnu"
            }
        }
        if ($CheckTargets) {
            python scripts/check-desktop.py $desktopVersion --targets
            return
        }
    }
    $env:LOCKER_VERSION=$desktopVersion
    $env:LOCKER_WSL_DISTRO='Locker-Runtime'
    $env:LOCKER_CLI_HASH=(Get-FileHash -LiteralPath $env:LOCKER_CLI).Hash
    $env:LOCKER_GUEST="$root\target\package\x86_64\windows.tgz"
    $env:LOCKER_RELEASE=(Get-Content -LiteralPath "$root\target\package\x86_64\release-id" -Raw).Trim()
    $env:LOCKER_DESKTOP="$stage\locker-desktop.exe"
    if (!$RepackSignedWindows) {
        Copy-Item -LiteralPath desktop/target/release/locker-desktop.exe -Destination $env:LOCKER_DESKTOP -Force
        Set-LockerPublisherSignature $env:LOCKER_DESKTOP
    }
    $env:LOCKER_DESKTOP_HASH=(Get-FileHash -LiteralPath $env:LOCKER_DESKTOP).Hash
    $env:LOCKER_DESKTOP_LICENSES="$root\target\desktop-licenses.txt"
    if (!$RepackSignedWindows) { python scripts/desktop-notices.py }
    $setup="$dist\locker-desktop-windows-x86_64.exe"
    # The manifest lets Explorer open the setup window without a console behind it.
    rustc --edition=2024 --cfg desktop -C opt-level=s -C target-feature=+crt-static -C strip=symbols -C "link-arg=$env:LOCKER_WINDOWS_RES" `
        -C link-arg=/MANIFEST:EMBED -C "link-arg=/MANIFESTINPUT:$root\packaging\desktop\setup.manifest" packaging/windows.rs -o $setup
    Set-LockerPublisherSignature $setup
    if ($WindowsRehearsal) {
        python scripts/check-desktop.py $desktopVersion --windows-only
        return
    }
    if ($SignedMacApps) {python scripts/desktop-unix.py $desktopVersion $SignedMacApps}
    else {python scripts/desktop-unix.py $desktopVersion}
    # The Debian and RPM packages hold the same files as the Linux bundles just written.
    python scripts/linux-packages.py $desktopVersion
    python scripts/check-desktop.py $desktopVersion
    Get-ChildItem -LiteralPath $dist -File | Where-Object Extension -in '.exe','.run','.pkg','.deb','.rpm' | Select-Object Name,Length
} finally {
    Pop-Location
    foreach ($key in $envBackup.Keys) { [Environment]::SetEnvironmentVariable($key,$envBackup[$key],'Process') }
}
