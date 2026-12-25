# Local stubs for command shape and preview/apply checks
$ErrorActionPreference='Stop'
$fixture=[guid]::NewGuid().ToString()
$state=@{fic=0;assignments=0;variables=0}
$policy=Get-Content -Raw "$PSScriptRoot/../../packaging/desktop-trust.json" | ConvertFrom-Json
$rsa=[Security.Cryptography.RSA]::Create()
try {
    $size=0
    $rsa.ImportRSAPublicKey([Convert]::FromBase64String($policy.public_der),[ref]$size)
    $modulus=[Convert]::ToBase64String($rsa.ExportParameters($false).Modulus).Replace('+','-').Replace('/','_')
} finally {$rsa.Dispose()}
$status='Active'
function gh {
    if ($args[0] -eq "variable") {
        if ($VaultOnly -and $args[6] -ne 'locker-signing') {throw 'Unexpected Windows environment access'}
        if ($args[1] -ne 'set' -or $args[2] -notin 'SIGNING_ENDPOINT','SIGNING_ACCOUNT','SIGNING_PROFILE','AZURE_SUBSCRIPTION_ID','AZURE_TENANT_ID','AZURE_CLIENT_ID','LOCKER_VAULT_KEY_ID' -or $args[6] -notin 'windows-signing','locker-signing'){throw 'Unexpected variable write'}
        $state.variables++
        return
    }
    if ($args[1] -like '*/oidc/customization/sub') {return '{"use_default":true,"use_immutable_subject":true,"sub_claim_prefix":"repo:afj176@301960/locker@1510261451"}'}
    if ($args[1] -like '*/deployment-branch-policies') {return '{"total_count":1,"branch_policies":[{"name":"main","type":"branch"}]}'}
    if ($args[1] -like '*/environments/*') {return '{"can_admins_bypass":false,"protection_rules":[{"type":"required_reviewers","reviewers":[{"type":"User","reviewer":{"id":301960}}]}],"deployment_branch_policy":{"custom_branch_policies":true}}'}
    throw 'Unexpected GitHub request'
}
function Invoke-LockerAzureFixture {
    $cmd=$args -join ' '
    switch -Wildcard ($cmd) {
      'account show*' {return (@{id=$fixture;state='Enabled';tenantId='example'}|ConvertTo-Json)}
      'group show*' {return 'eastus'}
      'keyvault show*' {return '{"properties":{"enablePurgeProtection":true,"enableRbacAuthorization":true,"tenantId":"example"}}'}
      'keyvault key show*' {return (@{key=@{kid=$KeyId;kty='RSA';n=$modulus;e='AQAB';keyOps=@('sign')};attributes=@{enabled=$true;exportable=$false}}|ConvertTo-Json -Depth 5)}
      'rest --method get --uri */certificateProfiles/*' {if ($VaultOnly) {throw 'Unexpected profile lookup'};return (@{id=$certScope;properties=@{profileType='PublicTrust';status=$status;provisioningState='Succeeded'}}|ConvertTo-Json)}
      'rest --method get --uri */codeSigningAccounts/*' {if ($VaultOnly) {throw 'Unexpected account lookup'};return (@{id=$account;properties=@{accountUri='https://eus.codesigning.azure.net/';provisioningState='Succeeded'}}|ConvertTo-Json)}
      'role definition list*' {return '[{"permissions":[{"actions":[],"dataActions":["Microsoft.KeyVault/vaults/keys/sign/action"]}]}]'}
      'identity list*' {return '[]'}
      'identity create*' {if ($name -notin 'locker-publisher-ci','locker-vault-ci'){throw 'Unexpected identity'};return '{"tags":{"lockerPurpose":"release-oidc"},"principalId":"p","clientId":"client","tenantId":"example"}'}
      'identity federated-credential list*' {return '[]'}
      'role assignment list*' {if ($cmd -notlike '*--assignee-object-id p --fill-principal-name false --all*'){throw 'Unexpected directory query'};return '[]'}
      'role assignment create*' {if ($cmd -notmatch '/certificateProfiles/profile|/keys/release-v2'){throw 'Overbroad role'};$state.assignments++;return}
      'identity federated-credential create*' {if ($cmd -notmatch 'repo:afj176@301960/locker@1510261451:environment:(windows|locker)-signing'){throw 'Wrong subject'};$state.fic++;return}
      default {throw 'Unexpected Azure request'}
    }
}
$params=@{Subscription=$fixture;Group='locker';SigningAccount='account';SigningProfile='profile';Endpoint='https://eus.codesigning.azure.net';KeyId='https://test.vault.azure.net/keys/release-v2/0123456789abcdef0123456789abcdef';AzureCli='Invoke-LockerAzureFixture'}
& "$PSScriptRoot/configure-azure.ps1" @params
if ($state.fic+$state.assignments+$state.variables -ne 0) {throw 'Changed in preview'}
& "$PSScriptRoot/configure-azure.ps1" @params -Apply
if ($state.fic -ne 2 -or $state.assignments -ne 2 -or $state.variables -ne 10){throw 'Missing configuration'}
Write-Host 'Preview and Azure setup request scope fixture passed'


$vaultParams=@{Subscription=$fixture;Group=$params.Group;KeyId=$params.KeyId;AzureCli=$params.AzureCli;VaultOnly=$true}
& "$PSScriptRoot/configure-azure.ps1" @vaultParams -Apply
if ($state.fic -ne 3 -or $state.assignments -ne 3 -or $state.variables -ne 14){throw 'Expected only the vault permissions'}
Write-Host 'Vault-only setup fixture passed'
foreach ($scenario in 'endpoint','suspended','wrongKey') {
    $case=$params.Clone()
    if ($scenario -eq 'endpoint') {
        $case.Endpoint='https://wus.codesigning.azure.net'
        $expected='Unexpected Artifact Signing endpoint'
    } elseif ($scenario -eq 'suspended') {
        $status='Suspended'
        $expected='Expected an active Public Trust profile'
    } else {
        $status='Active'
        $modulus='a'*512
        $expected='Vault key differs from the reviewed Desktop pin'
    }
    try {
        & "$PSScriptRoot/configure-azure.ps1" @case -Apply
        throw "Unexpected acceptance of $scenario"
    } catch {
        if ($_.Exception.Message -cne $expected) {throw}
    }
}
if ($state.fic -ne 3 -or $state.assignments -ne 3 -or $state.variables -ne 14){throw 'Invalid setup changed access'}
Write-Host 'Rejected a different endpoint, suspended profile and unexpected public key before granting access'
