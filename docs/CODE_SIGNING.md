# Windows Code Signing, Updater Signatures & Build Provenance

Official `v0.3.0` builds ship **unsigned Windows executables** verified via **`SHA256SUMS.txt`** and free **GitHub Artifact Attestations** (Sigstore build provenance via `actions/attest-build-provenance@v2`). The built-in updater enforces fail-closed SHA-256 verification on unsigned releases.

`.github/workflows/release.yml` also retains optional CI support for **verified signed production releases** whenever signing secrets are configured:

1. **Windows Authenticode signing** (optional: **SignPath Foundation**, **Azure Trusted Signing**, or a **PFX certificate**) — signs both inner project binaries (`tinsley-vm.exe`, `tinsley.exe`) and the outer installer (`Tinsley-VM_<ver>_x64-setup.exe` / optional `.msix`).
2. **Tauri v2 minisign updater signatures** (optional: `tauri-plugin-updater`, Ed25519 `.sig` + `latest.json`).
3. **GitHub Artifact Attestations** (enabled by default on every release via `actions/attest-build-provenance@v2`).

> **Sign Your Own Binaries Only**: `.github/workflows/release.yml` submits **only** binaries compiled directly from this repository (`tinsley-vm.exe`, `tinsley.exe`, `Tinsley-VM_<ver>_x64-setup.exe`, and optional `.msix`). Upstream QEMU binaries under `runtime/qemu/` are **never** submitted for signing.

---

## 1. Windows Authenticode Signing Options

`.github/workflows/release.yml` selects the signing provider in priority order: **`signpath` > `azure` > `pfx` > `none`**.  
To make a release job fail closed if no provider is configured, either trigger `workflow_dispatch` with `require_signing=true` or set the repository variable `REQUIRE_RELEASE_SIGNING=true`.

### Option A: SignPath Foundation (Optional Future Configuration — Free for Open Source)

Not currently active on official `v0.3.0` releases. If enabled in the future:

1. Add SignPath Foundation's required public Code Signing Policy section (including attribution, team roles, 2FA, privacy, and uninstall disclosures) to `README.md` before applying.
2. Apply at [SignPath Foundation Open Source](https://about.signpath.io/product/open-source) with:
   - Repository URL: `https://github.com/Asanagl/Tinsley-VM`
   - License: `MIT`
   - Code signing policy URL: link to the published policy section in `README.md`
   - Build system: GitHub Actions (`windows-latest`, `.github/workflows/release.yml`)
3. In the SignPath dashboard, install the SignPath GitHub App on `Asanagl/Tinsley-VM` and configure:
   - **Project**: slug `tinsley-vm` (or override via `SIGNPATH_PROJECT_SLUG`)
   - **Signing policy**: slug `release-signing` (or override via `SIGNPATH_SIGNING_POLICY_SLUG`)
   - **Artifact configurations** (because `actions/upload-artifact@v4` wraps every uploaded artifact in a `.zip`, each SignPath configuration must use a `<zip-file>` root wrapping only the target file — never deep-signing nested `runtime/qemu/*`):
     - `zip-binaries` (`<zip-file>` containing `<pe-file>` entries for `tinsley.exe` & `tinsley-vm.exe`; override via `SIGNPATH_BINARIES_ARTIFACT_CONFIG`)
     - `nsis-installer` (`<zip-file>` containing `<pe-file>` for `Tinsley-VM_<ver>_x64-setup.exe`; override via `SIGNPATH_INSTALLER_ARTIFACT_CONFIG`)
     - Optional MSIX config (`<zip-file>` containing `<msix-file>` for `Tinsley-VM_<ver>_x64.msix`; set `SIGNPATH_MSIX_ARTIFACT_CONFIG` to build, sign, verify, and publish `.msix` under SignPath — otherwise `.msix` is omitted from GitHub Releases so an unsigned, non-installable MSIX is never shipped)
4. Add the following GitHub Actions **Secrets** (`Settings → Secrets and variables → Actions`):

| GitHub Secret | Purpose |
| :--- | :--- |
| `SIGNPATH_API_TOKEN` | CI user API token issued by SignPath |
| `SIGNPATH_ORG_ID` | SignPath Organization UUID |

Optional GitHub Actions **Variables**:

| GitHub Variable | Default | Purpose |
| :--- | :--- | :--- |
| `SIGNPATH_PROJECT_SLUG` | `tinsley-vm` | SignPath project slug |
| `SIGNPATH_SIGNING_POLICY_SLUG` | `release-signing` | SignPath signing policy slug |
| `SIGNPATH_BINARIES_ARTIFACT_CONFIG` | `zip-binaries` | Artifact config for inner `tinsley.exe` + `tinsley-vm.exe` |
| `SIGNPATH_INSTALLER_ARTIFACT_CONFIG` | `nsis-installer` | Artifact config for outer `Tinsley-VM_<ver>_x64-setup.exe` |
| `SIGNPATH_MSIX_ARTIFACT_CONFIG` | *(empty)* | Optional artifact config for `.msix` signing |
| `MSIX_PUBLISHER` | *(xtask default)* | Publisher DN for MSIX `AppxManifest.xml` |
| `MSIX_PUBLISHER_DISPLAY_NAME` | *(xtask default)* | Publisher Display Name for MSIX |
| `REQUIRE_RELEASE_SIGNING` | `false` | When `true`, release workflow fails closed if no provider is configured |

### Option B: Azure Trusted Signing

| GitHub Secret | Purpose |
| :--- | :--- |
| `AZURE_TRUSTED_SIGNING_ENDPOINT` | Regional endpoint (e.g. `https://eus.codesigning.azure.net/`) |
| `AZURE_TRUSTED_SIGNING_ACCOUNT` | Trusted Signing account name |
| `AZURE_TRUSTED_SIGNING_PROFILE` | Certificate profile name |
| `AZURE_CLIENT_ID` | Entra ID App Registration client ID |
| `AZURE_TENANT_ID` | Entra ID tenant ID |
| `AZURE_CLIENT_SECRET` | Entra ID client secret |

### Option C: Standard Code-Signing PFX Certificate

| GitHub Secret | Purpose |
| :--- | :--- |
| `WINDOWS_SIGN_PFX_BASE64` | Base64-encoded `.pfx` file contents |
| `WINDOWS_SIGN_PFX_PASSWORD` | Password protecting the `.pfx` |

Temp `.pfx` files are written only under `$env:RUNNER_TEMP` and deleted inside `try { ... } finally { ... }` blocks immediately after signing.

---

## 2. Two-Stage Inner-Before-Outer Signing Order

`.github/workflows/release.yml` enforces strict signing order so extracted executables carry valid signatures too:

1. Build inner binaries (`target/release/tinsley.exe` and `app/src-tauri/target/release/tinsley-vm.exe`).
2. **Stage 1**: Sign **only** `tinsley.exe` and `tinsley-vm.exe`, then verify `(Get-AuthenticodeSignature $f).Status -eq 'Valid'` on both.
3. Bundle the NSIS installer via `tauri bundle --bundles nsis --no-binary-patching` (skips `beforeBuildCommand`, Cargo relink, and in-place `__TAURI_BUNDLE_TYPE` binary patching so the Stage-1 signature stays intact), then re-verify `tinsley-vm.exe` remains `Valid`.
4. Package Portable ZIP (containing signed inner binaries). Package MSIX only when it will be signed (`none` via `--self-sign-dev`, `pfx`, `azure`, or `signpath` with `SIGNPATH_MSIX_ARTIFACT_CONFIG` set).
5. **Stage 2**: Sign the outer NSIS installer (`Tinsley-VM_<ver>_x64-setup.exe`) and any staged MSIX (for `pfx`, signed directly via `signtool.exe` with RFC 3161 DigiCert timestamping instead of passing passwords through `cargo run` argv), then verify `(Get-AuthenticodeSignature $f).Status -eq 'Valid'` on every signed artifact.
6. Regenerate the Tauri minisign `.sig` **after** Authenticode signing modifies the installer bytes, then emit `latest.json` (stable releases only) and `SHA256SUMS.txt`.

---

## 3. Tauri v2 Auto-Updater Signing (`tauri-plugin-updater`)

Endpoint:

```text
https://github.com/Asanagl/Tinsley-VM/releases/latest/download/latest.json
```

Generate a free Ed25519 keypair once:

```powershell
pnpm --dir app/ui exec tauri signer generate -w "$env:USERPROFILE\.tauri\tinsley-vm.key"
```

Store in GitHub Actions **Secrets**:

| GitHub Secret | Purpose |
| :--- | :--- |
| `TAURI_SIGNING_PRIVATE_KEY` | Contents of `tinsley-vm.key` |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Passphrase (empty string if none) |
| `TAURI_SIGNING_PUBLIC_KEY` | Contents of `tinsley-vm.key.pub` (embedded via `TINSLEY_UPDATER_PUBKEY`) |

---

## 4. Verifying GitHub Artifact Attestations (Sigstore)

Every release generated by `.github/workflows/release.yml` includes GitHub build provenance attestations for all files under `dist-release/*`. Verify locally with GitHub CLI:

```powershell
gh attestation verify .\Tinsley-VM_0.3.0_x64-setup.exe --repo Asanagl/Tinsley-VM
```
