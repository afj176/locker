#Requires -Version 7.4
# Microsoft's package checks for a Store EXE app, on a clean Windows machine.
# The install the Store and winget start must succeed, keep no window open, and
# add one named entry to Installed apps. It leaves the runtime for the first
# use of Locker, and that first use must then be able to set it up.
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
# A window that is gone again within this time is a flash, not a window that stays.
$flash=1000

Add-Type @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class LockerWindows {
    delegate bool Each(IntPtr window, IntPtr data);
    [DllImport("user32.dll")] static extern bool EnumWindows(Each each, IntPtr data);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr window, StringBuilder text, int size);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr window, StringBuilder text, int size);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    public static List<string> Visible() {
        var list = new List<string>();
        EnumWindows((window, data) => {
            if (IsWindowVisible(window)) {
                var title = new StringBuilder(256); var kind = new StringBuilder(256); uint process;
                GetWindowText(window, title, 256); GetClassName(window, kind, 256);
                GetWindowThreadProcessId(window, out process);
                list.Add(window.ToInt64() + "|" + process + "|" + kind + "|" + title);
            }
            return true;
        }, IntPtr.Zero);
        return list;
    }
}
'@

# Start a program the way the Store does, with no console to inherit. Note every
# window that appears while it runs and shortly after, and how long each stays.
function Watch-Launch([string] $File, [string[]] $Arguments) {
    $known=[Collections.Generic.HashSet[long]]::new()
    foreach ($window in [LockerWindows]::Visible()) {$null=$known.Add([long]($window -split '\|')[0])}
    $seen=[Collections.Generic.Dictionary[long,object]]::new()
    $clock=[Diagnostics.Stopwatch]::StartNew()
    $proc=Start-Process -FilePath $File -ArgumentList $Arguments -PassThru
    $null=$proc.Handle
    $ended=$null
    while ($true) {
        $now=[int]$clock.Elapsed.TotalMilliseconds
        foreach ($window in [LockerWindows]::Visible()) {
            $part=$window -split '\|',4
            $id=[long]$part[0]
            if ($seen.ContainsKey($id)) {$seen[$id].Last=$now; continue}
            if (!$known.Add($id)) {continue}
            $name=try {(Get-Process -Id ([int]$part[1]) -ErrorAction Stop).ProcessName} catch {'?'}
            $seen[$id]=[pscustomobject]@{First=$now; Last=$now; Class=$part[2]; Title=$part[3]; Process=$name}
        }
        if ($null -eq $ended -and $proc.HasExited) {$ended=$now}
        # A window can open a moment after the program that caused it has gone.
        if ($null -ne $ended -and $now - $ended -gt 5000) {break}
        if ($null -eq $ended -and $clock.Elapsed.TotalMinutes -gt 10) {$proc.Kill(); throw "$File still runs after 10 minutes"}
        Start-Sleep -Milliseconds 40
    }
    $proc.WaitForExit()
    $windows=@($seen.Values | Sort-Object First | ForEach-Object {
        $_ | Add-Member -PassThru -NotePropertyName Stayed -NotePropertyValue ($_.Last - $_.First)
    })
    foreach ($window in $windows) {
        Write-Host "  window '$($window.Title)' ($($window.Class), $($window.Process)) opened at $($window.First) ms and stayed $($window.Stayed) ms"
    }
    [pscustomobject]@{ExitCode=$proc.ExitCode; Seconds=[math]::Round($ended / 1000, 1); Windows=$windows}
}

function Get-Entries {
    $roots='HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall',
        'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall',
        'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall'
    foreach ($root in $roots) {
        if (!(Test-Path -LiteralPath $root)) {continue}
        foreach ($key in Get-ChildItem -LiteralPath $root) {
            $value=Get-ItemProperty -LiteralPath $key.PSPath
            [pscustomobject]@{Key=$key.Name; Name=$value.DisplayName; Publisher=$value.Publisher; Version=$value.DisplayVersion}
        }
    }
}

function Confirm-That([bool] $ok, [string] $what) {
    if (!$ok) {throw "FAILED: $what"}
    Write-Host "ok  $what"
}

# Run the install as a store does and hold it to Microsoft's silent-install rule.
function Install-Silently([string] $what) {
    $run=Watch-Launch $setup '--install-only'
    Write-Host "  exit $($run.ExitCode) after $($run.Seconds) s"
    Confirm-That ($run.ExitCode -eq 0) "$what succeeds"
    $stayed=@($run.Windows | Where-Object Stayed -ge $flash)
    Confirm-That ($stayed.Count -eq 0) "$what keeps no window open"
}

$os=Get-CimInstance Win32_OperatingSystem
Write-Host "$($os.Caption), build $($os.BuildNumber)"

# Without this the checks below prove nothing: a console program started the
# same way must be seen.
$control=Watch-Launch "$env:SystemRoot\System32\cmd.exe" '/c','ping -n 4 127.0.0.1 >nul'
Confirm-That (@($control.Windows | Where-Object Stayed -ge $flash).Count -gt 0) 'the watch sees a window that stays open'

$before=@(Get-Entries)
Install-Silently 'a store install'

$added=@(Get-Entries | Where-Object {$_.Key -notin $before.Key})
$added | Format-List | Out-String | Write-Host
Confirm-That ($added.Count -eq 1) 'it adds exactly one entry to Installed apps'
Confirm-That ($added[0].Name -eq 'Locker Desktop' -and $added[0].Publisher -eq 'Locker' -and $added[0].Version -eq $Version) `
    "the entry names Locker Desktop $Version and its publisher"
Confirm-That ((Test-Path -LiteralPath "$base\bin\locker.exe") -and (Test-Path -LiteralPath "$base\bin\locker-desktop.exe")) 'the programs are installed'

$note="$base\runtime-pending"
Confirm-That ((Test-Path -LiteralPath $note) -and !(Test-Path -LiteralPath "$base\guest") -and (Test-Path -LiteralPath "$base\finish-setup.exe")) `
    'it leaves the runtime for the first use of Locker'
$waiting=(Get-Content -LiteralPath $note -Raw).Trim()
Write-Host "  the runtime waits for: $waiting"

if ($waiting -eq 'runtime') {
    # WSL2 is on here, so do what opening Locker does. Windows may greet the
    # first use of WSL2 with a window of its own now. That is no longer during
    # an install.
    & "$base\finish-setup.exe" --finish
    Confirm-That ($LASTEXITCODE -eq 0) 'the first use of Locker sets up the runtime'
    Confirm-That (!(Test-Path -LiteralPath $note) -and (Test-Path -LiteralPath "$base\guest\ext4.vhdx")) 'the runtime is there'
    # Let that greeting settle, so that it is not taken for a window of the update.
    Start-Sleep -Seconds 15
    Install-Silently 'a store update of an installation that has its runtime'
    Confirm-That (!(Test-Path -LiteralPath $note) -and @(Get-Entries | Where-Object {$_.Key -notin $before.Key}).Count -eq 1) `
        'the update keeps the runtime and the one entry'
} else {
    Write-Host 'WSL2 is off on this machine, so the first use of Locker is not rehearsed here.'
}
Write-Host 'Store install: all checks passed.'
$global:LASTEXITCODE=0
