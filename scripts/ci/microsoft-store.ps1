#Requires -Version 7.4
# Point the Microsoft Store listing for Locker Desktop at one published release
# and send it for certification. The Store API cannot create a listing: reserve
# the name and make the first submission by hand in Partner Center. This script
# keeps every setting of that submission and replaces only the installer address.
#
# There is no stored secret. GitHub vouches for the job, and Microsoft swaps that
# for a Store token: the Entra application trusts this repository's `stores`
# environment. The job needs `id-token: write`.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string] $Version,
    # How long to wait for the Store to accept the new address before giving up.
    [int] $WaitSeconds = 900,
    [int] $PollSeconds = 15,
    # Stand-in addresses for tests.
    [string] $Api = 'https://api.store.microsoft.com',
    [string] $Login = 'https://login.microsoftonline.com',
    [string] $Site = 'https://locker.wiki'
)
$ErrorActionPreference='Stop'
foreach ($name in 'MSSTORE_TENANT_ID','MSSTORE_CLIENT_ID','MSSTORE_SELLER_ID','MSSTORE_PRODUCT_ID') {
    if (![Environment]::GetEnvironmentVariable($name)) {throw "Set $name"}
}
if (!$env:ACTIONS_ID_TOKEN_REQUEST_URL -or !$env:ACTIONS_ID_TOKEN_REQUEST_TOKEN) {
    throw 'Run this from a GitHub job that has id-token: write'
}
# The Store needs the Installed apps entry that setup writes only after 0.2.17.
if ([version]$Version -le [version]'0.2.17') {throw 'The Microsoft Store needs a release after 0.2.17'}
# The Store only takes an address that serves the installer itself. A GitHub
# release download redirects, so each release also puts the file on the website.
$address="$Site/download/v$Version/locker-desktop-windows-x86_64.exe"
try {$served=(Invoke-WebRequest -Method Head -Uri $address -MaximumRedirection 0 -SkipHttpErrorCheck -ErrorAction Ignore).StatusCode}
catch {$served=$_.Exception.Message}
if ($served -ne 200) {throw "The website does not serve $address itself ($served). The Store would refuse it."}

$proof=(Invoke-RestMethod -Uri "$($env:ACTIONS_ID_TOKEN_REQUEST_URL)&audience=$([uri]::EscapeDataString('api://AzureADTokenExchange'))" `
    -Headers @{Authorization="Bearer $($env:ACTIONS_ID_TOKEN_REQUEST_TOKEN)"}).value
if (!$proof) {throw 'GitHub returned no identity token'}
$token=(Invoke-RestMethod -Method Post -Uri "$Login/$($env:MSSTORE_TENANT_ID)/oauth2/v2.0/token" `
    -ContentType 'application/x-www-form-urlencoded; charset=utf-8' -Body @{
        grant_type='client_credentials'; client_id=$env:MSSTORE_CLIENT_ID
        client_assertion_type='urn:ietf:params:oauth:client-assertion-type:jwt-bearer'; client_assertion=$proof
        scope='https://api.store.microsoft.com/.default'}).access_token
if (!$token) {throw 'Microsoft sign-in returned no token'}
function Store([string] $Method, [string] $Path, $Body) {
    $request=@{Method=$Method; Uri="$Api$Path"; Headers=@{
        Authorization="Bearer $token"; 'X-Seller-Account-Id'=$env:MSSTORE_SELLER_ID}}
    if ($null -ne $Body) {
        $request.Body=[Text.Encoding]::UTF8.GetBytes(($Body | ConvertTo-Json -Depth 10 -Compress))
        $request.ContentType='application/json; charset=utf-8'
    }
    try {$reply=Invoke-RestMethod @request}
    catch {throw "The Store refused $Method ${Path}: $($_.ErrorDetails.Message ?? $_.Exception.Message)"}
    foreach ($note in @($reply.errors | Where-Object {$_})) {Write-Host "Store $($note.code) [$($note.target)]: $($note.message)"}
    if (!$reply.isSuccess) {throw "The Store refused $Method $Path"}
    $reply.responseData
}
function Done([string] $Text) {
    Write-Host $Text
    if ($env:GITHUB_STEP_SUMMARY) {"### Microsoft Store`n$Text" >> $env:GITHUB_STEP_SUMMARY}
}

$product="/submission/v1/product/$($env:MSSTORE_PRODUCT_ID)"
$busy=(Store GET "$product/status").ongoingSubmissionId
$packages=@((Store GET "$product/packages").packages | Where-Object {$_})
if (!$packages.Count) {throw 'The listing has no installer yet. Make the first submission by hand in Partner Center.'}
$current=!($packages | Where-Object {$_.packageUrl -ne $address})
if ($busy) {
    if ($current) {Done "Locker Desktop $Version is already in certification (submission $busy)."; return}
    throw "Submission $busy is still in certification. Send $Version again once it finishes."
}
if (!$current) {
    $next=@($packages | ForEach-Object {
        $package=[ordered]@{}
        foreach ($field in $_.PSObject.Properties) {
            if ($field.Name -ne 'packageId' -and $null -ne $field.Value) {$package[$field.Name]=$field.Value}
        }
        $package.packageUrl=$address
        $package
    })
    Store PUT "$product/packages" @{packages=$next} | Out-Null
    Store POST "$product/packages/commit" | Out-Null
}
$deadline=(Get-Date).AddSeconds($WaitSeconds)
while (!(Store GET "$product/status").isReady) {
    if ((Get-Date) -gt $deadline) {throw 'The Store did not finish checking the installer in time. Run this again later.'}
    Start-Sleep -Seconds $PollSeconds
}
$sent=Store POST "$product/submit"
$state=(Store GET "$product/submission/$($sent.submissionId)/status").publishingStatus
Done "Sent Locker Desktop $Version for certification (submission $($sent.submissionId), $state). Partner Center shows the result."
