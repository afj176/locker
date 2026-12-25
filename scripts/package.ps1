#Requires -Version 7.4
# Release builder only. End users need none of Cargo, Zig, or PowerShell 7.
[CmdletBinding()]
param([ValidateSet('Local','Prepare','Finish','Compile','Assemble')][string] $BundleStage='Local',
      [ValidateSet('x86_64-unknown-linux-musl','aarch64-unknown-linux-musl','x86_64-pc-windows-msvc','aarch64-apple-darwin','x86_64-apple-darwin')][string]$BuildTarget)
if (($BundleStage -eq 'Compile') -ne [bool]$BuildTarget) {throw 'Compile requires one build target'}
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = Split-Path -Parent $PSScriptRoot
$work = "$root\target\package"
$dist = "$root\target\dist"
$baseHashes = @{
    x86_64  = 'b1382140c8e6c1b83d2aa7a1e2f1ea96d049110e9e75f79ea64af63ec0fa5a53'
    aarch64 = 'ec3045bc27d4fdb0a6f4405f7f8a71058477832225c03f853f062e949d442964'
}
$limaHashes = @{
    x86_64  = 'ee8fdd7001c04ae27056b212cef451a5453fa9533858a2d74773dc8a179f9f6f'
    aarch64 = '40fcf4757d218735382c25ac69b82eb6cff87e85f55eb476352372080d92cf51'
}
function Get-LockerHash([string] $file) {
    (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
}
function New-LockerBundle([string] $arch) {
    $stage = "$work\$arch"
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    $name = "alpine-minirootfs-3.25.1-$arch.tar.gz"
    $archive = "$root\target\wsl\$name"
    if (!(Test-Path -LiteralPath $archive)) {
        Invoke-WebRequest "https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/$arch/$name" -OutFile $archive
    }
    if ((Get-LockerHash $archive) -ne $baseHashes[$arch]) { throw "$name failed verification" }
    Copy-Item -LiteralPath $archive -Destination "$stage\alpine.tgz"
    Copy-Item -LiteralPath "target\$arch-apple-darwin\release\locker" -Destination "$stage\mac-cli"
    foreach ($file in 'packaging\bundle.sh','scripts\bootstrap.sh','packaging\locker.yaml','examples\welcome\locker.toml') {
        $content = (Get-Content -LiteralPath $file -Raw).Replace([string][char]13,'')
        [IO.File]::WriteAllText("$stage\$(Split-Path -Leaf $file)",$content)
    }
    if ($BundleStage -in 'Prepare','Assemble') {
        tar.exe -cf "$stage\input.tar" -C $stage alpine.tgz mac-cli bundle.sh bootstrap.sh locker.yaml locker.toml -C "$root\target\$arch-unknown-linux-musl\release" locker locker-project locker-runtime locker-images
        return
    }
    $builder = @'
set -eu
build=$(mktemp -d /tmp/locker-pack.XXXXXXXX)
trap 'case "$build" in /tmp/locker-pack.????????) rm -rf -- "$build";; esac' EXIT
cd "$build"
tar -xf -
sh bundle.sh "$1"
'@
    # PowerShell 7.4 keeps native-to-native pipes binary. No drive mounts.
    tar.exe -cf - -C $stage alpine.tgz mac-cli bundle.sh bootstrap.sh locker.yaml locker.toml -C "$root\target\$arch-unknown-linux-musl\release" locker locker-project locker-runtime locker-images |
        wsl.exe -d Locker -u root --cd / --exec /bin/sh -ec $builder.Replace([string][char]13,'') pack $arch > "$stage\out.tar"
    tar.exe -xf "$stage\out.tar" -C $stage
}
function New-LockerUnixInstaller([string] $os, [string] $arch) {
    $file = "$work\$arch\$os.tgz"
    $template = (Get-Content -LiteralPath packaging\install.sh -Raw).Replace([string][char]13,'').TrimEnd()
    $header = $template.Replace('@HASH@',(Get-LockerHash $file)).Replace('@VERSION@',$env:LOCKER_VERSION).Replace('@OS@',$os).Replace('@ARCH@',$arch).Replace('@LIMA@',$limaHashes[$arch])
    $output = "$dist\locker-$os-$arch.run"
    [IO.File]::WriteAllText($output, $header + [char]10)
    $stream = [IO.File]::Open($output,'Append')
    try { $stream.Write([IO.File]::ReadAllBytes($file)) } finally { $stream.Dispose() }
}
# Do not let the packaged distribution name leak into a subsequent dev build.
$environment = @{}
foreach ($key in 'LOCKER_CLI_HASH','LOCKER_VERSION','LOCKER_WSL_DISTRO','LOCKER_CLI','LOCKER_GUEST','LOCKER_RELEASE',
                  'CC_aarch64_apple_darwin','AR_aarch64_apple_darwin','CC_x86_64_apple_darwin','AR_x86_64_apple_darwin',
                  'CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER','CARGO_TARGET_X86_64_APPLE_DARWIN_LINKER',
                  'CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS') {
    $environment[$key] = [Environment]::GetEnvironmentVariable($key,'Process')
}
Push-Location $root
try {
    New-Item -ItemType Directory -Force -Path $work,$dist,"$root\target\wsl" | Out-Null
    $env:LOCKER_VERSION = ((cargo metadata --format-version=1 --no-deps --locked | ConvertFrom-Json).packages | Where-Object name -eq 'locker').version
    if ($env:LOCKER_VERSION -notmatch '^\d+\.\d+\.\d+$') { throw 'Expected a stable package version' }
    $env:LOCKER_WSL_DISTRO = 'Locker-Runtime'
    if ($BundleStage -eq 'Assemble') {
        foreach ($arch in 'x86_64','aarch64') { New-LockerBundle $arch }
        return
    }
    . ./scripts/cross-linux.ps1
    # libc declares libiconv even though these binaries use no iconv functions.
    # An empty archive permits the link and keeps missing symbols fatal.
    New-Item -ItemType Directory -Force -Path "$root\target\tools\darwin" | Out-Null
    & $env:LOCKER_ZIG ar rcs "$root\target\tools\darwin\libiconv.a"
    if ($BundleStage -eq 'Finish') {
        foreach ($arch in 'x86_64','aarch64') {
            tar.exe -xf "$work\$arch\out.tar" -C "$work\$arch"
        }
    } else {
        $env:CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER = "$root\scripts\aarch64-macos.cmd"
        $env:CARGO_TARGET_X86_64_APPLE_DARWIN_LINKER = "$root\scripts\x86_64-macos.cmd"
        $env:CC_aarch64_apple_darwin="$root\scripts\aarch64-macos-cc.cmd"
        $env:AR_aarch64_apple_darwin="$root\scripts\musl-ar.cmd"
        $env:CC_x86_64_apple_darwin="$root\scripts\x86_64-macos-cc.cmd"
        $env:AR_x86_64_apple_darwin="$root\scripts\musl-ar.cmd"
        $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = '-C target-feature=+crt-static'
        if ($BundleStage -eq 'Compile') {
            if ($BuildTarget.EndsWith('-musl')) {
                cargo build --locked --release --workspace --target $BuildTarget
            } else {
                cargo build --release --locked -p locker --target $BuildTarget
            }
            return
        }
        foreach ($arch in 'x86_64','aarch64') {
            cargo build --locked --release --workspace --target "$arch-unknown-linux-musl"
        }
        cargo build --release --locked -p locker --target x86_64-pc-windows-msvc
        cargo build --release --locked -p locker --target aarch64-apple-darwin --target x86_64-apple-darwin
        foreach ($arch in 'x86_64','aarch64') { New-LockerBundle $arch }
        if ($BundleStage -eq 'Prepare') { return }
    }
    foreach ($arch in 'x86_64','aarch64') {
        New-LockerUnixInstaller linux $arch
        New-LockerUnixInstaller macos $arch
    }
    $env:LOCKER_CLI = "$root\target\x86_64-pc-windows-msvc\release\locker.exe"
    $env:LOCKER_CLI_HASH = Get-LockerHash $env:LOCKER_CLI
    $env:LOCKER_GUEST = "$work\x86_64\windows.tgz"
    $env:LOCKER_RELEASE = (Get-Content "$work\x86_64\release-id" -Raw).Trim()
    rustc --edition=2024 -C opt-level=s -C target-feature=+crt-static -C strip=symbols packaging\windows.rs -o "$work\locker-windows-x86_64.exe"
    Copy-Item -LiteralPath "$work\locker-windows-x86_64.exe" -Destination $dist -Force
    $packages = Get-ChildItem -LiteralPath $dist -File | Where-Object Name -Match '^locker-(windows|linux|macos)-(x86_64|aarch64)\.(run|exe)$' | Sort-Object Name
    $sums = $packages | ForEach-Object { "$(Get-LockerHash $_.FullName)  $($_.Name)" }
    [IO.File]::WriteAllText("$dist\SHA256SUMS",($sums -join [char]10) + [char]10)
    $packages | Select-Object Name,Length
} finally {
    Pop-Location
    foreach ($key in $environment.Keys) {
        if ($null -eq $environment[$key]) {
            Remove-Item -LiteralPath "Env:$key" -ErrorAction SilentlyContinue
        } else {
            [Environment]::SetEnvironmentVariable($key, $environment[$key], 'Process')
        }
    }
}
