#Requires -Version 7.2
# Cross-build the archive and cache tests. Run them in WSL as the unprivileged user.
[CmdletBinding()]
param()
$ErrorActionPreference='Stop'
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    . (Join-Path $PSScriptRoot 'cross-linux.ps1')
    $build = cargo test --no-run --locked --release --target x86_64-unknown-linux-musl -p locker-images --lib --message-format=json-render-diagnostics
    if ($LASTEXITCODE -ne 0) { throw 'Linux test build failed' }
    $test = $build | ForEach-Object { $_ | ConvertFrom-Json } |
        Where-Object { $_.reason -eq 'compiler-artifact' -and $_.profile.test -and $_.executable } |
        Select-Object -First 1 -ExpandProperty executable
    if (!$test) { throw 'Missing Linux test artifact' }
    $start = [Diagnostics.ProcessStartInfo]::new('wsl.exe')
    $start.UseShellExecute = $false
    $start.RedirectStandardInput = $true
    $script = 'set -eu; bin=$(mktemp); trap ''rm -f "$bin"'' EXIT; cat >"$bin"; chmod 700 "$bin"; "$bin"'
    foreach ($arg in @('-d','Locker','-u','locker','--cd','/','--exec','/bin/sh','-c',$script)) {
        $start.ArgumentList.Add($arg)
    }
    $stream = [IO.File]::OpenRead($test)
    try {
        $child = [Diagnostics.Process]::Start($start)
        try { $stream.CopyTo($child.StandardInput.BaseStream) }
        finally {
            $child.StandardInput.Close()
            $child.WaitForExit()
        }
        if ($child.ExitCode -ne 0) { throw 'Image tests failed' }
    } finally { $stream.Dispose() }
} finally { Pop-Location }
