#Requires -Version 7.2
# Cross-compile and stream the static Linux binaries without mounting Windows drives.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$target = 'x86_64-unknown-linux-musl'
Push-Location $root
try {
    . (Join-Path $PSScriptRoot 'cross-linux.ps1')
    cargo build --locked --release -p locker-runtime -p locker-images --target $target
    if ($LASTEXITCODE -ne 0) { throw "Linux build failed." }
    # A running Windows port helper keeps its executable mapped. Preserve
    # that image under a unique name so Cargo can publish the next CLI.
    $cli = Join-Path $root 'target\release\locker.exe'
    $backup = $null
    if (Test-Path -LiteralPath $cli -PathType Leaf) {
        try {
            $probe = [IO.File]::Open($cli, 'Open', 'ReadWrite', 'ReadWrite, Delete')
            $probe.Dispose()
        } catch [IO.IOException], [UnauthorizedAccessException] {
            $name = 'locker-running-' + [guid]::NewGuid().ToString('N') + '.exe'
            $backup = Rename-Item -LiteralPath $cli -NewName $name -PassThru
        }
    }
    try {
        cargo build --locked --release -p locker
        if ($LASTEXITCODE -ne 0) { throw "Host CLI build failed." }
    } catch {
        if ($backup -and !(Test-Path -LiteralPath $cli)) {
            Rename-Item -LiteralPath $backup.FullName -NewName 'locker.exe'
        }
        throw
    }
    # Install only in Locker. No package index access on subsequent deployments.
    wsl.exe -d Locker -u root --cd / --exec /bin/sh -ec 'test -f /opt/locker/rootfs/etc/issue; if ! slirp4netns --help 2>&1 | grep -q tapfd; then apk add --no-cache slirp4netns; fi; slirp4netns --help 2>&1 | grep -q tapfd; test -c /dev/net/tun'
    if ($LASTEXITCODE -ne 0) { throw "Locker needs slirp4netns with tapfd support and /dev/net/tun." }
    foreach ($name in @('locker-runtime','locker-images','locker-project')) {
        $binary = Join-Path $root "target\$target\release\$name"
        $checksum = (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash.ToLowerInvariant()
        # A pre-v1 supervisor can still relaunch its children using the old wire format.
        $destination = if ($name -eq 'locker-runtime') { 'locker-runtime-v1' } else { $name }
        $install = 'set -eu; test -f /opt/locker/rootfs/etc/issue; cd /usr/local/bin; umask 022; cat > NAME.new; echo "HASH  NAME.new" | sha256sum -c -; chmod 0755 NAME.new; mv -f NAME.new NAME'
        $start = [Diagnostics.ProcessStartInfo]::new('wsl.exe')
        $start.UseShellExecute = $false
        $start.RedirectStandardInput = $true
        foreach ($arg in @('--distribution','Locker','--user','root','--cd','/','--exec','/bin/sh','-c',$install.Replace('HASH',$checksum).Replace('NAME',$destination))) {
            $start.ArgumentList.Add($arg)
        }
        $inputFile = [IO.File]::OpenRead($binary)
        try {
            $child = [Diagnostics.Process]::Start($start)
            try {
                $inputFile.CopyTo($child.StandardInput.BaseStream)
            } finally {
                $child.StandardInput.Close()
                $child.WaitForExit()
            }
            if ($child.ExitCode -ne 0) { throw "$name install failed." }
        } finally {
            $inputFile.Dispose()
        }
    }
    & .\target\release\locker.exe run --builtin echo 'Hello from inside the locker'
    if ($LASTEXITCODE -ne 0) { throw "The runtime failed its smoke test." }
    & .\target\release\locker.exe images
    if ($LASTEXITCODE -ne 0) { throw "Image manager failed its smoke test." }
} finally {
    Pop-Location
}
