# Changelog

All notable changes to **NtscVM-Cage** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.2.0] - 2026-12-22

### Reliability, Diagnostics & Auto-Updater
- **Live Provisioning Log Streaming (`ntscvm-core`, `app/src-tauri`, `app/ui`)**: Added ANSI/control-code stripping and secret redaction (`diagnose::strip_ansi_and_control`), incremental line-buffered `serial.log` tailing (`create_and_provision_instance_with_logs`), `last-provision-failure.log` preservation inside failed runs and diagnostic bundles, and a minimalist `ProvisionLogPanel` in the Deploy Wizard and Settings page with `All / Host / Guest / Serial` source filtering.
- **Structured Failure Diagnosis & One-Click Remediation (`diagnose.rs`, `DiagnosisCard.tsx`)**: Added root-cause classifier covering `whpx_disabled`, `disk_space_low`, `qemu_blocked`, `unprovisioned_image`, `provision_timeout`, `mirror_timeout`, and generic failures, paired with safe one-click actions (elevated UAC `dism.exe` WHPX enablement, temporary `.part/.tmp/.checksum` download cache cleanup, Windows Registry / env / localhost host proxy auto-detection, mirror re-probing, Deploy Wizard navigation, install directory opener, and sanitized diagnostic zip export).
- **Fast Provisioning, Cold Boot & Unprovisioned Cloud Image Guard (`manager.rs`, `qemu.rs`, `provisioner.rs`, `ntscvm-agent`)**: Prevented raw unprovisioned `*-cloud-amd64.qcow2` files from being booted as prebuilt images (returning `Uninitialized` with wizard guidance instead of timing out after 60s), switched mirror selection to parallel 2 MB Range throughput benchmarking (`speed_download` across USTC/TUNA/Tencent/Aliyun/Official) so high-throughput mirrors beat throttled low-RTT CDNs, slimmed the Desktop toolkit by >60% (core XFCE + `fonts-wqy-microhei` + `tigervnc-tools`), added `cache=unsafe` during ephemeral NoCloud baking + APT `Acquire::Languages "none"` / `--force-unsafe-io` + live serial APT/DNF package progress + inline Step-3 diagnosis on failure, added QEMU `-boot menu=off,strict=on` and `-device virtio-rng-pci`, `GRUB_TIMEOUT=0`, disabled slow `*-wait-online` services & daily background timers, removed `network-online.target` blocking from `ntscvm-agent.service`, cached root-resize completion across boots, and tightened readiness polling to `200ms`.
- **Desktop Reliability & Seamless Agent Hot-Sync (`desktop.py`, `bootstrap.py`, `DesktopPage.tsx`, `manager.rs`)**: Added `tigervncpasswd` lookup plus a bit-exact pure-Python RFB DES fallback for `~/.vnc/passwd`, fixed guest `websockify` bind address (`0.0.0.0:6080 -> 127.0.0.1:5901`) for QEMU SLIRP forwarding, upgraded `.vnc/xstartup` to `dbus-launch --exit-with-session startxfce4`, injected `DISPLAY` in Desktop quick-launch buttons, and added automatic one-time embedded guest-agent hot-sync on boot (`EMBEDDED_AGENT_REV`) so existing provisioned VMs upgrade without re-provisioning.
- **User-Controlled Download Proxy (`downloader.rs`, `WizardPage.tsx`, `SettingsPage.tsx`, `ntscvm-cli`)**: Defaulted mirror probing and image downloads to strict direct mode (`.no_proxy()`) so domestic mirrors bypass unwanted system proxies, with an explicit Direct / Proxy selector + port auto-detect in the Deploy Wizard, a persistent Settings toggle, and `--use-proxy` / `--proxy-port` CLI flags.
- **CLI Diagnostics Parity (`ntscvm-cli`)**: Added `ntscvm diagnose`, `ntscvm logs`, `ntscvm cache clean`, `ntscvm proxy detect`, and `ntscvm instance create --verbose` live log streaming + structured error diagnostics.
- **Official Auto-Updater (`tauri-plugin-updater`)**: Integrated `tauri-plugin-updater` v2 with GitHub Releases `latest.json` verification, compile-time public key wiring (`NTSCVM_UPDATER_PUBKEY`), graceful unsigned/dev fallback, and minimalist Software Updates controls in Settings.
- **End-to-End Provisioning CI & Code Signing Pipeline (`.github/workflows`)**: Added Linux KVM 5-distro provisioning + Guest Agent E2E workflow (`e2e-provision.yml`) alongside Windows TCG smoke testing, Linux `/dev/kvm` & `/proc/<pid>` lifecycle support in `ntscvm-core`, and optional Azure Trusted Signing / PFX Authenticode + Tauri minisign updater artifact publishing in `release.yml` (documented in `docs/CODE_SIGNING.md`).

## [0.1.3] - 2026-12-15

### Performance & Motion
- **Frontend Bundle Splitting & Lazy Keep-Alive (`app/ui`)**: Converted `Terminal`, `Desktop`, `Wizard`, `Toolkits`, `Ports`, `Files`, and `Settings` views to `React.lazy` routes with `novnc` isolated into a dedicated lazy chunk, and deferred mounting `TerminalPage`/`DesktopPage` until first visit while preserving active PTY/noVNC sessions across tab switches.
- **Adaptive Polling & Zero Telemetry Re-Render Sidebar (`useVmSnapshot`, `App`, `Sidebar`)**: Added state/route-aware polling intervals (`1500ms` transitions, `2000ms` active Overview/Ports telemetry, `5000ms` Running secondary views, `8000ms` idle/stopped), memoized all page components, and decoupled `Sidebar` from `health`/`host` telemetry updates.
- **GPU-Composited Micro-Motion & Reduced-Motion Support (`index.css`, `HostFootprintCard`, `WizardPage`)**: Replaced layout-reflowing `transition: width` bars with GPU-composited `transform: scaleX(...)` `.hairline-layer` indicators, added crisp 120–160ms compositor `cubic-bezier(0.2, 0, 0, 1)` transitions for page switches, modals, drawers, and tactile button presses, applied `tabular-nums` & CSS `contain: layout style`, and honored `@media (prefers-reduced-motion: reduce)`.
- **Rust Host Snapshot Caching & Parallelism (`ntscvm-core`, `app/src-tauri`)**: Added mtime/size-validated `VmManager` config caching, persistent `AgentClient` connection-pool reuse, cached `InstallDriveInfo`, and concurrent `tokio::join!` execution of guest health polling and blocking Win32 host metric sampling.
- **Guest Agent `/proc` Incremental Caching (`ntscvm_agent/metrics.py`)**: Parsed `/proc/net/{tcp,tcp6,udp,udp6}` listening inodes before scanning `/proc/<pid>/fd`, cached unchanged PID/inode mappings (`15s` TTL) with deferred `comm` reads and sorted-PID early-exit, and added short-TTL caching for `read_disk()` (`10s`) and primary NIC detection (`30s`).

## [0.1.2] - 2026-12-15

### Added
- **Multi-Distro Cloud Presets**: Added `Ubuntu 24.04 LTS`, `CentOS Stream 9`, `Fedora Cloud 42`, and `Kali Linux` alongside `Debian 13` in `images-manifest.json` (`schemaVersion: 2`), backed by official checksum verification, `.tar.xz` -> `qcow2` conversion, and first-boot NoCloud seed provisioning (`crates/ntscvm-core/src/provisioner.rs`).
- **Multi-Instance Lifecycle**: Isolated per-instance storage (`vm/<id>/system.qcow2` + `home.qcow2`), sidebar instance switcher dropdown, `ntscvm instance` CLI commands, and 1-at-a-time VM switching & deletion while preserving legacy `v0.1.0`/`v0.1.1` `vm/` layouts.
- **Modular Toolkits & Toolkits Page**: Added 5 cross-distro toolkits (`net_core`, `packet_sec`, `web_lab`, `dev_build`, `desktop`) selectable in the Deploy Wizard and installable post-boot from the new `Toolkits` UI page, `/v1/packages/{catalog,install}`, and `ntscvm pkg`.
- **Host SSH Key Auto-Import**: Automatic discovery & injection of Windows `%USERPROFILE%\.ssh\id_{ed25519,rsa,ecdsa}.pub` plus custom public keys, Windows `icacls` private key NTFS ACL hardening, and guest SELinux `restorecon` handling.
- **Install Drive Guidance**: Added `install_drive` Doctor check and non-system-drive warning banner explaining Windows NTFS ACL / WHPX / Defender consequences, paired with C-drive vs non-C-drive pros/cons in the Deploy Wizard.

### Changed & Fixed
- **Security & Desktop Fixes**: Replaced hardcoded `ntsc` / `-SecurityTypes None` defaults with persisted `secrets.json` VNC/RDP credentials passed via `fw_cfg` and `NoVncCanvas`, plus copyable RDP credentials and `firefox-esr`/`firefox` launcher fallback.
- **Guest & Host Stability**: Switched packet capture default interface to `auto`, added ext4/XFS/Btrfs `[subvol]` root filesystem expansion, fixed NoCloud SMBIOS `ds=nocloud-net` provisioning & direct `Xvnc :1` desktop startup, moved blocking Tauri IPC commands onto `spawn_blocking`, replaced WinForms PowerShell dialogs with native Win32 UTF-16 file/folder/save pickers and `ShellExecuteExW` launchers, added cross-process `config.json` `LockFile`/`UnlockFile` + `MoveFileExW` retry, stopped running VMs cleanly before disk reset, added port forward enable/disable toggle, and fixed Xterm resize fit on tab switch.
- **UI Polish**: Removed unnecessary header subtitles and micro-copy while keeping `USTC / TUNA / Aliyun` mirror descriptions, added `USTC / TUNA / Aliyun` `dnf` mirror generation, and eliminated AI visual/copy slop (`kill-ai-slop`).

## [0.1.1] - 2026-12-14

### Added
- **Windows Host & QEMU Process Telemetry (`ntscvm-core`, `app/src-tauri`)**:
  - Added `HostMetricsSampler` (`crates/ntscvm-core/src/host_metrics.rs`) using Win32 `GetSystemTimes`, `GlobalMemoryStatusEx`, `GetProcessTimes`, and `K32GetProcessMemoryInfo` to report host logical cores, host total CPU/RAM utilization, and QEMU process CPU/Working Set footprint inside `AppSnapshot.host`.
  - Added `HostFootprintCard` (`app/ui/src/components/HostFootprintCard.tsx`) with stacked hairline comparison bars (`QEMU Process` vs `OS & Other Apps`) and dynamic headroom load badge.
- **Minimalist High-Whitespace UI & Branding (`app/ui`)**:
  - Added Light theme default (`#fafafa` canvas / `#ffffff` surfaces / `1px` hairlines) with 1-click Dark theme toggle (`localStorage` persisted `ntscvm-theme` + `document.documentElement.dataset.theme`).
  - Redesigned brand icon (`BrandLogo.tsx` & inline SVG favicon in `index.html`) as a crisp `48×48` (`32×32` mobile) caged Linux penguin (Tux).
  - Replaced fixed wide sidebar with a collapsible minimalist left sidebar (`Sidebar.tsx`: `244px` expanded ↔ `68px` icon-only rail with hover tooltips on desktop; off-canvas slide-over drawer + mobile topbar + bottom quick nav below `860px`).
  - Added 60s rolling SVG telemetry sparklines (`Sparkline.tsx`) on Overview, custom accessible `ConfirmDialog` (`role="alertdialog"`, `Escape` + backdrop close) replacing `window.confirm`, and lowered Tauri `minWidth`/`minHeight` to `360×580` in `app/src-tauri/tauri.conf.json`.

### Changed & Fixed
- Replaced overlapping `setInterval` polling with sequential `useVmSnapshot` + structural sharing (`reconcileSnapshot`), in-flight deduplication, and `document.hidden` visibility pausing.
- Replaced O(N²) base64 loop in `FilesPage.tsx` with chunked encoding (`bytesToBase64`), added clean offline empty state when VM is stopped, enforced strict `1..=65535` integer port validation in `PortsPage.tsx`, fixed capture-stop banner persistence in `OverviewPage.tsx`, preserved dirty form drafts in `SettingsPage.tsx`, and added timer unmount cleanup (`useSafeTimeout`).
- Bumped application version to `0.1.1` across Rust Workspace, CLI, `xtask`, Tauri app, React UI, and Guest Agent (keeping `0.1.0` `.qcow2` image filenames compatible); expanded test suite to 31 Rust + 12 Vitest + 17 Python pytest cases.

## [0.1.0] - 2026-12-08

### Added
- **Rust Core & CLI (`ntscvm-core`, `ntscvm-cli`)**:
  - Windows environment diagnostics (`ntscvm doctor`: OS build, disk space, WebView2, WHPX detection with `dism` remediation & TCG fallback, QEMU runtime integrity).
  - Multi-mirror concurrent speed-probing downloader with HTTP `206` Range resume, `Content-Range` validation, corrupt-mirror failover, strict SHA-256 verification, and local `.qcow2` import.
  - QEMU lifecycle & dual-disk isolation (`system.qcow2` relative backing overlay + `home.qcow2` `/home` data disk), `fw_cfg` diskless runtime injection, Win32 `JobObject` (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) protection, per-data-dir `InstanceLock`, and dual-granularity resets (`system` / `factory` / `upgrade-desktop`).
  - Async QMP client for zero-restart dynamic `hostfwd_add` / `hostfwd_remove` port forwarding and graceful `system_powerdown`.
  - Sanitized diagnostic bundle exporter (`logs/events.jsonl` + redacted config/runtime state).
- **Guest Stack (`ntscvm-agent`, Debian 13 Layered Images)**:
  - Python `asyncio` + `aiohttp` guest daemon (`:7700`) with constant-time Bearer token auth, systemd `ConditionPathExists` build/runtime isolation, background APT mirror speed probe, proxy sync (`10.0.2.2:<port>`), and auto-discovery of active listening TCP/UDP ports.
  - Non-root `ntsc` PTY WebSocket shell & `/v1/exec` with `wireshark` and `sudo` supplementary groups, mutually exclusive `TigerVNC/websockify` and `xrdp` desktop session manager, symlink-safe `/v1/files*` transfer, and edge `tcpdump` `.pcapng` capture.
  - Layered Debian 13 (Trixie) image build recipes (`base` CLI networking toolkit + `desktop` XFCE4/noVNC/xrdp/Wireshark/Firefox ESR overlay).
- **Desktop Application (`app/src-tauri`, `app/ui`)**:
  - Tauri v2 + React 19 + TypeScript UI (`zh-CN` default & `en-US`) with 7 views: Setup Wizard, Overview & Live SLIRP Topology Map, Multi-tab `xterm.js` Terminal + Networking Cheat Sheet Drawer, Embedded `noVNC` + Windows `mstsc.exe` RDP Desktop, QMP Port Mapping + Auto-Discovery Banner, File Explorer/Transfer, and Settings.
- **Packaging & Distribution (`xtask`, `packaging/msix`)**:
  - Portable ZIP (`NtscVM-Cage_v0.1.0_x64-portable.zip`), NSIS per-user installer (`NtscVM-Cage_0.1.0_x64-setup.exe`), and Store-ready MSIX (`NtscVM-Cage_0.1.0_x64.msix`) with `SHA256SUMS.txt`.
- **Verification & Security Audit**:
  - Full `v0.1.0` security & architecture audit completed and verified (`docs/audits/CODE_REVIEW_v0.1.0.md`); Rust (29/29), Python `pytest` (17/17), UI `vitest` (6/6), Portable smoke test, and live WHPX E2E regression passed.
