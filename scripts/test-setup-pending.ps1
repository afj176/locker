#Requires -Version 7.4
# Rehearse Windows setup on a PC without WSL2, on a PC that has it.
#
# A test build of the Desktop installer (--cfg test_wsl) pretends WSL2 is off.
# It installs into a temporary profile folder, never asks for approval, never
# starts WSL and writes no Installed-apps entry, so the Locker on this PC is
# left alone. The step that cannot be rehearsed is the real one: turning WSL2
# on and importing the runtime. That is the same code a normal install runs.
#
# Needs the runtime archive from scripts/package.ps1 and the WebView2 Runtime.
[CmdletBinding()]
param([switch] $Keep)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$root=Split-Path -Parent $PSScriptRoot
$work="$root\target\setup-test"
$names='LOCKER_VERSION','LOCKER_WSL_DISTRO','LOCKER_CLI','LOCKER_CLI_HASH','LOCKER_GUEST','LOCKER_RELEASE',
    'LOCKER_DESKTOP','LOCKER_DESKTOP_HASH','LOCKER_DESKTOP_LICENSES','CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS',
    'LOCALAPPDATA','APPDATA','LOCKER_TEST_WSL','LOCKER_VERIFIED_INSTALL','LOCKER_NO_UPDATE'
$saved=@{}
foreach ($name in $names) { $saved[$name]=[Environment]::GetEnvironmentVariable($name,'Process') }
function Confirm-That([bool]$ok,[string]$what) {
    if (!$ok) { throw "FAILED: $what" }
    Write-Host "ok  $what"
}
$entry='HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\LockerDesktop'
function Get-Entry { (Get-ItemProperty -LiteralPath $entry -ErrorAction SilentlyContinue | Out-String).Trim() }
$sandbox=$null
Push-Location $root
try {
    $guest="$root\target\package\x86_64\windows.tgz"
    if (!(Test-Path -LiteralPath $guest)) { throw 'Build the runtime first: scripts/package.ps1' }
    $webview='Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
    if (!(@("HKLM:\SOFTWARE\WOW6432Node\$webview","HKCU:\SOFTWARE\$webview") | Where-Object { Test-Path -LiteralPath $_ })) {
        throw 'Install the WebView2 Runtime first. Setup would download it.'
    }
    New-Item -ItemType Directory -Force -Path $work | Out-Null
    $env:LOCKER_VERSION=((cargo metadata --format-version=1 --no-deps --locked | ConvertFrom-Json).packages | Where-Object name -eq 'locker').version
    $env:LOCKER_WSL_DISTRO='Locker-Runtime'
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS='-C target-feature=+crt-static'
    cargo build --release --locked -p locker --target x86_64-pc-windows-msvc
    cargo build --manifest-path desktop/Cargo.toml --release --locked
    $env:LOCKER_CLI="$root\target\x86_64-pc-windows-msvc\release\locker.exe"
    $env:LOCKER_CLI_HASH=(Get-FileHash -LiteralPath $env:LOCKER_CLI).Hash
    $env:LOCKER_GUEST=$guest
    $env:LOCKER_RELEASE=(Get-Content -LiteralPath "$root\target\package\x86_64\release-id" -Raw).Trim()
    $env:LOCKER_DESKTOP="$work\locker-desktop.exe"
    Copy-Item -LiteralPath desktop/target/release/locker-desktop.exe -Destination $env:LOCKER_DESKTOP -Force
    $env:LOCKER_DESKTOP_HASH=(Get-FileHash -LiteralPath $env:LOCKER_DESKTOP).Hash
    $env:LOCKER_DESKTOP_LICENSES="$root\target\desktop-licenses.txt"
    if (!(Test-Path -LiteralPath $env:LOCKER_DESKTOP_LICENSES)) {
        $env:LOCKER_DESKTOP_LICENSES="$work\licenses.txt"
        Set-Content -LiteralPath $env:LOCKER_DESKTOP_LICENSES -Value 'Test build'
    }

    # Both shipped installers must still compile. Neither is run here.
    rustc --edition=2024 -C opt-level=s -C target-feature=+crt-static packaging/windows.rs -o "$work\locker-windows-x86_64.exe"
    rustc --edition=2024 --cfg desktop -C opt-level=s -C target-feature=+crt-static -C link-arg=/MANIFEST:EMBED `
        -C "link-arg=/MANIFESTINPUT:$root\packaging\desktop\setup.manifest" packaging/windows.rs -o "$work\locker-desktop-windows-x86_64.exe"
    Confirm-That $true 'both installers compile'
    $setup="$work\setup-test.exe"
    rustc --edition=2024 --cfg desktop --cfg test_wsl -C opt-level=s -C target-feature=+crt-static packaging/windows.rs -o $setup

    $sandbox=Join-Path ([IO.Path]::GetTempPath()) ('locker-setup-test-' + [guid]::NewGuid().ToString('N').Substring(0,8))
    New-Item -ItemType Directory -Path "$sandbox\Local","$sandbox\Roaming" | Out-Null
    $before=Get-Entry
    $env:LOCALAPPDATA="$sandbox\Local"
    $env:APPDATA="$sandbox\Roaming"
    $env:LOCKER_TEST_WSL='missing'
    $env:LOCKER_VERIFIED_INSTALL='1'
    $env:LOCKER_NO_UPDATE='1'
    $base="$sandbox\Local\Locker\package"
    $note="$base\runtime-pending"

    # A store or winget install: nobody is watching and WSL2 is off.
    & $setup --no-path --install-only
    Confirm-That ($LASTEXITCODE -eq 0) 'unattended setup succeeds without WSL2'
    Confirm-That ((Get-FileHash -LiteralPath "$base\bin\locker.exe").Hash -eq $env:LOCKER_CLI_HASH) 'the command is installed'
    Confirm-That ((Get-FileHash -LiteralPath "$base\bin\locker-desktop.exe").Hash -eq $env:LOCKER_DESKTOP_HASH) 'Locker Desktop is installed'
    Confirm-That (Test-Path -LiteralPath "$sandbox\Roaming\Microsoft\Windows\Start Menu\Programs\Locker Desktop.lnk") 'the Start menu shortcut exists'
    Confirm-That ((Get-Content -LiteralPath $note -Raw) -eq 'wsl') 'the note says WSL2 is off'
    Confirm-That ((Get-FileHash -LiteralPath "$base\finish-setup.exe").Hash -eq (Get-FileHash -LiteralPath $setup).Hash) 'setup kept a copy of itself'
    Confirm-That (!(Test-Path -LiteralPath "$base\guest")) 'no runtime was unpacked'

    # A program calling the command is told to ask a person. It must not start
    # WSL or ask for approval by itself.
    $PSNativeCommandUseErrorActionPreference=$false
    $said=(& "$base\bin\locker.exe" local list 2>&1 | Out-String)
    $code=$LASTEXITCODE
    $PSNativeCommandUseErrorActionPreference=$true
    Confirm-That ($code -eq 125 -and $said -match 'runtime is not set up yet') 'the command explains what is missing'
    Confirm-That ((Get-Content -LiteralPath $note -Raw) -eq 'wsl') 'the command changed nothing'

    # The person agrees to turn WSL2 on. Windows then wants a restart.
    & "$base\finish-setup.exe" --finish
    Confirm-That ($LASTEXITCODE -eq 0) 'finishing reports the restart without failing'
    Confirm-That ((Get-Content -LiteralPath $note -Raw) -eq 'restart') 'the note says a restart is needed'
    Confirm-That (!(Test-Path -LiteralPath "$base\guest")) 'still no runtime'

    # An update arrives before the restart.
    & $setup --no-path --install-only
    Confirm-That ($LASTEXITCODE -eq 0) 'setup runs again while the runtime is pending'
    Confirm-That ((Get-Content -LiteralPath $note -Raw) -eq 'restart') 'the restart is not forgotten'
    Confirm-That ((Get-Entry) -eq $before) 'the Installed-apps entry on this PC is untouched'
    Write-Host 'Setup without WSL2: all checks passed.'
} finally {
    Pop-Location
    foreach ($name in $names) { [Environment]::SetEnvironmentVariable($name,$saved[$name],'Process') }
    if ($sandbox -and !$Keep) { Remove-Item -LiteralPath $sandbox -Recurse -Force -ErrorAction SilentlyContinue }
    elseif ($sandbox) { Write-Host "Kept $sandbox" }
}
