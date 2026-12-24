#Requires -Version 7.4
# Run on a clean Windows test account. Keeps the installed package for inspection.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = Split-Path -Parent $PSScriptRoot
$installer = Join-Path $root 'target\dist\locker-windows-x86_64.exe'
$cli = Join-Path $env:LOCALAPPDATA 'Locker\package\bin\locker.exe'
$name = "unpack$PID"
$dir = Join-Path $root "target\package\smoke projects\$name"
New-Item -ItemType Directory -Path $dir -Force | Out-Null
$file = Join-Path $dir 'locker.toml'
$spec = Get-Content -LiteralPath "$root\packaging\smoke\locker.toml" -Raw
$limits = @'
[web]
memory_mb = 64
cpus = 0.5
pids = 32
'@
Set-Content -LiteralPath $file -Value $spec.Replace('[web]', $limits)
try {
    & $installer --no-path $file
    $status = & $cli ps -p $name
    if (!($status -match 'running.*0\.50.*64\.0.*32.*\+egress')) { throw "Expected resource controls and egress. $status" }
    $body = Invoke-RestMethod 'http://127.0.0.1:18091/' -TimeoutSec 5
    if ($body.Trim() -ne 'Locker unpacked') { throw "Unexpected HTTP response" }
    $repeat = & $installer --no-path $file
    if (!($repeat -match 'unchanged\s+web')) { throw "Installer replaced the worker" }
    & $cli down -p $name
    & $cli up --pull never -f $file
    & $cli ps -p $name
} finally {
    if (Test-Path -LiteralPath $cli) { & $cli down -p $name }
}
