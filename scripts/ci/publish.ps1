#Requires -Version 7.4
# Runs only in the protected publishing environment after a reviewed main push.
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$version=$env:VERSION
$dir='target/publish'
$tag="v$version"
$repo='afj176/locker'
if ($env:GITHUB_EVENT_NAME -cne 'push' -or $env:GITHUB_REF -cne 'refs/heads/main' -or
    $env:GITHUB_REPOSITORY -cne $repo -or $env:ALLOW_PUBLISH -cne 'true' -or
    $env:PREVIOUS -cnotmatch '^v\d+\.\d+\.\d+$' -or (git rev-parse HEAD) -cne $env:GITHUB_SHA) {
    throw 'Publishing is disabled or checkout does not match the protected main push'
}
function Assert-ReleaseHead {
    if ((gh api "repos/$repo/releases/latest" --jq .tag_name) -cne $env:PREVIOUS) {throw 'Latest release changed'}
    if ((gh api "repos/$repo/commits/main" --jq .sha) -cne $env:GITHUB_SHA) {throw 'main advanced. Review the newer merge.'}
}
function Assert-Assets($release,[bool]$draft) {
    if ($release.draft -ne $draft -or $release.prerelease -or $release.tag_name -cne $tag -or $release.assets.Count -ne $files.Count) {throw 'Unexpected GitHub release metadata'}
    foreach ($f in $files) {
        $a=@($release.assets|Where-Object name -CEQ (Split-Path $f -Leaf))
        if ($a.Count -ne 1 -or $a[0].state -ne 'uploaded' -or $a[0].size -ne (Get-Item -LiteralPath $f).Length -or
            $a[0].digest -ne "sha256:$((Get-FileHash -LiteralPath $f).Hash)") {throw "GitHub asset mismatch for $f"}
    }
}
Assert-ReleaseHead
. "$PSScriptRoot/trust.ps1"
$pin=Get-LockerDesktopTrust $version
if (!$pin.Cloud -or [version]$env:PREVIOUS.Substring(1) -lt [version]$pin.Bridge -or
    [version]$version -le [version]$env:PREVIOUS.Substring(1)) {throw 'Publish the reviewed transition first'}
./scripts/verify-desktop.ps1 -Directory $dir -IncludeNodes
$envelope=Get-Content "$dir/locker-desktop-v2.json" -Raw | ConvertFrom-Json
$manifest=[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($envelope.payload)) | ConvertFrom-Json -AsHashtable
# Seven installers, four Linux packages and two node archives.
if ($manifest.version -cne $version -or $manifest.files.Count -ne 13) {throw 'Wrong signed version or asset count'}
./scripts/ci/authenticode.ps1 -Files @("$dir/locker-desktop-windows-x86_64.exe")
# Earlier clients hard-code both legacy URLs. Do not redirect them to a new signer.
# locker-release.json is the manifest of the standalone CLI's own channel. Only
# the standalone CLI 0.2.2 reads it, so it travels with every release as it is,
# also after it expires: then 0.2.2 reports that, and nothing else changes. The
# installers it names stay on the release of its version.
gh release download $env:PREVIOUS -p locker-release.json -p locker-desktop-release.json -D $dir
./scripts/verify-release.ps1 -ManifestOnly -AllowExpired -Directory $dir
Assert-LockerBridge "$dir/locker-desktop-release.json" $pin.Bridge
$files=@("$dir/locker-release.json","$dir/locker-desktop-release.json","$dir/locker-desktop-v2.json","$dir/SHA256SUMS-desktop")
foreach ($name in $manifest.files.Keys) { $files+="$dir/$name"; $files+="$dir/$name.sig" }
if ((Get-ChildItem -Force $dir).Count -ne $files.Count) {throw 'Unexpected release assets'}
# stamp prints every file it rewrote. The commit below takes exactly those.
$stamped=@(python scripts/ci/release.py stamp $version)
if (!$stamped) {throw 'stamp reported no files'}
# The install commands on the website fetch this release's packages and check
# them against the digests in the manifest verified above. installers prints
# the two files it wrote, and they belong in the same commit.
$installers=@(python scripts/ci/release.py installers $version "$dir/locker-desktop-v2.json")
if ($installers.Count -ne 2) {throw 'The install commands were not written'}
$stamped+=$installers
node website/build.mjs
node --test website/test.mjs
if ((Get-Content website/dist/CNAME -Raw).Trim() -cne 'locker.wiki') {throw 'Unexpected custom domain'}
# What the website serves must install this release, pinned by the signed digests.
$pins=@{'install.sh'=@('linux-x86_64.run','linux-aarch64.run','macos-x86_64.run','macos-aarch64.run');'install.ps1'=@('windows-x86_64.exe')}
foreach ($name in $pins.Keys) {
    $text=Get-Content "website/dist/$name" -Raw
    if ($text -cnotmatch "(?m)^\s*\`$?version ?= ?'?$([regex]::Escape($version))'?\r?`$") {throw "$name does not install Locker $version"}
    foreach ($package in $pins[$name]) {
        $digest=$manifest.files["locker-desktop-$package"].sha256
        if ($digest -cnotmatch '^[0-9a-f]{64}$' -or !$text.Contains($digest)) {throw "$name does not pin locker-desktop-$package"}
    }
}
git config user.name 'github-actions[bot]'
git config user.email '41898282+github-actions[bot]@users.noreply.github.com'
git add -u -- $stamped
git diff --cached --check
# A stamped file left out of this commit keeps its old version on main and stops the next release.
$staged=@(git diff --cached --name-only)
if (!$staged -or (Compare-Object $stamped $staged -CaseSensitive)) {throw 'The release commit does not hold exactly the stamped files'}
git commit -m "Release Locker Desktop $version"
$revision=git rev-parse HEAD
git fetch --no-tags origin gh-pages
git worktree add --detach target/site FETCH_HEAD
$pages=git -C target/site rev-parse HEAD
# The website also serves the Windows installer, for the Microsoft Store. Each
# publish is one commit without a parent, so the branch does not keep every
# installer ever published. The push below refuses a branch that moved since.
$site=@(./scripts/ci/site-commit.ps1 -Site target/site -Dist website/dist -Version $version -Installer "$dir/locker-desktop-windows-x86_64.exe")[-1]
if ($site -notmatch '^[0-9a-f]{40,64}$') {throw 'No website commit'}
if (git ls-remote origin "refs/tags/$tag" "refs/heads/release-sync/$tag") {throw 'Tag or version branch exists'}
Assert-ReleaseHead
git tag $tag
git push --atomic origin "refs/tags/$tag" "HEAD:refs/heads/release-sync/$tag"
gh release create $tag --title "Locker Desktop $version" --draft --verify-tag --generate-notes --notes-start-tag $env:PREVIOUS @files
$id=gh release view $tag --json databaseId --jq .databaseId
if ($id -notmatch '^\d+$') {throw 'Draft lookup failed'}
Assert-Assets (gh api "repos/$repo/releases/$id" | ConvertFrom-Json) $true
Assert-ReleaseHead
if ((gh api "repos/$repo/git/refs/tags/$tag" --jq .object.sha) -cne $revision) {throw 'Tag changed'}
gh release edit $tag --draft=false --latest
Assert-Assets (gh api "repos/$repo/releases/latest" | ConvertFrom-Json) $false
git -C target/site push "--force-with-lease=refs/heads/gh-pages:$pages" origin "${site}:refs/heads/gh-pages"
# GITHUB_TOKEN pushes do not trigger the legacy Pages build automatically.
gh api --method POST "repos/$repo/pages/builds" --silent
# The sync job opens the pull request for this branch. The link is for the day it cannot.
"The version-only changes are on [release-sync/$tag](https://github.com/$repo/compare/main...release-sync/$tag?expand=1). The sync job opens their pull request. Leave it unlabeled." >> $env:GITHUB_STEP_SUMMARY
for ($i=0; $i -lt 36; $i++) {
    $build=gh api "repos/$repo/pages/builds/latest" |ConvertFrom-Json
    if ($build.commit -eq $site -and $build.status -eq 'built') {
        $html=(Invoke-WebRequest "https://locker.wiki/?release=$tag").Content
        if ($html.Contains("/download/$tag/locker-desktop-windows-x86_64.exe") -and
            $html.Contains("/download/$tag/locker-desktop-macos-aarch64.pkg") -and
            $html.Contains("/download/$tag/locker-desktop-macos-x86_64.pkg")) {return}
    }
    Start-Sleep -Seconds 5
}
throw 'Release live, check the Pages deployment separately'
