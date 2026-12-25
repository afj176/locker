#Requires -Version 7.4
# Operator tool. Bind existing, dedicated resources. Never create billable resources or client secrets.
[CmdletBinding(DefaultParameterSetName='Both')]
param(
    [Parameter(Mandatory)][guid]$Subscription,
    [Parameter(Mandatory)][ValidatePattern('^[a-zA-Z0-9_.-]+$')][string]$Group,
    [Parameter(Mandatory,ParameterSetName='Both')][ValidatePattern('^[a-z0-9-]+$')][string]$SigningAccount,
    [Parameter(Mandatory,ParameterSetName='Both')][ValidatePattern('^[a-zA-Z0-9-]+$')][string]$SigningProfile,
    [Parameter(Mandatory,ParameterSetName='Both')][ValidatePattern('^https://[a-z]+\.codesigning\.azure\.net$')][string]$Endpoint,
    [Parameter(Mandatory)][ValidatePattern('^https://[a-z0-9-]+\.vault\.azure\.net/keys/[a-zA-Z0-9-]+/[a-f0-9]{32}$')][string]$KeyId,
    [Parameter(Mandatory,ParameterSetName='VaultOnly')][switch]$VaultOnly,
    [string]$AzureCli='az',
    [switch]$Apply
)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$repo='afj176/locker'
$rg="/subscriptions/$Subscription/resourceGroups/$Group"
$account="$rg/providers/Microsoft.CodeSigning/codeSigningAccounts/$SigningAccount"
$certScope="$account/certificateProfiles/$SigningProfile"
$vault=([uri]$KeyId).Host.Split('.')[0]
$key=([uri]$KeyId).Segments[2].Trim('/')
$keyScope="$rg/providers/Microsoft.KeyVault/vaults/$vault/keys/$key"
$oidc=gh api "repos/$repo/actions/oidc/customization/sub" | ConvertFrom-Json
if (!$oidc.use_default -or !$oidc.use_immutable_subject -or
    $oidc.sub_claim_prefix -cne 'repo:afj176@301960/locker@1510261451') {throw 'Review changed repository OIDC claims'}
$sub=& $AzureCli account show --subscription $Subscription -o json | ConvertFrom-Json
if ($sub.id -ne $Subscription -or $sub.state -ne 'Enabled') {throw 'Wrong subscription'}
$loc=& $AzureCli group show --subscription $Subscription -n $Group --query location -o tsv
$kv=& $AzureCli keyvault show --subscription $Subscription -n $vault -g $Group -o json | ConvertFrom-Json
if (!$kv.properties.enableRbacAuthorization -or !$kv.properties.enablePurgeProtection -or
    $kv.properties.tenantId -ne $sub.tenantId) {throw 'Use a dedicated RBAC vault with purge protection'}
$k=& $AzureCli keyvault key show --id $KeyId -o json | ConvertFrom-Json
if ($k.key.kid -cne $KeyId -or $k.key.kty -notin 'RSA','RSA-HSM' -or $k.key.n.Length -ne 512 -or
    !$k.attributes.enabled -or $k.attributes.exportable -or 'sign' -notin $k.key.keyOps) {throw 'Expected enabled, non-exportable 3072-bit RSA signing key'}
# Never grant access to a key that clients would reject, even if its URI looks correct.
$policy=Get-Content -Raw -LiteralPath "$PSScriptRoot/../../packaging/desktop-trust.json" | ConvertFrom-Json
$rsa=[Security.Cryptography.RSA]::Create()
try {
    $size=0
    $der=[Convert]::FromBase64String($policy.public_der)
    $rsa.ImportRSAPublicKey($der,[ref]$size)
    $pub=$rsa.ExportParameters($false)
    if ($size -ne $der.Length -or $rsa.KeySize -ne 3072 -or
        [Convert]::ToBase64String($pub.Modulus) -cne $k.key.n.Replace('-','+').Replace('_','/') -or
        [Convert]::ToBase64String($pub.Exponent) -cne $k.key.e) {throw 'Vault key differs from the reviewed Desktop pin'}
} finally { $rsa.Dispose() }
if (!$VaultOnly) {
    $accountInfo=& $AzureCli rest --method get --uri "${account}?api-version=2025-10-13" -o json | ConvertFrom-Json
    if ($accountInfo.id -ne $account -or $accountInfo.properties.provisioningState -ne 'Succeeded' -or
        $accountInfo.properties.accountUri.TrimEnd('/') -cne $Endpoint) {throw 'Unexpected Artifact Signing endpoint'}
    $profileInfo=& $AzureCli rest --method get --uri "${certScope}?api-version=2025-10-13" -o json | ConvertFrom-Json
    if ($profileInfo.id -ne $certScope -or $profileInfo.properties.profileType -ne 'PublicTrust' -or
        $profileInfo.properties.status -ne 'Active' -or $profileInfo.properties.provisioningState -ne 'Succeeded') {
        throw 'Expected an active Public Trust profile'
    }
}
$issuer='https://token.actions.githubusercontent.com'
$audience='api://AzureADTokenExchange'
$roleName="Locker PS256 signing $vault"
$op='Microsoft.KeyVault/vaults/keys/sign/action'
$plans=@(
    if (!$VaultOnly) {
        @{environment='windows-signing';identity='locker-publisher-ci';scope=$certScope;role='Artifact Signing Certificate Profile Signer'
          variables=@{SIGNING_ENDPOINT=$Endpoint;SIGNING_ACCOUNT=$SigningAccount;SIGNING_PROFILE=$SigningProfile}}
    }
    @{environment='locker-signing';identity='locker-vault-ci';scope=$keyScope;role=$roleName
      variables=@{LOCKER_VAULT_KEY_ID=$KeyId}}
)
foreach ($p in $plans) {
    $e=$p.environment
    $resource="repos/$repo/environments/$e"
    $envInfo=gh api $resource | ConvertFrom-Json
    $rules=gh api "$resource/deployment-branch-policies" |ConvertFrom-Json
    $review=@($envInfo.protection_rules | Where-Object type -eq 'required_reviewers')
    if ($envInfo.can_admins_bypass -ne $false -or !$envInfo.deployment_branch_policy.custom_branch_policies -or
        $review.Count -ne 1 -or $review[0].reviewers.Count -ne 1 -or
        $review[0].reviewers[0].type -cne 'User' -or $review[0].reviewers[0].reviewer.id -ne 301960 -or
        $rules.total_count -ne 1 -or $rules.branch_policies[0].type -ne 'branch' -or $rules.branch_policies[0].name -cne 'main') {
        throw "Review environment protection for $e"
    }
    $p.subject="$($oidc.sub_claim_prefix):environment:$e"
    Write-Host "$($p.subject) -> $($p.role) at $($p.scope)"
}
if (!$Apply) { Write-Host 'Read-only preview. No configuration changed.'; return }
$azScope=@('--subscription',"$Subscription")
$role=& $AzureCli role definition list @azScope --name $roleName --scope $rg -o json |ConvertFrom-Json
if (!$role) {
    $doc=@{Name=$roleName;IsCustom=$true;Description='Sign digests with a single Locker update key'
        Actions=@();NotActions=@();DataActions=@($op);NotDataActions=@();AssignableScopes=@($rg)}
    $file=New-TemporaryFile
    try {
        $doc|ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $file.FullName
        & $AzureCli role definition create @azScope --role-definition $file.FullName -o none
    } finally { Remove-Item -LiteralPath $file.FullName }
    $role=& $AzureCli role definition list @azScope --name $roleName --scope $rg -o json |ConvertFrom-Json
}
if ($role.permissions.Count -ne 1 -or $role.permissions[0].actions.Count -or
    $role.permissions[0].dataActions.Count -ne 1 -or $role.permissions[0].dataActions[0] -ne $op) {throw 'Review custom role before assignment'}
foreach ($p in $plans) {
    $name=$p.identity
    $e=$p.environment
    $identity=& $AzureCli identity list @azScope -g $Group -o json |ConvertFrom-Json|ForEach-Object {$_}|Where-Object name -CEQ $name
    if (!$identity) {
        $identity=& $AzureCli identity create @azScope -g $Group --name $name -l $loc --tags 'lockerPurpose=release-oidc' -o json |ConvertFrom-Json
    }
    if ($identity.tags.lockerPurpose -ne 'release-oidc' -or !$identity.principalId -or $identity.tenantId -ne $sub.tenantId) {throw 'Identity is not dedicated to Locker'}
    $argsFic=@('--identity-name',$name,'-g',$Group)
    $bindings=@(& $AzureCli identity federated-credential list @azScope @argsFic -o json|ConvertFrom-Json|ForEach-Object {$_})
    if ($bindings.Count -gt 1 -or ($bindings.Count -eq 1 -and
        ($bindings[0].subject -cne $p.subject -or $bindings[0].issuer -cne $issuer -or
         $bindings[0].audiences.Count -ne 1 -or $bindings[0].audiences[0] -cne $audience))) {throw 'Review existing OIDC trust'}
    $assignments=@(& $AzureCli role assignment list @azScope --assignee-object-id $identity.principalId --fill-principal-name false --all -o json|ConvertFrom-Json|ForEach-Object {$_})
    if ($assignments.Count -gt 1 -or ($assignments.Count -eq 1 -and
        ($assignments[0].scope -ne $p.scope -or $assignments[0].roleDefinitionName -ne $p.role))) {throw 'Review existing permissions'}
    if (!$assignments.Count) {
        & $AzureCli role assignment create @azScope --assignee-object-id $identity.principalId --assignee-principal-type ServicePrincipal --role $p.role --scope $p.scope -o none
    }
    if (!$bindings.Count) {
        & $AzureCli identity federated-credential create @azScope @argsFic --name github --issuer $issuer --subject $p.subject --audiences $audience -o none
    }
    $p.variables.AZURE_CLIENT_ID=$identity.clientId
    $p.variables.AZURE_TENANT_ID=$sub.tenantId
    $p.variables.AZURE_SUBSCRIPTION_ID="$Subscription"
    foreach ($item in $p.variables.GetEnumerator()) {
        gh variable set $item.Key -R $repo --env $e --body $item.Value
    }
    Write-Host "Configured $e with environment-specific OIDC"
}
