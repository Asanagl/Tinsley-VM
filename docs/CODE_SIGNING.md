# Windows Code Signing & Auto-Updater Setup (v0.2.0+)

NtscVM-Cage ships unsigned development builds by default so local contributors and fork CI never fail on missing credentials. Production releases support **Windows Authenticode signing** (to eliminate SmartScreen warnings) and **Tauri v2 minisign updater signatures** (`tauri-plugin-updater`).

---

## 1. Windows Authenticode Signing Options

### Option A: SignPath Foundation (Recommended for Open Source — Free)

[SignPath Foundation](https://signpath.org/) provides free Authenticode code signing for eligible open-source projects.

1. Apply at SignPath Foundation with the GitHub repository URL (`Asanagl/NtscVM-Cage`), OSI-approved license (`MIT`), and reproducible GitHub Actions build provenance (`.github/workflows/release.yml`).
2. Configure a SignPath signing policy referencing the GitHub Actions release artifact (`ntscvm-cage-*-windows-x64`) and submit the staged unsigned executables/installers, or export an Authenticode certificate according to your SignPath project workflow.

### Option B: Azure Trusted Signing

[Azure Trusted Signing](https://learn.microsoft.com/en-us/azure/trusted-signing/) provides fast cloud-backed Authenticode signing without managing local `.pfx` files.

Configure these GitHub repository secrets to activate automatic signing in `.github/workflows/release.yml`:

| GitHub Secret | Purpose |
| :--- | :--- |
| `AZURE_TRUSTED_SIGNING_ENDPOINT` | Regional Trusted Signing endpoint (e.g. `https://eus.codesigning.azure.net/`) |
| `AZURE_TRUSTED_SIGNING_ACCOUNT` | Trusted Signing account name |
| `AZURE_TRUSTED_SIGNING_PROFILE` | Certificate profile name |
| `AZURE_CLIENT_ID` | Entra ID App Registration client ID |
| `AZURE_TENANT_ID` | Entra ID tenant ID |
| `AZURE_CLIENT_SECRET` | Entra ID client secret |

### Option C: Standard Code-Signing PFX Certificate

If you hold an OV/EV Authenticode `.pfx` certificate, set:

| GitHub Secret | Purpose |
| :--- | :--- |
| `WINDOWS_SIGN_PFX_BASE64` | Base64-encoded `.pfx` file contents |
| `WINDOWS_SIGN_PFX_PASSWORD` | Password protecting the `.pfx` |

When configured, `.github/workflows/release.yml` signs `NtscVM-Cage.exe`, `ntscvm.exe`, the NSIS installer (`NtscVM-Cage_<ver>_x64-setup.exe`), and the MSIX package with `signtool.exe` (`SHA256` digest + RFC 3161 DigiCert timestamp).

---

## 2. Tauri v2 Auto-Updater Signing (`tauri-plugin-updater`)

NtscVM-Cage uses the official `tauri-plugin-updater` crate with the GitHub Releases static endpoint:

```text
https://github.com/Asanagl/NtscVM-Cage/releases/latest/download/latest.json
```

### Generate an Updater Keypair (One-Time)

```powershell
pnpm --dir app/ui exec tauri signer generate -w "$env:USERPROFILE\.tauri\ntscvm-cage.key"
```

Store the generated keypair in GitHub Actions Secrets:

| GitHub Secret | Purpose |
| :--- | :--- |
| `TAURI_SIGNING_PRIVATE_KEY` | Contents of `ntscvm-cage.key` (used by `tauri build` to sign the NSIS updater bundle) |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Passphrase protecting the private key (empty string if none) |
| `TAURI_SIGNING_PUBLIC_KEY` | Contents of `ntscvm-cage.key.pub` (embedded into the app binary via `NTSCVM_UPDATER_PUBKEY`) |

When `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PUBLIC_KEY` are configured:
1. `.github/workflows/release.yml` enables `bundle.createUpdaterArtifacts = true` during `tauri build`.
2. It emits `latest.json` pointing to `NtscVM-Cage_<ver>_x64-setup.exe` with the generated `.sig` signature and uploads both to GitHub Releases.
3. Installed copies of NtscVM-Cage verify the minisign signature cryptographically before applying passive updates.

---

## 3. v0.2.0 Windows Acceptance Checklist (3+ Machines, Including Home Edition)

Before marking a signed `v0.2.0` release ready for general distribution, verify on at least 3 distinct Windows 10/11 machines (including Windows 10/11 Home):

1. **Zero-intervention install**: Double-click `NtscVM-Cage_0.2.0_x64-setup.exe` — verify Authenticode publisher displays without SmartScreen block and app installs to `%LOCALAPPDATA%\Programs\NtscVM-Cage\`.
2. **Environment check & remediation**: Open Deploy Wizard — verify `doctor` passes (or if WHPX is disabled, click **Enable WHPX (Admin)**, reboot, and confirm WHPX passes).
3. **Live log & provisioning**: Deploy a distro preset (`Debian 13` / `Ubuntu 24.04` / `Kali`) while watching live `Host / Guest / Serial` logs stream with zero raw ANSI escape codes.
4. **Shell & diagnostics**: Open embedded Web Terminal, run `id && df -h / /home`, and verify Settings -> **Check for Updates** and **Export Redacted Diagnostics** succeed cleanly.
