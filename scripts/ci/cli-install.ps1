#Requires -Version 7.4
# The install command on locker.wiki, on a clean Windows machine. It runs the
# Desktop setup of a release and asks it for the command without the app. Setup
# must leave out the app, its shortcut and its entry in Installed apps. The
# first use of the command must then be able to set up the runtime, and setup
# run for the app later must add it.
#
# It installs Locker for the current user, so it only runs in GitHub Actions.
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Installer,
    [Parameter(Mandatory)] [string] $Version
)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$false
if (!$env:GITHUB_ACTIONS) {throw 'This installs Locker for real. It only runs on a GitHub Actions machine.'}
$base=Join-Path $env:LOCALAPPDATA 'Locker\package'
if (Test-Path -LiteralPath $base) {throw "Not a clean machine: $base exists"}
$setup=(Resolve-Path -LiteralPath $Installer).Path
$cli="$base\bin\locker.exe"
$app="$base\bin\locker-desktop.exe"
$shortcut=Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Locker Desktop.lnk'
$entry='HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\LockerDesktop'
$note="$base\runtime-pending"

function Confirm-That([bool] $ok, [string] $what) {
    if (!$ok) {throw "FAILED: $what"}
    Write-Host "ok  $what"
}

# What the installed command recorded about this installation.
function Get-Receipt {Get-Content -LiteralPath "$base\distribution.json" -Raw | ConvertFrom-Json}

function Test-NoApp {!(Test-Path -LiteralPath $app) -and !(Test-Path -LiteralPath $shortcut) -and !(Test-Path -LiteralPath $entry)}

# Run a program in this console and wait for it alone. Returns its exit code.
# A pipe would also wait for every program it started that still runs, and the
# programs of the runtime stay.
function Wait-Program([string] $File, [string[]] $Arguments) {
    $proc=Start-Process -FilePath $File -ArgumentList $Arguments -NoNewWindow -PassThru
    $null=$proc.Handle
    $proc.WaitForExit()
    $proc.ExitCode
}

# Run setup as website/src/install.ps1 does once it has checked the download.
# Returns the exit code.
function Install-Command {
    $env:LOCKER_CLI_ONLY='1'
    try {
        Wait-Program $setup '--install-only'
    } finally {
        Remove-Item Env:LOCKER_CLI_ONLY
    }
}

$os=Get-CimInstance Win32_OperatingSystem
Write-Host "$($os.Caption), build $($os.BuildNumber)"

Confirm-That ((Install-Command) -eq 0) 'setup asked for the command alone succeeds'
Confirm-That (Test-Path -LiteralPath $cli) 'the command is installed'
Confirm-That (Test-NoApp) 'Locker Desktop, its shortcut and its entry in Installed apps are not'
$receipt=Get-Receipt
Confirm-That ($receipt.desktop -eq $false -and $receipt.version -eq $Version) "the command records Locker $Version without the app"
Confirm-That ((Test-Path -LiteralPath $note) -and !(Test-Path -LiteralPath "$base\guest") -and (Test-Path -LiteralPath "$base\finish-setup.exe")) `
    'it leaves the runtime for the first use of the command'
$waiting=(Get-Content -LiteralPath $note -Raw).Trim()
Write-Host "  the runtime waits for: $waiting"

if ($waiting -eq 'runtime') {
    # WSL2 is on here, so do what the first locker command in a terminal does.
    Confirm-That ((Wait-Program "$base\finish-setup.exe" '--finish') -eq 0) 'the first use of the command sets up the runtime'
    Confirm-That (!(Test-Path -LiteralPath $note) -and (Test-Path -LiteralPath "$base\guest\ext4.vhdx")) 'the runtime is there'
    Confirm-That (Test-NoApp) 'setting up the runtime added no app'
    $said=(& $cli --version | Out-String).Trim()
    Confirm-That ($LASTEXITCODE -eq 0 -and $said -eq "locker $Version") "the command answers as Locker $Version"
    Confirm-That ((Install-Command) -eq 0) 'the install command runs again over its own installation'
    Confirm-That ((Test-NoApp) -and !(Test-Path -LiteralPath $note) -and (Get-Receipt).desktop -eq $false) 'it keeps the runtime and adds no app'
} else {
    Write-Host 'WSL2 is off on this machine, so the first use of the command is not rehearsed here.'
}

# Setup run for the app afterwards adds it, as on a machine without Locker.
Confirm-That ((Wait-Program $setup '--install-only') -eq 0) 'setup run for the app succeeds over the command'
Confirm-That ((Test-Path -LiteralPath $app) -and (Test-Path -LiteralPath $shortcut) -and (Test-Path -LiteralPath $entry)) `
    'Locker Desktop, its shortcut and its entry in Installed apps are there'
Confirm-That ((Get-Receipt).desktop -eq $true) 'the command records the app'

# An installation that has the app keeps it, whatever was asked.
Confirm-That ((Install-Command) -eq 0) 'the install command runs over an installation that has the app'
Confirm-That ((Test-Path -LiteralPath $app) -and (Test-Path -LiteralPath $entry) -and (Get-Receipt).desktop -eq $true) 'the app is kept'

# Someone removes the app by hand and runs the install command. Setup must
# finish, and the installation is then one without the app.
Remove-Item -LiteralPath $app
Confirm-That ((Install-Command) -eq 0) 'the install command finishes after the app was removed'
Confirm-That (!(Test-Path -LiteralPath $app) -and (Get-Receipt).desktop -eq $false) 'it does not put the app back, and the command records none'
Write-Host 'Command-only install: all checks passed.'
$global:LASTEXITCODE=0
