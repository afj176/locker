#Requires -Version 7.4
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$version=$env:VERSION
$dir='target/publish'
$tag="v$version"
if ((gh api repos/afj176/locker/releases/latest --jq .tag_name) -cne $env:PREVIOUS) {throw 'Latest release changed during signing'}
if ((gh api repos/afj176/locker/commits/main --jq .sha) -cne $env:GITHUB_SHA) {throw 'main advanced. Review before releasing a newer merge.'}
./scripts/verify-desktop.ps1 -Directory $dir -IncludeNodes
$envelope=Get-Content "$dir/locker-desktop-release.json" -Raw | ConvertFrom-Json
$manifest=[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($envelope.payload)) | ConvertFrom-Json -AsHashtable
if ($manifest.version -cne $version -or $manifest.files.Count -ne 7) {throw 'Wrong signed version or asset count'}
if ((Get-AuthenticodeSignature "$dir/locker-desktop-windows-x86_64.exe").Status -ne 'Valid') {throw 'Invalid Windows signature'}
gh release download $env:PREVIOUS -p locker-release.json -D $dir
./scripts/verify-release.ps1 -ManifestOnly -Directory $dir
$files=@("$dir/locker-release.json","$dir/locker-desktop-release.json","$dir/SHA256SUMS-desktop")
foreach ($name in $manifest.files.Keys) { $files+="$dir/$name"; $files+="$dir/$name.sig" }
if ((Get-ChildItem -Force $dir).Count -ne $files.Count) {throw 'Unexpected release assets'}
# A release-only commit keeps the tag reproducible without writing to protected main.
python scripts/ci/release.py stamp $version
git config user.name 'github-actions[bot]'
git config user.email '41898282+github-actions[bot]@users.noreply.github.com'
git add -u -- Cargo.toml Cargo.lock desktop/Cargo.toml desktop/Cargo.lock website/src/ui.mjs README.md docs
git commit -m "Release Locker Desktop $version"
git tag $tag
git push origin "refs/tags/$tag"
gh release create $tag --verify-tag --generate-notes --latest @files
