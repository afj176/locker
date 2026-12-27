#Requires -Version 7.4
# Build the commit that becomes locker.wiki: the built website, plus the Windows
# installer of this release and of the few before it under download/v<version>/.
#
# The Microsoft Store only takes an installer address that serves the file
# itself, and GitHub release downloads redirect. A listing keeps pointing at an
# earlier release until the Store has certified a newer one, so the earlier
# files stay for a while.
#
# The commit has no parent. A branch that kept its history would keep every
# installer ever published. Prints the commit and changes no branch.
[CmdletBinding()]
param(
    # A worktree checked out at the commit the website is served from now.
    [Parameter(Mandatory)][string] $Site,
    # The built website.
    [Parameter(Mandatory)][string] $Dist,
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string] $Version,
    # The signed installer of this release.
    [Parameter(Mandatory)][string] $Installer,
    # How many releases keep their installer on the website, this one included.
    [ValidateRange(1, 20)][int] $Keep = 5
)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$name='locker-desktop-windows-x86_64.exe'
$Installer=(Resolve-Path -LiteralPath $Installer).Path
if (Test-Path -LiteralPath (Join-Path $Dist 'download')) {throw 'The built website already has a download folder'}

$base=git -C $Site rev-parse HEAD
$earlier=@(git -C $Site ls-tree -r --name-only $base -- download |
    Where-Object {$_ -match "^download/v(\d+\.\d+\.\d+)/$([regex]::Escape($name))$" -and [version]$Matches[1] -lt [version]$Version} |
    Sort-Object {[version]($_ -split '/')[1].Substring(1)} -Descending |
    Select-Object -First ($Keep - 1))

git -C $Site rm -qr -- . | Out-Host
Copy-Item -Path (Join-Path $Dist '*') -Recurse -Force -Destination $Site
foreach ($path in $earlier) {git -C $Site checkout -q $base -- $path | Out-Host}
$folder=Join-Path $Site "download/v$Version"
New-Item -ItemType Directory -Force -Path $folder | Out-Null
Copy-Item -LiteralPath $Installer -Destination (Join-Path $folder $name)

git -C $Site add -f -- . | Out-Host
git -C $Site diff --cached --check | Out-Host
$tree=git -C $Site write-tree
$commit=git -C $Site commit-tree $tree -m "Publish Locker Desktop $Version"
if ($commit -notmatch '^[0-9a-f]{40,64}$') {throw 'git made no commit'}

# The website must hand out the exact signed file, and the earlier ones unchanged.
if ((git -C $Site rev-parse "${commit}:download/v$Version/$name") -cne (git -C $Site hash-object --no-filters -- $Installer)) {
    throw 'The website copy of the installer differs from the release'
}
foreach ($path in $earlier) {
    if ((git -C $Site rev-parse "${commit}:$path") -cne (git -C $Site rev-parse "${base}:$path")) {throw "$path changed"}
}
$kept=@(git -C $Site ls-tree -r --name-only $commit -- download)
if ($kept.Count -ne $earlier.Count + 1) {throw 'Unexpected files under download'}
Write-Host "Website commit $commit carries $($kept.Count) installer(s): $(($kept | ForEach-Object {($_ -split '/')[1]}) -join ', ')"
$commit
