#Requires -Version 7.4
# Rehearse Windows setup that installs the programs without the runtime: on a
# PC without WSL2, when a store starts it, and when the install command on
# locker.wiki asks for the command without the app. Runs on a PC that has WSL2.
#
# A test build of the Desktop installer (--cfg test_wsl) is told whether WSL2
# is on. It installs into temporary profile folders, never asks for approval,
# never starts WSL and writes no Installed-apps entry, so the Locker on this PC
# is left alone. The step that cannot be rehearsed is the real one: turning
# WSL2 on and importing the runtime. That is the same code a normal install runs.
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
    'LOCALAPPDATA','APPDATA','LOCKER_TEST_WSL','LOCKER_VERIFIED_INSTALL','LOCKER_NO_UPDATE','LOCKER_CLI_ONLY'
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
    $before=Get-Entry
    # Each case installs into a temporary profile of its own. Returns its package folder.
    $script:profiles=0
    function New-Profile {
        $folder="$sandbox\$((++$script:profiles))"
        New-Item -ItemType Directory -Path "$folder\Local","$folder\Roaming" | Out-Null
        $env:LOCALAPPDATA="$folder\Local"
        $env:APPDATA="$folder\Roaming"
        "$folder\Local\Locker\package"
    }
    $base=New-Profile
    $env:LOCKER_TEST_WSL='missing'
    $env:LOCKER_VERIFIED_INSTALL='1'
    $env:LOCKER_NO_UPDATE='1'
    $note="$base\runtime-pending"

    # A store or winget install: nobody is watching and WSL2 is off.
    & $setup --no-path --install-only
    Confirm-That ($LASTEXITCODE -eq 0) 'unattended setup succeeds without WSL2'
    Confirm-That ((Get-FileHash -LiteralPath "$base\bin\locker.exe").Hash -eq $env:LOCKER_CLI_HASH) 'the command is installed'
    Confirm-That ((Get-FileHash -LiteralPath "$base\bin\locker-desktop.exe").Hash -eq $env:LOCKER_DESKTOP_HASH) 'Locker Desktop is installed'
    Confirm-That (Test-Path -LiteralPath "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Locker Desktop.lnk") 'the Start menu shortcut exists'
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
    Confirm-That ($said -match 'Open Locker Desktop, or run locker in a terminal' -and $said.Contains("`"$base\finish-setup.exe`" --finish")) `
        'it names the app, a terminal and what a script can run'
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

    # A store install on a PC where WSL2 is ready. Setting up the runtime there
    # is the first use of WSL2 on many PCs, and Windows shows a welcome window
    # for it, so setup leaves the runtime for the first use of Locker. A store
    # starts setup directly and with no console. Before Windows 11 24H2, Windows
    # opens a console for it. This test build has no manifest, so it gets one.
    $base=New-Profile
    $note="$base\runtime-pending"
    $env:LOCKER_TEST_WSL='ready'
    Remove-Item Env:LOCKER_VERIFIED_INSTALL
    $own=Start-Process -FilePath $setup -ArgumentList '--no-path','--install-only' -PassThru -Wait
    Confirm-That ($own.ExitCode -eq 0) 'a store install succeeds where WSL2 is ready, in a console of its own'
    Confirm-That ((Get-FileHash -LiteralPath "$base\bin\locker.exe").Hash -eq $env:LOCKER_CLI_HASH) 'the command is installed'
    Confirm-That ((Get-Content -LiteralPath $note -Raw) -eq 'runtime') 'the note says only the runtime is missing'
    Confirm-That ((Get-FileHash -LiteralPath "$base\finish-setup.exe").Hash -eq (Get-FileHash -LiteralPath $setup).Hash) 'setup kept a copy of itself'
    Confirm-That (!(Test-Path -LiteralPath "$base\guest")) 'no runtime was unpacked'
    $said=(& $setup --no-path --install-only | Out-String)
    Confirm-That ($LASTEXITCODE -eq 0 -and $said -match 'sets up its runtime the first time you use it') 'setup says when the runtime comes'
    Confirm-That ((Get-Content -LiteralPath $note -Raw) -eq 'runtime') 'a second store install changes nothing'

    # Opening Locker finishes the job. A test build stops where WSL would start.
    $PSNativeCommandUseErrorActionPreference=$false
    $said=(& "$base\finish-setup.exe" --finish 2>&1 | Out-String)
    $code=$LASTEXITCODE
    Confirm-That ($code -ne 0 -and $said -match 'A test build sets up no runtime') 'finishing goes on to the runtime'
    Confirm-That ((Get-Content -LiteralPath $note -Raw) -eq 'runtime') 'the note stays until the runtime is there'

    # Locker's own install command needs the runtime at once, as before.
    $base=New-Profile
    $env:LOCKER_VERIFIED_INSTALL='1'
    $said=(& $setup --no-path --install-only 2>&1 | Out-String)
    Confirm-That ($LASTEXITCODE -ne 0 -and $said -match 'A test build sets up no runtime') "Locker's own install command sets up the runtime at once"

    # So does a store update of an installation that has its runtime.
    $base=New-Profile
    Remove-Item Env:LOCKER_VERIFIED_INSTALL
    New-Item -ItemType File -Force -Path "$base\guest\ext4.vhdx" | Out-Null
    $said=(& $setup --no-path --install-only 2>&1 | Out-String)
    Confirm-That ($LASTEXITCODE -ne 0 -and $said -match 'A test build sets up no runtime') 'an update keeps setting up the runtime it has'
    $PSNativeCommandUseErrorActionPreference=$true

    # The install command on locker.wiki runs this setup for the command without
    # the app. A person starts it and Locker has not checked the file, so the
    # runtime waits for the first use of the command.
    $base=New-Profile
    $note="$base\runtime-pending"
    $receipt="$base\distribution.json"
    $shortcut="$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Locker Desktop.lnk"
    $env:LOCKER_CLI_ONLY='1'
    & $setup --no-path --install-only
    Confirm-That ($LASTEXITCODE -eq 0) 'setup asked for the command alone succeeds'
    Confirm-That ((Get-FileHash -LiteralPath "$base\bin\locker.exe").Hash -eq $env:LOCKER_CLI_HASH) 'the command is installed'
    Confirm-That (!(Test-Path -LiteralPath "$base\bin\locker-desktop.exe") -and !(Test-Path -LiteralPath $shortcut) -and
        !(Test-Path -LiteralPath "$base\desktop.sha256")) 'Locker Desktop and its shortcut are not'
    Confirm-That ((Get-Content -LiteralPath $note -Raw) -eq 'runtime') 'the runtime waits for the first use of the command'
    Confirm-That ((Get-Content -LiteralPath $receipt -Raw | ConvertFrom-Json).desktop -eq $false) 'the command records an installation without the app'
    # A script that calls the command is not sent to an app that is not there.
    $PSNativeCommandUseErrorActionPreference=$false
    $said=(& "$base\bin\locker.exe" local list 2>&1 | Out-String)
    $code=$LASTEXITCODE
    $PSNativeCommandUseErrorActionPreference=$true
    Confirm-That ($code -eq 125 -and $said -match 'Run locker in a terminal to finish' -and $said -notmatch 'Locker Desktop' -and
        $said.Contains("`"$base\finish-setup.exe`" --finish")) 'without a terminal the command names a terminal and what a script can run, and no app'

    # The same setup, run for the app, adds it.
    Remove-Item Env:LOCKER_CLI_ONLY
    & $setup --no-path --install-only
    Confirm-That ($LASTEXITCODE -eq 0 -and (Test-Path -LiteralPath $shortcut) -and
        (Get-FileHash -LiteralPath "$base\bin\locker-desktop.exe").Hash -eq $env:LOCKER_DESKTOP_HASH) 'the same setup adds Locker Desktop later'
    Confirm-That ((Get-Content -LiteralPath $receipt -Raw | ConvertFrom-Json).desktop -eq $true) 'the command records the app'

    # An installation that has the app keeps it, whatever was asked.
    $env:LOCKER_CLI_ONLY='1'
    & $setup --no-path --install-only
    Confirm-That ($LASTEXITCODE -eq 0 -and (Test-Path -LiteralPath $shortcut) -and
        (Get-FileHash -LiteralPath "$base\bin\locker-desktop.exe").Hash -eq $env:LOCKER_DESKTOP_HASH) 'an installation that has the app keeps it'
    Confirm-That ((Get-Content -LiteralPath $receipt -Raw | ConvertFrom-Json).desktop -eq $true) 'the command still records the app'

    # Someone removes the app by hand and runs the install command. Setup must
    # finish, and the installation is then one without the app.
    Remove-Item -LiteralPath "$base\bin\locker-desktop.exe"
    & $setup --no-path --install-only
    Confirm-That ($LASTEXITCODE -eq 0 -and !(Test-Path -LiteralPath "$base\bin\locker-desktop.exe")) `
        'the install command finishes after the app was removed, and does not put it back'
    Confirm-That ((Get-Content -LiteralPath $receipt -Raw | ConvertFrom-Json).desktop -eq $false) 'the command records an installation without the app'
    Remove-Item Env:LOCKER_CLI_ONLY

    Confirm-That ((Get-Entry) -eq $before) 'the Installed-apps entry on this PC is untouched'
    Write-Host 'Setup without its runtime: all checks passed.'
} finally {
    Pop-Location
    foreach ($name in $names) { [Environment]::SetEnvironmentVariable($name,$saved[$name],'Process') }
    if ($sandbox -and !$Keep) { Remove-Item -LiteralPath $sandbox -Recurse -Force -ErrorAction SilentlyContinue }
    elseif ($sandbox) { Write-Host "Kept $sandbox" }
}
