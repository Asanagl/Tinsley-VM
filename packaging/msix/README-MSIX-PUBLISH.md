# Tinsley-VM MSIX Packaging & Microsoft Store Publishing Guide

Tinsley-VM ships two first-class Windows packaging formats:

1. **Per-User NSIS Setup (`*-setup.exe`)** — standalone installer (`installMode: "currentUser"`, `%LOCALAPPDATA%\Programs\Tinsley-VM`) built via `pnpm --dir app/ui exec tauri build --bundles nsis`.
2. **MSIX Package (`Tinsley-VM_<ver>_x64.msix`)** — modern Windows 10 (22H2+) / Windows 11 package built via `cargo xtask package-msix` using the Windows 10/11 SDK `makeappx.exe` and `packaging/msix/AppxManifest.xml.tpl`.

---

## 1. Why MSIX Solves Windows 11 Smart App Control (SAC) & Antivirus Friction

On Windows 11 systems with **Smart App Control (SAC)** enabled in Enforce mode, unsigned standalone executables — and any unsigned child binaries they spawn (such as `qemu-system-x86_64.exe` and `qemu-img.exe`) — can be blocked unless signed by a trusted certificate.

MSIX provides **whole-package BlockMap signing**:
- During `makeappx.exe pack`, every file inside the package (`Tinsley-VM.exe`, `tinsley.exe`, `runtime\qemu\qemu-system-x86_64.exe`, `runtime\qemu\qemu-img.exe`, and all QEMU `.dll` dependencies) is hashed in 64 KiB blocks into `AppxBlockMap.xml`.
- When the `.msix` is signed (either automatically by **Microsoft Store** at zero certificate cost, or locally with `signtool.exe`), `AppxSignature.p7x` signs the entire `AppxBlockMap.xml`.
- The Windows kernel (`ci.dll` / `AppXDeploymentServer`) validates the BlockMap integrity of every bundled binary inside `C:\Program Files\WindowsApps\<PackageFullName>\` at launch, trusting `Tinsley-VM.exe`, `tinsley.exe`, and `qemu-system-x86_64.exe` under Windows 11 Smart App Control without needing to modify upstream QEMU PE headers.

### Architectural Design for MSIX Compatibility

`AppxManifest.xml.tpl` is specifically engineered for local virtualization workloads:
- **`runFullTrust` + `Windows.FullTrustApplication`**: Allows `Tinsley-VM.exe` and `tinsley.exe` to access Windows Hypervisor Platform (`WinHvPlatform.dll` / WHPX), Windows Job Objects (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), Named Mutexes, and loopback SLIRP sockets.
- **VFS & Registry Write Virtualization Disabled**:
  ```xml
  <desktop6:FileSystemWriteVirtualization>disabled</desktop6:FileSystemWriteVirtualization>
  <desktop6:RegistryWriteVirtualization>disabled</desktop6:RegistryWriteVirtualization>
  ```
  Disabling MSIX VFS copy-on-write guarantees that 32 GiB sparse `.qcow2` virtual disks (`system.qcow2` and `home.qcow2`) and multi-hundred-megabyte image downloads in `%USERPROFILE%\.tinsley-vm\` (or custom `D:\` / `E:\` storage directories) write directly to native NTFS with full WHPX I/O performance, and ensures user `/home/tinsley` data survives app updates or uninstalls unless explicitly deleted.
- **`tinsley.exe` CLI Execution Alias**: `<uap5:AppExecutionAlias>` automatically registers `tinsley.exe` in `%LOCALAPPDATA%\Microsoft\WindowsApps` on the user's `PATH`, so students can run `tinsley doctor`, `tinsley vm start`, and `tinsley ssh` directly in Windows Terminal immediately after installing from Microsoft Store.

---

## 2. Publishing to Microsoft Store (Partner Center — Recommended, Free Store Signing)

When publishing through **Microsoft Partner Center**, you **DO NOT** need to purchase an external OV/EV code-signing `.pfx` certificate. Microsoft Store accepts an **unsigned `.msix`** and signs it with Microsoft's root-trusted Store CA.

### Step 1: Retrieve Product Identity from Partner Center

1. Sign in to [Microsoft Partner Center](https://partner.microsoft.com/dashboard) and reserve your app name (e.g., `Tinsley-VM`).
2. Navigate to **Product management → Product identity** and copy the exact values assigned to your account:
   - **Package/Identity/Name** (e.g., `12345YourStudio.TinsleyVM`)
   - **Package/Identity/Publisher** (e.g., `CN=XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX`)
   - **Package/Properties/PublisherDisplayName** (e.g., `YourStudio`)

> **Important**: `Identity/@Name`, `Identity/@Publisher`, and `Properties/PublisherDisplayName` inside `AppxManifest.xml` MUST match Partner Center character-for-character, or the Store upload validator will reject the `.msix`.

### Step 2: Build the Unsigned Store `.msix`

Ensure release binaries (`app/src-tauri/target/release/tinsley-vm.exe` and `target/release/tinsley.exe`) and `runtime/qemu/` are built, then run:

```powershell
cargo xtask package-msix `
  --identity-name "12345YourStudio.TinsleyVM" `
  --publisher "CN=XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX" `
  --display-name "Tinsley-VM" `
  --publisher-display-name "YourStudio"
```

This outputs an unsigned, Store-ready package at:
`target\bundle\msix\Tinsley-VM_0.3.0_x64.msix`

### Step 3: Submit in Partner Center

1. In Partner Center, open a new submission and upload `target\bundle\msix\Tinsley-VM_0.3.0_x64.msix` under **Packages**.
2. Because `AppxManifest.xml` declares `<rescap:Capability Name="runFullTrust" />` and `<rescap:Capability Name="unvirtualizedResources" />`, fill in the short **Restricted capability justification** box in Submission Options:
   > *"Tinsley-VM is a local Linux computer networking lab manager for Windows desktop education. It requires `runFullTrust` to invoke its bundled open-source QEMU hypervisor (`qemu-system-x86_64.exe`) using Windows Hypervisor Platform (WHPX) and Win32 Job Objects, and `unvirtualizedResources` so large `.qcow2` virtual disk files in `%USERPROFILE%\.tinsley-vm` write directly to NTFS without MSIX VFS copy-on-write overhead."*
3. Complete Store listings/screenshots and click **Submit to the Store**.

---

## 3. Direct Sideloading & Enterprise / Classroom Distribution (`signtool.exe`)

To install `.msix` directly outside Microsoft Store (e.g., university lab deployment or local developer testing), Windows requires the `.msix` to be signed with a certificate trusted in the target machine's `LocalMachine\TrustedPeople` or `LocalMachine\Root` store.

### Option A: Sign with an Existing Commercial / Enterprise Certificate (`.pfx` or Store Thumbprint)

```powershell
# Using a PFX file:
cargo xtask package-msix `
  --publisher "CN=Your Organization, O=Your Organization, C=CN" `
  --pfx "C:\certs\codesign.pfx" `
  --pfx-password "<PFX_PASSWORD>"

# Or using a certificate already in CurrentUser\My (by SHA-1 thumbprint):
cargo xtask package-msix `
  --publisher "CN=Your Organization, O=Your Organization, C=CN" `
  --cert-sha1 "0123456789ABCDEF0123456789ABCDEF01234567"
```

*(Note: `Identity/@Publisher` MUST exactly match the `Subject` string of your signing certificate!)*

### Option B: Local Developer Self-Signed Sideloading (`--self-sign-dev`)

For local testing on a Windows 10/11 development PC:

1. Generate and sign with a temporary developer certificate:
   ```powershell
   cargo xtask package-msix --self-sign-dev
   ```
   *(Or manually create a self-signed code-signing certificate with PowerShell `New-SelfSignedCertificate -Type Custom -Subject "CN=Tinsley-VM-Dev" -KeyUsage DigitalSignature -FriendlyName "Tinsley-VM Dev Cert" -CertStoreLocation "Cert:\CurrentUser\My" -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}")`.)*
2. Trust the exported `.cer` in an elevated PowerShell prompt (one-time setup on the test machine):
   ```powershell
   Import-Certificate -FilePath "target\bundle\msix\tinsley-dev.cer" -CertStoreLocation "Cert:\LocalMachine\TrustedPeople"
   ```
3. Install the MSIX package:
   ```powershell
   Add-AppxPackage -Path "target\bundle\msix\Tinsley-VM_0.3.0_x64.msix"
   ```
4. Launch **Tinsley-VM** from the Start Menu or run `tinsley doctor` directly in Windows Terminal!
