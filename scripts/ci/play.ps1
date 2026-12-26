#Requires -Version 7.4
# Upload one signed Android App Bundle to a Google Play track. Google Play only
# accepts this for an app whose first bundle was uploaded by hand in the Play
# Console. PLAY_SERVICE_ACCOUNT_JSON holds the service account's key file text.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Bundle,
    [ValidatePattern('^[a-z][a-z0-9_.]*$')][string] $Package = 'wiki.locker.remote',
    # internal, alpha (closed testing), beta (open testing) or production.
    [ValidatePattern('^[A-Za-z0-9:_ -]+$')][string] $Track = 'internal',
    # An app that has never passed review accepts only draft releases.
    [ValidateSet('completed','draft')][string] $Status = 'completed',
    # A stand-in address for tests.
    [string] $Api = 'https://androidpublisher.googleapis.com'
)
$ErrorActionPreference='Stop'
if (!$env:PLAY_SERVICE_ACCOUNT_JSON) {throw 'Set PLAY_SERVICE_ACCOUNT_JSON'}
$Bundle=(Resolve-Path -LiteralPath $Bundle).Path
$account=$env:PLAY_SERVICE_ACCOUNT_JSON | ConvertFrom-Json
if (!$account.client_email -or !$account.private_key -or !$account.token_uri) {throw 'PLAY_SERVICE_ACCOUNT_JSON is not a service account key'}

# Trade a statement signed with the service account's key for a short-lived token.
$encode={param([byte[]] $bytes) [Convert]::ToBase64String($bytes).TrimEnd('=').Replace('+','-').Replace('/','_')}
$now=[DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
$claims=[ordered]@{iss=$account.client_email; scope='https://www.googleapis.com/auth/androidpublisher'
    aud=$account.token_uri; iat=$now; exp=$now+600}
$signed=(& $encode ([Text.Encoding]::UTF8.GetBytes('{"alg":"RS256","typ":"JWT"}'))) + '.' +
    (& $encode ([Text.Encoding]::UTF8.GetBytes(($claims | ConvertTo-Json -Compress))))
$key=[Security.Cryptography.RSA]::Create()
try {
    $key.ImportFromPem($account.private_key)
    $signature=$key.SignData([Text.Encoding]::ASCII.GetBytes($signed),
        [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pkcs1)
} finally {$key.Dispose()}
$token=(Invoke-RestMethod -Method Post -Uri $account.token_uri -Body @{
    grant_type='urn:ietf:params:oauth:grant-type:jwt-bearer'; assertion="$signed.$(& $encode $signature)"}).access_token
if (!$token) {throw 'Google sign-in returned no token'}

function Play([string] $Method, [string] $Path, [hashtable] $More = @{}) {
    try {Invoke-RestMethod -Method $Method -Uri "$Api$Path" -Headers @{Authorization="Bearer $token"} @More}
    catch {throw "Google Play refused $Method ${Path}: $($_.ErrorDetails.Message ?? $_.Exception.Message)"}
}
$app="androidpublisher/v3/applications/$Package"
$edit=(Play POST "/$app/edits").id
if (!$edit) {throw 'Google Play opened no edit'}
$code=(Play POST "/upload/$app/edits/$edit/bundles?uploadType=media" @{
    InFile=$Bundle; ContentType='application/octet-stream'; TimeoutSec=900}).versionCode
if (!$code) {throw 'Google Play returned no version code for the bundle'}
$release=@{track=$Track; releases=@(@{versionCodes=@("$code"); status=$Status})} | ConvertTo-Json -Depth 5 -Compress
Play PUT "/$app/edits/$edit/tracks/$([uri]::EscapeDataString($Track))" @{Body=$release; ContentType='application/json'} | Out-Null
Play POST "/$app/edits/${edit}:commit" | Out-Null
$text="Uploaded $Package build $code to the $Track track as $Status."
Write-Host $text
if ($env:GITHUB_STEP_SUMMARY) {"### Google Play`n$text" >> $env:GITHUB_STEP_SUMMARY}
