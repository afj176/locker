#Requires -Version 7.4
# Offer one published Locker Desktop release to winget. Writes the manifests,
# checks them where winget is installed, then opens a pull request against
# microsoft/winget-pkgs from the token owner's fork. Sending the same release
# twice changes nothing.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string] $Version,
    # A local copy of the installer. Without it the hash comes from the release.
    [string] $Installer,
    # Write and check the manifests, then stop before contacting GitHub.
    [switch] $DryRun,
    # A stand-in address for tests.
    [string] $Api = 'https://api.github.com'
)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$id='Locker.LockerDesktop'
$upstream='microsoft/winget-pkgs'
$folder='manifests/l/Locker/LockerDesktop'
# Setup writes the Installed apps entry that winget matches on only after 0.2.17.
if ([version]$Version -le [version]'0.2.17') {throw 'winget needs a release after 0.2.17'}

$work=Join-Path ([IO.Path]::GetTempPath()) "locker-winget-$Version-$PID"
$manifest=@{Version=$Version; Output=$work}
if ($Installer) {$manifest.Installer=$Installer}
& "$PSScriptRoot/../winget-manifest.ps1" @manifest
$validated=$false
if (Get-Command winget -ErrorAction SilentlyContinue) {
    # A winget older than the manifests' schema passes them with a warning about
    # the schema header, and reports that warning as an exit code of its own.
    $PSNativeCommandUseErrorActionPreference=$false
    winget validate --manifest $work | Out-Host
    $PSNativeCommandUseErrorActionPreference=$true
    if ($LASTEXITCODE -notin 0, -1978335192) {throw "winget refused the manifests (exit code $LASTEXITCODE)"}
    # A GitHub step ends with the last program's exit code, so the warning's code must not stay behind.
    $global:LASTEXITCODE=0
    $validated=$true
} else {
    Write-Host 'winget is not installed here, so the manifests were not validated before sending.'
}
if ($DryRun) {Write-Host "Dry run. Manifests are in $work"; return}
$files=@(Get-ChildItem -LiteralPath $work -File | Sort-Object Name | ForEach-Object {
    @{path="$folder/$Version/$($_.Name)"; mode='100644'; type='blob'; content=[IO.File]::ReadAllText($_.FullName)}
})
Remove-Item -LiteralPath $work -Recurse -Force
if ($files.Count -ne 3) {throw 'Expected three manifest files'}

$token=$env:WINGET_TOKEN
if (!$token) {throw 'Set WINGET_TOKEN to a classic personal access token with the public_repo scope'}
function Call([string] $Method, [string] $Path, $Body, [switch] $Missing) {
    $request=@{Method=$Method; Uri="$Api$Path"; Headers=@{
        Authorization="Bearer $token"; Accept='application/vnd.github+json'
        'X-GitHub-Api-Version'='2022-11-28'; 'User-Agent'='locker-release'}}
    if ($null -ne $Body) {
        $request.Body=[Text.Encoding]::UTF8.GetBytes(($Body | ConvertTo-Json -Depth 8 -Compress))
        $request.ContentType='application/json; charset=utf-8'
    }
    try {Invoke-RestMethod @request}
    catch {
        if ($Missing -and $_.Exception.Response.StatusCode.value__ -eq 404) {return $null}
        throw "GitHub refused $Method ${Path}: $($_.ErrorDetails.Message ?? $_.Exception.Message)"
    }
}
function Done([string] $Text) {
    Write-Host $Text
    if ($env:GITHUB_STEP_SUMMARY) {"### winget`n$Text" >> $env:GITHUB_STEP_SUMMARY}
}

$me=(Call GET '/user').login
$base=(Call GET "/repos/$upstream").default_branch
if (Call GET "/repos/$upstream/contents/$folder/${Version}?ref=$base" -Missing) {
    Done "winget already lists $id $Version."; return
}
$search=[uri]::EscapeDataString("repo:$upstream is:pr is:open in:title $id")
$open=@((Call GET "/search/issues?q=$search").items | Where-Object {$_})
$mine=$open | Where-Object {$_.title -match "\b$([regex]::Escape($Version))\b"} | Select-Object -First 1
if ($mine) {Done "A pull request for $id $Version is already open: $($mine.html_url)"; return}
if ($open) {
    # An earlier version is still in review, which takes days for a new package.
    # Sending more would pile up, and failing would turn every release red until
    # then. So this release is left out, and the run says so.
    $text="winget is still reviewing $($open[0].html_url), so $id $Version was not sent. " +
        "Run Publish to stores for $Version once that pull request has merged."
    if ($env:GITHUB_ACTIONS) {Write-Host "::warning title=winget::$text"}
    Done $text; return
}

$fork="$me/winget-pkgs"
if (!(Call GET "/repos/$fork" -Missing)) {
    Call POST "/repos/$upstream/forks" @{default_branch_only=$true} | Out-Null
    for ($i=0; $i -lt 30 -and !(Call GET "/repos/$fork/git/ref/heads/$base" -Missing); $i++) {Start-Sleep -Seconds 5}
}
# A fork that is only behind still gives a clean pull request, so this may fail.
try {Call POST "/repos/$fork/merge-upstream" @{branch=$base} | Out-Null}
catch {Write-Host "Could not bring $fork up to date: $_"}
$head=(Call GET "/repos/$fork/git/ref/heads/$base").object.sha
$tree=(Call GET "/repos/$fork/git/commits/$head").tree.sha
$new=!(Call GET "/repos/$upstream/contents/${folder}?ref=$base" -Missing)
$title=$new ? "New package: $id version $Version" : "Update: $id to $Version"
$added=(Call POST "/repos/$fork/git/trees" @{base_tree=$tree; tree=$files}).sha
$commit=(Call POST "/repos/$fork/git/commits" @{message=$title; tree=$added; parents=@($head)}).sha
$branch="$id-$Version"
if (Call GET "/repos/$fork/git/ref/heads/$branch" -Missing) {
    Call PATCH "/repos/$fork/git/refs/heads/$branch" @{sha=$commit; force=$true} | Out-Null
} else {
    Call POST "/repos/$fork/git/refs" @{ref="refs/heads/$branch"; sha=$commit} | Out-Null
}
$tick={param($yes) $yes ? 'x' : ' '}
$body=@"
## Description
Locker Desktop $Version. This adds the manifest for $id version $Version. Locker's release pipeline wrote it from the published, signed installer.

## Checklist
- [$(& $tick (!$new))] Signed the [Contributor License Agreement](https://cla.opensource.microsoft.com)
- [ ] Linked to an issue (if applicable)

## Manifest Checklist
- [x] Checked that there aren't other open [pull requests](https://github.com/$upstream/pulls) for the same manifest update/change
- [x] This PR only modifies one (1) manifest
- [$(& $tick $validated)] Validated manifest locally with ``winget validate --manifest <path>``
- [ ] Tested manifest locally with ``winget install --manifest <path>``
- [x] Manifest conforms to the 1.28 schema
"@
$pr=Call POST "/repos/$upstream/pulls" @{title=$title; head="${me}:$branch"; base=$base; body=$body.Replace("`r",''); maintainer_can_modify=$true}
Done "Opened $($pr.html_url)"
