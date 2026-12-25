#Requires -Version 7.2
# Build a local pair of matching host binaries. Only -Deploy touches the guest.
[CmdletBinding(DefaultParameterSetName='Open')]
param(
    [Parameter(Position=0,ParameterSetName='Open')][string] $Project,
    [Parameter(ParameterSetName='Demo')][switch] $Demo,
    [switch] $Deploy,
    [switch] $BuildOnly
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if ($Project) {
    $Project = (Resolve-Path -LiteralPath $Project).Path
}
function Copy-LockerDesktopBinary([string]$Source, [string]$Folder) {
    $destination = Join-Path $Folder (Split-Path -Leaf $Source)
    if (Test-Path -LiteralPath $destination) {
        if ((Get-FileHash -LiteralPath $Source).Hash -eq (Get-FileHash -LiteralPath $destination).Hash) {
            return
        }
        # A running CLI may still be serving a Windows port. Leave that image
        # available until the helper exits instead of terminating its project.
        if ((Split-Path -Leaf $Source) -eq 'locker.exe') {
            try {
                $probe = [IO.File]::Open($destination,'Open','ReadWrite','ReadWrite, Delete')
                $probe.Dispose()
            } catch [IO.IOException], [UnauthorizedAccessException] {
                Rename-Item -LiteralPath $destination -NewName ('locker-running-' + [guid]::NewGuid().ToString('N') + '.exe')
            }
        }
    }
    try {
        Copy-Item -LiteralPath $Source -Destination $destination -Force
    } catch [IO.IOException] {
        throw "Could not replace $destination. Close Locker Desktop and rerun the build. $($_.Exception.Message)"
    }
}
Push-Location $root
try {
    if ($Deploy) {
        & ./scripts/deploy.ps1
    } else {
        cargo build --locked --release -p locker
        if ($LASTEXITCODE) { throw 'CLI build failed.' }
    }
    cargo build --locked --release --features development --manifest-path desktop/Cargo.toml
    if ($LASTEXITCODE) { throw 'Desktop build failed.' }
    $bin = Join-Path $root 'target/locker-desktop'
    New-Item -ItemType Directory -Force -Path $bin | Out-Null
    Copy-LockerDesktopBinary 'desktop/target/release/locker-desktop.exe' $bin
    Copy-LockerDesktopBinary 'target/release/locker.exe' $bin
    $licenses = Join-Path $bin 'licenses'
    New-Item -ItemType Directory -Force -Path $licenses | Out-Null
    Copy-Item -Path 'desktop/ui/assets/*-LICENSE.txt' -Destination $licenses
    if ($Demo) {
        $example = Join-Path $bin 'mailroom'
        $Project = Join-Path $example 'locker.toml'
        if (!(Test-Path -LiteralPath $example)) {
            New-Item -ItemType Directory -Path $example | Out-Null
            foreach($asset in @('index.html','server.py','latch.svg')) {
                Copy-Item -LiteralPath "examples/counter/$asset" -Destination $example
            }
            (Get-Content examples/counter/locker.toml -Raw).Replace('8080:8000','18468:8000') |
                Set-Content -LiteralPath $Project -Encoding utf8 -NoNewline
        }
        if (!(Test-Path -LiteralPath $Project)) { throw "The existing mailroom directory lacks a locker.toml." }
    }
    $exe = Join-Path $bin 'locker-desktop.exe'
    if ($BuildOnly) { Write-Output $exe; return }
    $launch = @{ FilePath = $exe; WorkingDirectory = $bin }
    if ($Project) { $launch.ArgumentList = @('"' + $Project + '"') }
    Start-Process @launch
} finally {
    Pop-Location
}
