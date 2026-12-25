# Release Locker Desktop from GitHub Actions

[Release Locker Desktop](../.github/workflows/release.yml) runs on GitHub-hosted Windows, Linux and macOS runners. No personal computer stays online. Signing and publishing are disabled until the repository variable `DESKTOP_RELEASES_ENABLED` is set to `true`. **Keep it unset until the signing key transition below is complete.** The existing [workstation release process](desktop-install.md#build-and-sign) remains available.

## Request a version

Create these three labels in GitHub once. Apply one to a PR before merging into `main`. Leave the automation setup PR unlabeled.

| Label | Example from v0.2.14 |
| --- | --- |
| `release:patch` | v0.2.15 |
| `release:minor` | v0.3.0 |
| `release:major` | v1.0.0 |

PR checks have read-only access and no signing credentials. On a push to main, the workflow looks up the PR for the exact merged SHA. No matching merge or no release label skips the build. Unknown or conflicting `release:` labels fail. Keep the label in place until the run completes. Use a merge commit or squash merge and let one release finish before merging more work.

The workflow calculates the bump from GitHub's latest stable release and stamps both Rust workspaces, lockfiles, website and download links. The version commit is on the release tag. It does not push to main or deploy the website. After publication, bring the version commit back through a normal, unlabeled PR to refresh main and site sources.

## First run with no signing credentials

1. Protect main and require review for workflow, packaging and release script changes. Require the **Check release request** job before merge once it has run.
2. After merge, choose **Actions → Release Locker Desktop → Run workflow** on main. This rehearses a patch build from the source version. Manual runs always stop before signing.
3. Check the three build jobs. Windows cross-compiles the runtime. Ubuntu runs the existing bundle script in the hash-checked Alpine image. Windows packages and checks all five installers. The intermediate Actions artifacts are unsigned build inputs, unsuitable for distribution.
4. Configure [GitHub environments](https://docs.github.com/en/actions/how-tos/deploy/configure-and-manage-deployments/manage-environments) below. Restrict each to the main branch, require trusted reviewers and inspect the exact merged commit before approval. Store environment secrets only in their named environment. Never commit private certificates, passwords or tokens.

## Set up Windows signing

A Microsoft Store developer registration alone does not sign the direct-download EXE. This workflow uses [Azure Artifact Signing](https://learn.microsoft.com/en-us/azure/artifact-signing/concept-trust-models). Check eligibility and pricing before provisioning resources.

1. Create an Artifact Signing account, complete identity validation and create a **Public Trust** certificate profile.
2. Set up an Entra application using [GitHub OIDC](https://github.com/Azure/login#login-with-openid-connect-oidc). Restrict the federated identity to `repo:afj176/locker:environment:windows-signing`. Give it the certificate profile signer role scoped to this profile.
3. In the GitHub environment `windows-signing`, add variables `AZURE_CLIENT_ID`, `AZURE_TENANT_ID`, `AZURE_SUBSCRIPTION_ID`, `SIGNING_ENDPOINT`, `SIGNING_ACCOUNT` and `SIGNING_PROFILE`. Use the endpoint for the account region.
4. The [Microsoft signing action](https://github.com/Azure/artifact-signing-action) timestamps and signs the GUI and CLI first. The workflow embeds the signed binaries, then signs and verifies the final installer.

## Set up Apple signing

Use [GitHub's certificate setup](https://docs.github.com/en/actions/how-tos/deploy/deploy-to-third-party-platforms/sign-xcode-applications) in `apple-signing`. Export only the **Developer ID Application** identity and its private key as an encrypted PKCS#12 file on the Mac. This workflow distributes a shell installer and has no use for a Developer ID Installer key.

| Environment setting | Value |
| --- | --- |
| Secret `APPLE_P12_BASE64` | Single-line Base64 of the encrypted .p12 |
| Secret `APPLE_P12_PASSWORD` | Export password |
| Secrets `APPLE_ID`, `APPLE_APP_PASSWORD` | Apple Account email and a dedicated app-specific password for notarization |
| Variables `APPLE_TEAM_ID`, `DEVELOPER_ID_APPLICATION` | Team identifier and full signing identity name |

Use a unique export password. Anyone able to read both secrets can use the private key. A disposable Mac imports it into a temporary keychain, signs and notarizes both architectures, staples the app tickets and checks Gatekeeper. Revoke the app-specific password if exposed.

## Move Locker update signing to the cloud

**This is a separate trust migration.** The existing `Locker-release-v1` key was created with Windows CNG export disabled. Keep that Windows profile available. Azure cannot reproduce its signatures using a new key. A new Windows publisher certificate cannot authorize Locker updates either.

1. Provision a dedicated RSA 3072 signing key in Azure Key Vault. Use a separate OIDC application for `repo:afj176/locker:environment:locker-signing` with only key signing permission at that key. Configure the three Azure identity variables from above for this application and set `LOCKER_VAULT_KEY_ID` to the full versioned URI `https://VAULT.vault.azure.net/keys/NAME/VERSION`.
2. Before activation, prepare a separate reviewed migration with the new **public** key and verify its fingerprint independently. Have the existing signer authorize a transition release that can verify the new Desktop key. Preserve the old public key for standalone CLI metadata and historical node packages. Keep a compatible upgrade path for clients that skip the transition release. Do not simply overwrite `packaging/release-public.der`.
3. Test the transition in a local feed, including old-to-new updates, Linux node rollback, a skipped release and rejection of an unrelated key. The current workflow checks every [Key Vault PS256 signature](https://learn.microsoft.com/en-us/rest/api/keyvault/keys/sign/sign) against the existing pin and will reject a new key until that migration lands.
4. Protect `github-releases` with final approval. After the migration and tests, enable `DESKTOP_RELEASES_ENABLED` at repository level. Review a labeled patch first.

## Publication and recovery

Only the publishing job has contents write permission. It checks that main and the previous release have not moved, verifies five installers, two Linux node archives, detached signatures and the signed Desktop metadata, and carries forward the verified standalone CLI manifest unchanged. Renew the standalone feed separately before it expires. A failed check blocks publication.

GitHub receives a new tag and a 17-file release. The workflow never force-pushes tags or overwrites releases. If a tag was pushed before an upload failed, inspect the tag, draft and verified artifacts before completing the upload. If main advanced, request a fresh release from a new PR. Disable the repository variable and cancel pending runs to suspend automation.
