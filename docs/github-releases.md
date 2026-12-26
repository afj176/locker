# Release Locker Desktop from GitHub Actions

[Release Locker Desktop](../.github/workflows/release.yml) uses GitHub-hosted runners. The production repository has `DESKTOP_RELEASES_ENABLED=true` after publication and verification of the bridge. On a new installation, leave this variable unset until the bridge is live and verified. The [Desktop trust policy](../packaging/desktop-trust.json) designates **0.2.15** as the bridge. The existing public key must remain in place. Review these SHA-256 fingerprints of PKCS#1 DER public keys before signing.

| Desktop version | Expected public key fingerprint |
| --- | --- |
| Up to and including 0.2.15 | `E7674201694E6922B4C10B2E3FEDF5D479CE97AEAA79B5AD3F2912B8E69240D8` |
| After 0.2.15 | `727257E343723A596EF5466147C16C521F3C479EF53CB7C497BB544B8FE9DD21` |

## Request a version

Apply exactly one label to a PR before merging into `main`. Keep the label until the run finishes. Use a merge commit or squash merge and finish one release before merging another change. Leave infrastructure and version synchronization PRs unlabeled.

| Label | Example from v0.2.15 |
| --- | --- |
| `release:patch` | v0.2.16 |
| `release:minor` | v0.3.0 |
| `release:major` | v1.0.0 |

No release label skips the release. Unknown and conflicting release labels fail validation. The planner checks the PR matched the exact merge SHA and calculates the next version from the latest stable GitHub release. The main workflow checks again after merge. A direct push has no matching PR and cannot request a release.

## Rehearse safely

A read-only [build](../.github/workflows/build-desktop.yml) runs without credentials on the automation branch when the build workflow or public policy changes. The public PR check has no environment, no OIDC permission and no publishing access. It never runs with `pull_request_target`. Never approve a signing job for PR code or consume PR artifacts in a privileged workflow.

After reviewing and merging the automation, open **Actions → Release Locker Desktop → Run workflow** on **main**. GitHub requires the manual workflow to exist on the default branch. Manual runs have no path to the publish job.

| Mode | What runs | What to examine |
| --- | --- | --- |
| `build` | Version rehearsal, five parallel runtime builds, Linux guest packaging and five Desktop installers. An ephemeral key exercises the signing protocol offline. | Check the package audit, migration test and `unsigned-rehearsal` artifact. |
| `connections` | Two protected GitHub OIDC logins, even while Windows identity review is pending. One random Key Vault test signature. | Check the Windows identity and the pinned update key. No packages, certificates or release metadata are signed. |
| `windows` | Rebuild from main and request only Windows approval. Sign Desktop and the bundled CLI, repack the installer, then sign it. | Both SignTool and PowerShell verify the three signatures and timestamps. The summary records SHA-256 hashes. Signed binaries stay on the disposable runner. No release, update metadata, Apple signing or Key Vault signing. |
| `apple-migration` | Rebuild from main. Approve `apple-signing` for Intel and Apple silicon, then `locker-signing` for an isolated Key Vault test. | Check both architectures, Developer ID, timestamps, hardened runtime, CLI notarization, stapling and Gatekeeper after keychain cleanup. Only hashes and verification results leave the Mac after notarization. The second job signs seven inert strings and a manifest expired in 1970. It rejects tampering, the original key for post-bridge signatures, and the expired update. No signed artifacts, Windows signing, CNG access or publication. |
| `platform` | Build plus Apple and Windows signing with approval at each stage. | Inspect notarization, stapling, trusted timestamps and the encrypted `sealed-installers` artifact. Use this for the bridge. |
| `signed` | Also sign in Key Vault after approval. Builds a version later than the bridge. | Decrypt `sealed-cloud` and verify the result independently with the matching reviewed checkout. Never distribute a rehearsal artifact. |

The Ubuntu job uses the hosted Docker tool for a disposable Alpine build environment. Locker itself runs without Docker. Windows builds the cross-platform bundles. macOS signs and notarizes the app, CLI and native installer for each Mac architecture. Intermediate artifacts are visible to people with repository read access. They must contain no credentials. Signing never imports a key from a release asset.

## Protect the repository

Require PRs, the GitHub Actions `check` status, review conversation resolution and a current base on main. Block deletion and force pushes. Require workflow approval for outside contributors. Review the full diff for workflows, build dependencies, installation code and scripts. A sole maintainer can approve deployments but cannot approve their own PR as a second reviewer. Use an independent code reviewer when available.

Restrict `apple-signing`, `windows-signing`, `locker-signing` and `github-releases` to the branch **main** with a named trusted reviewer and administrator bypass disabled. Check the exact SHA and job inputs before each approval. Repository workflow permissions default to read. Only the Azure signing and connection test jobs get OIDC permission. Only the final protected job can write contents and request a Pages build. All third-party actions are pinned by commit.

## Microsoft and Azure setup

A [Store developer registration](https://learn.microsoft.com/en-us/windows/apps/publish/partner-center/open-a-developer-account) covers Store publishing. The direct-download Windows installer needs [publisher signing](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options) independently. The Azure account owner should complete the following steps.

1. Sign in to the Azure portal with the Microsoft account that owns the subscription. Select [Pay-As-You-Go](https://learn.microsoft.com/en-us/azure/artifact-signing/faq) for an individual signing subscription. Microsoft excludes free, trial and sponsored subscriptions. For individual Public Trust, use an Individual billing account in the US or Canada. Match the legal name and sold-to address on the government ID. Review the public certificate fields and [pricing](https://learn.microsoft.com/en-us/azure/artifact-signing/how-to-change-sku) before creating anything.
2. In a dedicated resource group, register `Microsoft.CodeSigning` and create a **Basic** [Artifact Signing account](https://learn.microsoft.com/en-us/azure/artifact-signing/quickstart). This starts billing. Grant the human verifier the **Artifact Signing Identity Verifier** role at the signing account. Complete **Identity validations → Public → Individual** in the portal. Use Microsoft's secure identity flow and wait for approval. Create a **Public Trust** certificate profile using that validation. Record its regional signing endpoint.
3. Create a dedicated Standard Key Vault with Azure RBAC and purge protection. Generate a non-exportable RSA 3072 key for signing and verification only. Keep the full versioned key URI. Review [Key Vault charges](https://azure.microsoft.com/en-us/pricing/details/key-vault/) separately. Configure expiry alerts and avoid unattended rotation of this pinned key.
4. Sign in to the Azure CLI and GitHub CLI on a trusted setup computer. Run [configure-azure.ps1](../scripts/ci/configure-azure.ps1) first in preview mode. Pass `-Subscription`, `-Group`, `-SigningAccount`, `-SigningProfile`, `-Endpoint` and `-KeyId`. Review the scopes, then repeat with `-Apply`. The operator needs rights to manage identities, custom roles and assignments, read the public key and administer repository environments. The tool does not create paid resources.

While Microsoft is validating the Windows identity, use `-VaultOnly` with `-Subscription`, `-Group` and `-KeyId`. This configures only the update signing environment. Run the complete setup when the Public Trust profile is ready. The operations are repeatable. The operator must be able to read the public key in each case. Remove temporary key creation and signing permissions after setup.

The script checks the repository's [immutable OIDC subject](https://docs.github.com/en/actions/reference/security/oidc) via the GitHub API. Locker uses the prefix `repo:afj176@301960/locker@1510261451`, issuer `https://token.actions.githubusercontent.com` and audience `api://AzureADTokenExchange`. Each identity trusts only its own environment suffix.

| Environment | Appended subject | Scoped role | Environment variables in addition to the Azure IDs |
| --- | --- | --- | --- |
| windows-signing | `:environment:windows-signing` | [Artifact Signing Certificate Profile Signer](https://learn.microsoft.com/en-us/azure/artifact-signing/tutorial-assign-roles) on one certificate profile | SIGNING_ENDPOINT, SIGNING_ACCOUNT, SIGNING_PROFILE |
| locker-signing | `:environment:locker-signing` | `Microsoft.KeyVault/vaults/keys/sign/action` on one key | LOCKER_VAULT_KEY_ID |

Both jobs receive `AZURE_CLIENT_ID`, `AZURE_SUBSCRIPTION_ID` and `AZURE_TENANT_ID` as variables. The managed identities are distinct. No Azure password or client secret belongs in GitHub. The operator tool matches the Key Vault public key against the reviewed policy before granting access. For Windows it checks the regional endpoint and requires an active Public Trust certificate profile. The Windows job uses SHA-256 and Microsoft's RFC 3161 timestamp service for the app, CLI and installer. It checks all three chain and timestamp results after repacking.

## Private rehearsal transfers

Before dispatching `platform` or `signed`, provision three independent temporary 32-byte random keys as lowercase hexadecimal environment secrets. Supply them through stdin from a protected local store. Keep them out of repository secrets, arguments, logs, artifacts and the checkout. Only these environment pairs share a key.

| Secret | Protected environments | Content |
| --- | --- | --- |
| `LOCKER_MAC_HANDOFF_KEY` | apple-signing, windows-signing | Notarized Mac packages and their matching updater bundles |
| `LOCKER_INSTALLERS_HANDOFF_KEY` | windows-signing, locker-signing | Authenticode-signed components, installers and node packages |
| `LOCKER_CLOUD_HANDOFF_KEY` | locker-signing | Short-lived cloud-signed test release |

The manual jobs upload only encrypted copies of signed files. Ordinary unsigned build artifacts are unchanged. The authenticated data binds each file to its job handoff, version, commit, workflow run and path. Before unpacking, check the run's repository, workflow, main SHA, event, successful jobs and artifact SHA-256. In an isolated directory, set `GITHUB_RUN_ID`, `GITHUB_SHA`, `VERSION` and the matching temporary `HANDOFF_KEY` privately for the process. Run `node scripts/ci/handoff.mjs open KIND INPUT NEW_DIRECTORY` for `mac`, `installers` or `cloud`. Verify the resulting packages independently. Remove the temporary environment secrets and local transfer keys after both runs have been retrieved and checked. Rehearsal update metadata expires after two days. Never reuse the test release for publication.

## Apple signing

The protected `apple-signing` environment needs two Developer ID identities for the same team. Export each certificate with its private key as a separate password-protected PKCS#12 file. Store the base64-encoded files and passwords as environment secrets. Keep them out of logs, repository files and artifacts.

| Identity | Export secret | Password secret | Identity name variable |
| --- | --- | --- | --- |
| Developer ID Application | `APPLE_P12_BASE64` | `APPLE_P12_PASSWORD` | `DEVELOPER_ID_APPLICATION` |
| Developer ID Installer | `APPLE_INSTALLER_P12_BASE64` | `APPLE_INSTALLER_P12_PASSWORD` | `DEVELOPER_ID_INSTALLER` |

Keep `APPLE_TEAM_ID` as a variable and `APPLE_ID` and `APPLE_APP_PASSWORD` as secrets for notarytool. The Apple job imports both identities into a temporary keychain, signs and notarizes the app and CLI, then builds the matching updater. It checks the updater inside each signed package byte for byte before submitting the package to Apple. Only accepted, stapled packages that pass Installer and Gatekeeper checks proceed. After keychain cleanup the audit checks the team, timestamps and tickets again.

Before the first package release, run the protected **platform** rehearsal. Test the appropriate package on each CPU and check that the app opens under `~/Applications`, the CLI reports the correct version and automatic updates remain enabled. The website links to the `.pkg` files. Retain both Mac `.run` files for existing clients.

## One-time transition from the Windows key

Existing Desktop installations accept only `Locker-release-v1`. They hard-code the name `locker-desktop-release.json`. A new vault key cannot sign for them. Keep the original Windows profile and its non-exportable key available for the bridge and recovery. Do not regenerate or overwrite `packaging/release-public.der`.

1. The public policy for 0.2.15 is already prepared. Review it before merging the unlabeled automation PR. The following describes the one-time preparation starting from a `null` policy. Choose the next patch after the current stable release as the bridge version. Run [prepare-transition.ps1](../scripts/ci/prepare-transition.ps1) with `-KeyId` and `-Bridge`. Compare the PKCS#1 DER SHA-256 public fingerprint against a separate trusted export. Repeat with `-ApprovedFingerprint`. Review and merge only the resulting public policy in an unlabeled PR. Check the public key and version carefully. The update feed cannot alter them.
2. Run **platform** at the reviewed commit. Independently check both notarized apps, Windows signatures and the downloaded artifact digest. In a clean checkout at that commit, put the decrypted contents of `sealed-installers` under `target/`. The original Windows account runs `./scripts/sign-desktop.ps1 -ExpectedVersion VERSION -LifetimeDays 365` once after approval. It checks the embedded pins, verifies the three Windows signatures, signs the five installers and both node archives, then creates identical signed `locker-desktop-release.json` and `locker-desktop-v2.json` envelopes. Never put the CNG private key in CI.
3. Run **signed** using the same trust policy. The rehearsal skips ahead of the bridge. Verify the resulting directory with `./scripts/verify-desktop.ps1 -Directory PATH -IncludeNodes`. The cloud job checks every signature against the pinned public key. A different key or malformed response stops the job.
4. Before any publication, use disposable installations and a local feed. Test the currently published version → bridge → cloud, including an old client that missed the bridge. Keep both manifest names in `latest/download`. Put each version's assets under `download/vVERSION`. Verify automatic checks, malformed signatures, changed bytes, both Linux architectures, a historical node rollback and standalone CLI updates. Run `node scripts/ci/test-transition.mjs` for isolated two-key regressions.
5. Publish the reviewed bridge separately only after approval. Include the current verified standalone `locker-release.json` alongside both Desktop envelopes. Verify each public download and a real upgrade before enabling automatic publication. Keep the bridge assets and tag immutable.

Later releases carry the original bridge manifest unchanged and the current Vault-signed v2 manifest. An old client installs the bridge first. Its next check reads v2. A corrupt v2 feed fails closed. Node rollback selects the signing key by version and checks the corresponding historical manifest. The standalone CLI stays on its own v1 feed.

**Expiry is a real operational deadline.** The standalone v0.2.2 manifest expires June 22, 2027 UTC. Track both legacy manifests and renew them with the original signer before expiry. The cloud publisher stops if the bridge has less than 14 days left or the CLI feed is expired. No personal computer runs continuously. Offline renewal or a separate CLI transition is still required for indefinitely inactive legacy clients.

## Publish and recover

Only after the bridge, real end-to-end tests and explicit approval, set `DESKTOP_RELEASES_ENABLED=true`. A labeled merge builds, signs and verifies a release. The unprivileged [Linux upgrade check](../scripts/ci/test-upgrade.sh) starts from the pinned 0.2.14 installer, updates through the published bridge and automatically applies the candidate in a disposable home. On restricted Ubuntu runners, the job temporarily grants user namespace access to the Locker runtime under that home. Only loading and removing the AppArmor profile require elevated privileges during the test. The installer and all three versions run as a regular user. Before approving `github-releases`, compare the SHA, previous stable version and signed artifact set. A manual run cannot publish.

The publisher stamps both Cargo workspaces, both lockfiles, the README, release documentation and website. It creates a version tag and a `release-sync/vX.Y.Z` branch pointing to the same versioned commit. It creates a draft with generated notes, verifies the lengths and SHA-256 hashes of all 22 files against GitHub, then publishes and checks the latest release. It pushes the generated site to `gh-pages`, requests a Pages build explicitly and checks the live Windows and both Mac package links. Use the run summary link to open an unlabeled version-only PR for protected main. Merge that review before another release.

If a step fails, inspect the existing tag, draft and artifacts before proceeding. Never overwrite a tag, replace a signed installer, or republish to fix a Pages delay. Disable the repository switch and cancel pending runs to suspend publishing.
