#Requires -Version 7.4
# Write the three winget manifest files for one published Locker Desktop
# release. Check them with: winget validate --manifest <folder>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string] $Version,
    # A local copy of the published installer. Without it the hash comes from
    # the release's SHA256SUMS-desktop file through the GitHub CLI.
    [string] $Installer,
    # winget needs a license name. Change this once the project has a license.
    [string] $License = 'Proprietary',
    [string] $Output
)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$root=Split-Path -Parent $PSScriptRoot
$id='Locker.LockerDesktop'
$file='locker-desktop-windows-x86_64.exe'
if ($Installer) {
    $hash=(Get-FileHash -LiteralPath $Installer -Algorithm SHA256).Hash
} else {
    $sums=gh release download "v$Version" --repo afj176/locker --pattern SHA256SUMS-desktop --output -
    $line=@($sums) -match "\s\*?$([regex]::Escape($file))$" | Select-Object -First 1
    if (!$line) {throw "SHA256SUMS-desktop for v$Version does not list $file"}
    $hash=($line -split '\s+')[0].ToUpperInvariant()
}
if ($hash -notmatch '^[0-9A-F]{64}$') {throw 'Unexpected installer hash'}
if (!$Output) {$Output=Join-Path $root "target/winget/manifests/l/Locker/LockerDesktop/$Version"}
New-Item -ItemType Directory -Force -Path $Output | Out-Null
$schema='1.28.0'
$files=@{
"$id.yaml"=@"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.version.$schema.schema.json
PackageIdentifier: $id
PackageVersion: $Version
DefaultLocale: en-US
ManifestType: version
ManifestVersion: $schema
"@
"$id.installer.yaml"=@"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.installer.$schema.schema.json
PackageIdentifier: $id
PackageVersion: $Version
Platform:
- Windows.Desktop
MinimumOSVersion: 10.0.19041.0
InstallerType: exe
Scope: user
InstallModes:
- interactive
- silent
InstallerSwitches:
  Silent: --install-only
  SilentWithProgress: --install-only
UpgradeBehavior: install
Commands:
- locker
ProductCode: LockerDesktop
AppsAndFeaturesEntries:
- DisplayName: Locker Desktop
  Publisher: Locker
  ProductCode: LockerDesktop
Installers:
- Architecture: x64
  InstallerUrl: https://github.com/afj176/locker/releases/download/v$Version/$file
  InstallerSha256: $hash
ManifestType: installer
ManifestVersion: $schema
"@
"$id.locale.en-US.yaml"=@"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.defaultLocale.$schema.schema.json
PackageIdentifier: $id
PackageVersion: $Version
PackageLocale: en-US
Publisher: Locker
PublisherUrl: https://locker.wiki/
PublisherSupportUrl: https://github.com/afj176/locker/issues
PackageName: Locker Desktop
PackageUrl: https://locker.wiki/
License: $License
ShortDescription: Run containers on your machine with Locker's own lightweight runtime.
Description: |-
  Locker Desktop runs locker.toml and Docker Compose projects without Docker.
  It needs the Windows Subsystem for Linux (WSL2) and sets up a private
  Locker-Runtime distribution. Turning WSL2 on for the first time can ask for
  administrator approval and a restart. The Locker command line is included.
Moniker: locker-desktop
Tags:
- compose
- containers
- developer-tools
- wsl
ReleaseNotesUrl: https://github.com/afj176/locker/releases/tag/v$Version
ManifestType: defaultLocale
ManifestVersion: $schema
"@
}
foreach ($name in $files.Keys) {
    [IO.File]::WriteAllText((Join-Path $Output $name), $files[$name].Replace("`r",'') + "`n")
}
Write-Host "Wrote $($files.Count) manifest files to $Output"
