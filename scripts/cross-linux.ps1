# Dot-source for Linux builds on Windows. Zig compiles ring's C/assembly only.
$ErrorActionPreference = 'Stop'
$tools = Join-Path (Split-Path -Parent $PSScriptRoot) 'target\tools'
$version = 'zig-x86_64-windows-0.15.2'
$archive = Join-Path $tools "$version.zip"
$zig = Join-Path $tools "$version\zig.exe"
if (!(Test-Path -LiteralPath $zig)) {
    New-Item -ItemType Directory -Path $tools -Force | Out-Null
    if (!(Test-Path -LiteralPath $archive)) {
        Invoke-WebRequest -Uri "https://ziglang.org/download/0.15.2/$version.zip" -OutFile $archive
    }
    if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne '3a0ed1e8799a2f8ce2a6e6290a9ff22e6906f8227865911fb7ddedc3cc14cb0c') {
        throw "Checksum mismatch for $archive"
    }
    tar.exe -xf $archive -C $tools
    if ($LASTEXITCODE -ne 0) { throw 'Zig extraction failed.' }
}
$env:LOCKER_ZIG = $zig
$env:ZIG_GLOBAL_CACHE_DIR = Join-Path $tools 'cache'
$env:CC_x86_64_unknown_linux_musl = Join-Path $PSScriptRoot 'musl-cc.cmd'
$env:AR_x86_64_unknown_linux_musl = Join-Path $PSScriptRoot 'musl-ar.cmd'
$env:CC_aarch64_unknown_linux_musl = Join-Path $PSScriptRoot 'musl-arm-cc.cmd'
$env:AR_aarch64_unknown_linux_musl = Join-Path $PSScriptRoot 'musl-ar.cmd'
