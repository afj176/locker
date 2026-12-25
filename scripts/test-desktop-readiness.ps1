#Requires -Version 7.4
# Local validation only. No signing, publishing, installation or guest replacement.
[CmdletBinding()]
param(
    [switch] $CheckTargets,
    [switch] $TestGuest
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$oldCli = $env:LOCKER_TEST_CLI
$oldUpdate = $env:LOCKER_NO_UPDATE
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    $env:LOCKER_NO_UPDATE = '1'
    cargo fmt --all -- --check
    cargo fmt --manifest-path desktop/Cargo.toml -- --check
    cargo clippy --locked --release -p locker --bin locker -- -D warnings
    cargo clippy --locked --release --manifest-path desktop/Cargo.toml --all-targets -- -D warnings
    cargo test --locked --release --workspace
    cargo test --locked --release --manifest-path desktop/Cargo.toml
    cargo test --locked --release --manifest-path desktop/Cargo.toml idle_schedule_cost -- --ignored --nocapture
    node website/build.mjs
    $tests = (Get-ChildItem -File desktop/tests/*.mjs).FullName
    node --test $tests website/test.mjs
    if ($CheckTargets) {
        & ./scripts/package-desktop.ps1 -CheckTargets
    }
    & ./scripts/desktop.ps1 -BuildOnly
    if ($TestGuest) {
        $env:LOCKER_TEST_CLI = (Resolve-Path target/locker-desktop/locker.exe).Path
        # Exclude remote integration tests. They need a separate disposable lab.
        cargo test --locked --release --manifest-path desktop/Cargo.toml bridge::runtime_test:: -- --ignored --nocapture
    }
    Write-Output 'Desktop readiness checks passed.'
} finally {
    $env:LOCKER_TEST_CLI = $oldCli
    $env:LOCKER_NO_UPDATE = $oldUpdate
    Pop-Location
}
