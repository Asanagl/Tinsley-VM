# Tinsley-VM Cross-Layer Architecture Contracts

> **Authority**: This specification defines the authoritative wire protocols, JSON schemas, domain DTOs, state machines, and dual-disk lifecycle contracts across `tinsley-core` (Rust), `tinsley-cli` (Rust), `app/src-tauri` + `app/ui` (Tauri v2 + React 19 TypeScript), `guest/agent` (`tinsley-agent` Python 3 `asyncio`/`aiohttp`), and `xtask`. All layers MUST strictly conform to these contracts and [`plan.md`](../plan.md) Sections 5–10.

---

## 1. Global Serialization & Naming Conventions

1. **JSON Field Casing**: **Canonical `snake_case`** across ALL JSON struct fields (`tinsley-core` DTOs, Tauri IPC payloads, `config.json`, `runtime.json`, `fw_cfg.json`, `images-manifest.json`, `dependencies.json`, `events.jsonl`, and `tinsley-agent` HTTP/WebSocket APIs).
   - Examples: `host_port`, `guest_port`, `bind_addr`, `auto_detected`, `memory_mb`, `agent_token`, `whpx_available`.
   - *Resilience rule*: Rust DTOs in `crates/tinsley-core/src/arch.rs` include `#[serde(alias = "...")]` for alternative field/variant spellings during deserialization, and serialize deterministically to the canonical field names below.
2. **Enum Wire Representation**:
   - `VmState` (PascalCase matching `plan.md` §5.3 state machine & UI `types.ts`, with lowercase serde aliases accepted):
     `"Uninitialized" | "Downloading" | "Stopped" | "Starting" | "Running" | "Stopping" | "Resetting" | "Error"`
   - `ImageTier`: `"base" | "desktop"`
   - `AccelMode`: `"whpx" | "tcg"` (plus `"auto"` accepted in config preference, resolved at runtime to `"whpx"` or `"tcg"`)
   - `DesktopMode`: `"none" | "vnc" | "rdp"` (deserializers also accept `"novnc"` → `"vnc"` and `"xrdp"` → `"rdp"`)
   - `ResetMode`: `"system_only" | "factory" | "upgrade_desktop"`
   - `Protocol`: `"tcp" | "udp"`
   - `CheckStatus`: `"pass" | "warn" | "fail"`
3. **Loopback Isolation & Secret Redaction**:
   - QMP (`-qmp tcp:127.0.0.1:<qmp_port>,server=on,wait=off`) and Agent forwarding (`hostfwd=tcp:127.0.0.1:<agent_port>-:7700`) MUST bind strictly to `127.0.0.1` — never `0.0.0.0`.
   - User-defined `PortForwardRule` entries default to `bind_addr: "127.0.0.1"`. Switching to `"0.0.0.0"` requires explicit LAN-exposure confirmation in UI/CLI.
   - Diagnostic bundle export MUST exclude `secrets.json`, `ssh/id_ed25519`, `vm/fw_cfg.json`, and redact `agent_token` / `vnc_password` from `runtime.json` and `logs/events.jsonl`.

---

## 2. Shared Domain DTOs (`tinsley_core::arch` ↔ Tauri IPC ↔ TypeScript UI)

### 2.1 `VmConfig` (`%USERPROFILE%\.tinsley-vm\config.json`)

```json
{
  "tier": "base",
  "vcpus": 2,
  "memory_mb": 1536,
  "accel": "whpx",
  "storage_dir": "C:\\Users\\Student\\.tinsley-vm",
  "apt_mirror": "auto",
  "host_proxy_port": null,
  "port_forwards": [
    {
      "id": "pf-http-8080",
      "name": "Nginx 实验站",
      "protocol": "tcp",
      "bind_addr": "127.0.0.1",
      "host_port": 8080,
      "guest_port": 80,
      "auto_detected": false,
      "enabled": true
    }
  ],
  "system_disk_gb": 32,
  "home_disk_gb": 32,
  "default_desktop_mode": "none",
  "language": "zh-CN",
  "setup_completed": false
}
```

- **Tier Default Quotas** (plan.md §7.1):
  - `base` (Terminal-only): `vcpus = 2`, `memory_mb = 1536`
  - `desktop` (Lightweight XFCE + Wireshark + Firefox): `vcpus = 4`, `memory_mb = 3072`

### 2.2 `PortForwardRule` & `DetectedPort` (plan.md §7.2)

- **`PortForwardRule`**:
  ```json
  {
    "id": "pf-http-8080",
    "name": "Nginx 实验站",
    "protocol": "tcp",
    "bind_addr": "127.0.0.1",
    "host_port": 8080,
    "guest_port": 80,
    "auto_detected": false,
    "enabled": true
  }
  ```
  - QMP HMP commands executed on `net0`:
    - Add: `hostfwd_add net0 <protocol>:<bind_addr>:<host_port>-:<guest_port>`
    - Remove: `hostfwd_remove net0 <protocol>:<bind_addr>:<host_port>`
- **`DetectedPort`** (auto-discovered inside Guest, excluding internal ports `7700` and `5901`):
  ```json
  {
    "protocol": "tcp",
    "port": 8000,
    "process_name": "python3",
    "pid": 1094,
    "bind_addr": "0.0.0.0"
  }
  ```
  *(Rust `DetectedPort` accepts `process` as serde alias for `process_name`, and `guest_port` as alias for `port`, seamlessly bridging `tinsley-agent` `/v1/healthz` and Tauri UI.)*

### 2.3 `DoctorCheck` & `DoctorReport` (plan.md §7.3 & §12)

```json
{
  "passed": true,
  "whpx_available": true,
  "recommended_accel": "whpx",
  "dism_command": "dism /online /enable-feature /featurename:HypervisorPlatform /all /norestart",
  "os_build": 26100,
  "free_disk_bytes": 68719476736,
  "total_memory_mb": 32768,
  "checks": [
    {
      "id": "os",
      "name": "Windows OS Version (x64)",
      "status": "pass",
      "message": "Windows 11 x64 (Build 26100)",
      "remediation": null,
      "blocking": true
    },
    {
      "id": "whpx",
      "name": "WHPX Hardware Virtualization",
      "status": "warn",
      "message": "Windows Hypervisor Platform disabled; TCG software emulation fallback available",
      "remediation": "dism /online /enable-feature /featurename:HypervisorPlatform /all /norestart",
      "blocking": false
    }
  ]
}
```

Mandatory checks performed by `doctor` (plan.md §7.3):
1. `os`: Windows 10 22H2 (build `>= 19045`) or Windows 11 on `x86_64` (`blocking: true`).
2. `disk`: Available free disk space (`< 4 GiB` → `fail`/`blocking: true`; `< 8 GiB` → `warn`).
3. `webview2`: Microsoft Edge WebView2 runtime presence (`blocking: false` for CLI).
4. `whpx`: WHPX capability check; if disabled, status `warn` (`blocking: false`) with exact `dism_command` remediation and automatic fallback to `AccelMode::Tcg`.
5. `qemu`: Bundled `qemu-system-x86_64.exe` / `qemu-img.exe` presence, integrity, and Windows 11 Smart App Control (SAC) / antivirus execution check (`blocking: true` if blocked or missing).

### 2.4 `RuntimeState` (`vm/runtime.json`) & `HealthSnapshot`

- **`RuntimeState`**:
  ```json
  {
    "state": "Running",
    "tier": "base",
    "accel": "whpx",
    "qemu_pid": 18420,
    "qmp_port": 14444,
    "agent_port": 17700,
    "ssh_port": 2222,
    "novnc_port": 16080,
    "rdp_port": 13389,
    "agent_token": "<per-boot-random-token>",
    "started_at": "2026-12-07T13:01:05Z",
    "error_message": null,
    "active_forwards": []
  }
  ```
- **`HealthSnapshot`** (UI/Core normalized telemetry snapshot derived from `GET /v1/healthz`):
  ```json
  {
    "ready": true,
    "cpu_percent": 14.2,
    "ram_used_mb": 412,
    "ram_total_mb": 1536,
    "disk_used_gb": 2.4,
    "disk_total_gb": 32.0,
    "uptime_secs": 1842,
    "rx_bytes": 18420000,
    "tx_bytes": 4120000,
    "rx_bps": 128400,
    "tx_bps": 34200,
    "desktop_mode": "none",
    "desktop_running": false,
    "capture_active": false,
    "capture_file": null,
    "listening_ports": []
  }
  ```
- **`HostMetrics`** (sampled Windows host CPU/RAM and QEMU process footprint):
  ```json
  {
    "logical_cores": 16,
    "cpu_total_percent": 26.9,
    "qemu_cpu_percent": 4.1,
    "ram_total_mb": 32768,
    "ram_used_mb": 11592,
    "qemu_ram_mb": 942
  }
  ```
- **`AppSnapshot`** (combined UI polling envelope):
  `{ "config": VmConfig, "runtime": RuntimeState, "health": HealthSnapshot | null, "host": HostMetrics | null }`

---

## 3. `fw_cfg` Runtime Injection Schema (plan.md §4 & §7.1)

- **Host QEMU Flag**:
  `-fw_cfg name=opt/tinsley/runtime,file=<STORAGE_ROOT>\vm\fw_cfg.json`
- **Guest Kernel Path**:
  `/sys/firmware/qemu_fw_cfg/by_name/opt/tinsley/runtime/raw`
  *(With `TINSLEY_FW_CFG_PATH` environment variable override for local testing outside QEMU.)*

### Exact `FwCfgPayload` JSON Schema

```json
{
  "schema_version": 1,
  "agent_token": "8f4e2b9c7a1d6034e5f812a93c7b4d0e6f1a2b3c4d5e6f708192a3b4c5d6e7f8",
  "ssh_public_keys": [
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI... tinsley-host"
  ],
  "hostname": "tinsley",
  "desktop_mode": "none",
  "host_proxy_port": null,
  "auto_apt_mirror": true
}
```

### Guest Boot Processing Order (`tinsley-agent`)

1. Load `FwCfgPayload` from `TINSLEY_FW_CFG_PATH` or `/sys/firmware/qemu_fw_cfg/by_name/opt/tinsley/runtime/raw` (stripping trailing NUL bytes).
2. Activate `agent_token` authentication middleware on `:7700`.
3. Expand root partition idempotently (`growpart /dev/vda 1` + `resize2fs`).
4. Format `/dev/vdb` (`home.qcow2`) as `ext4` on first boot if unformatted, mount to `/home`, and initialize `/home/tinsley` + `/home/tinsley/captures` owned by `tinsley:tinsley`.
5. Provision `ssh_public_keys` idempotently into `/home/tinsley/.ssh/authorized_keys` (`0700` / `0600`).
6. Sync or clear `http://10.0.2.2:<host_proxy_port>` in `/etc/apt/apt.conf.d/99tinsley-proxy` and `/etc/profile.d/tinsley-proxy.sh`.
7. Run idempotent first-boot Debian 13 APT mirror speed probe when `auto_apt_mirror == true`.
8. Start initial desktop mode if `desktop_mode` is `"vnc"` or `"rdp"` (`"xrdp"`).

---

## 4. Guest `tinsley-agent` Wire Protocol (`:7700`, Bearer Token)

### 4.1 Authentication Middleware

- **HTTP REST (`/v1/*`)**: Requires `Authorization: Bearer <agent_token>` header (`hmac.compare_digest`).
- **WebSocket (`GET /v1/pty`)**: MUST accept EITHER `Authorization: Bearer <agent_token>` header (used by Rust/CLI clients) **OR** query parameter `?token=<agent_token>` (required by WebView2/browser `new WebSocket(url)` which cannot send custom HTTP headers).
- Missing or invalid token returns `401 Unauthorized`:
  `{ "error": "unauthorized", "message": "Invalid or missing Bearer token" }`

### 4.2 `GET /v1/healthz`

Returns `200 OK` (`AgentHealthzWire` in `tinsley_core::arch`, converted to `HealthSnapshot` via `HealthSnapshot::from_agent_wire`):

```json
{
  "ready": true,
  "uptime_sec": 142,
  "cpu_percent": 6.4,
  "memory": {
    "total_bytes": 3221225472,
    "used_bytes": 612368384,
    "percent": 19.01
  },
  "disk": {
    "root_total_bytes": 33554432000,
    "root_used_bytes": 3145728000,
    "home_total_bytes": 33554432000,
    "home_used_bytes": 52428800
  },
  "network": {
    "interface": "eth0",
    "rx_bytes": 18452910,
    "tx_bytes": 2410920
  },
  "desktop": {
    "mode": "vnc",
    "status": "running",
    "vnc_port": 5901,
    "novnc_port": 6080,
    "rdp_port": 3389
  },
  "capture": {
    "active": false,
    "file_path": null
  },
  "listening_ports": [
    {
      "protocol": "tcp",
      "bind_addr": "0.0.0.0",
      "port": 8000,
      "pid": 2194,
      "process": "python3"
    }
  ]
}
```

### 4.3 `WS /v1/pty` (Interactive Multi-Tab Pseudo-Terminal)

- **URL**: `ws://127.0.0.1:<agent_port>/v1/pty?cols=120&rows=32&token=<agent_token>`
- **Frame Protocol**:
  - **Client → Agent**:
    - **Binary Frame**: Raw stdin bytes written directly to PTY.
    - **Text Frame**:
      - JSON Resize Control: `{"type": "resize", "cols": 120, "rows": 32}` → resizes PTY window (`TIOCSWINSZ`).
      - Plain UTF-8 text (non-control frame): Written directly as UTF-8 bytes to PTY stdin.
  - **Agent → Client**:
    - **Binary Frame**: Raw PTY stdout/stderr bytes streamed directly to `@xterm/xterm`.

### 4.4 `POST /v1/exec`

- **Request** (`ExecRequest`):
  ```json
  {
    "command": "ip -br addr",
    "cwd": "/home/tinsley",
    "timeout_sec": 30
  }
  ```
- **Response `200 OK`** (`ExecResponse`):
  ```json
  {
    "exit_code": 0,
    "stdout": "lo UNKNOWN 127.0.0.1/8\neth0 UP 10.0.2.15/24\n",
    "stderr": "",
    "timed_out": false
  }
  ```

### 4.5 `POST /v1/desktop/start` · `POST /v1/desktop/stop` · `POST /v1/desktop/mode`

Enforces session mutex between `TigerVNC (:5901) + websockify (:6080)` and `xrdp (:3389)`.

- **`POST /v1/desktop/start`**: `{ "mode": "vnc" }` (accepts `"vnc" | "novnc" | "rdp" | "xrdp"`)
- **`POST /v1/desktop/stop`**: `{}`
- **`POST /v1/desktop/mode`**: `{ "mode": "rdp" }`
- **Response `200 OK`** (`AgentDesktopState`):
  ```json
  {
    "mode": "vnc",
    "status": "running",
    "vnc_port": 5901,
    "novnc_port": 6080,
    "rdp_port": 3389
  }
  ```

### 4.6 `POST /v1/apt/mirror`

- **Request** (`AptMirrorRequest`): `{ "mirror": "auto" }` (`"auto" | "ustc" | "tuna" | "aliyun" | "official"`)
- **Response `200 OK`** (`AptMirrorResponse`):
  ```json
  {
    "selected": "ustc",
    "url": "https://mirrors.ustc.edu.cn/debian",
    "sources_path": "/etc/apt/sources.list.d/debian.sources",
    "latencies_ms": {
      "ustc": 18.4,
      "tuna": 24.1,
      "aliyun": 31.0,
      "official": 195.2
    }
  }
  ```

### 4.7 `POST /v1/network/proxy`

- **Request** (`ProxyConfigRequest`): `{ "enabled": true, "port": 7890 }` (or `{ "enabled": false, "port": null }`)
- **Response `200 OK`** (`ProxyConfigResponse`):
  ```json
  {
    "enabled": true,
    "proxy_url": "http://10.0.2.2:7890",
    "apt_conf_path": "/etc/apt/apt.conf.d/99tinsley-proxy",
    "profile_path": "/etc/profile.d/tinsley-proxy.sh"
  }
  ```

### 4.8 File Operations (`GET /v1/files`, `POST /v1/files/upload`, `GET /v1/files/download`)

All paths are strictly confined beneath `/home/tinsley` (path traversal outside `/home/tinsley` returns `403 Forbidden`).

1. **`GET /v1/files?path=<rel_or_home_path>`** → `200 OK` (`FileListResponse`):
   ```json
   {
     "path": "captures",
     "entries": [
       {
         "name": "edge.pcapng",
         "path": "captures/edge.pcapng",
         "is_dir": false,
         "size": 148204,
         "mtime": 1796648730
       }
     ]
   }
   ```
2. **`POST /v1/files/upload?path=<rel_file_or_dir>`**:
   - Raw `application/octet-stream` with `?path=scripts/test.py` → `{ "path": "scripts/test.py", "size": 1024 }`.
   - Or `multipart/form-data` with field `file` (and optional `path` dir) → `{ "uploaded": [{ "path": "scripts/test.py", "size": 1024 }] }`.
3. **`GET /v1/files/download?path=<rel_file_path>`**:
   - Streams raw file bytes with `Content-Disposition: attachment; filename="<name>"`.

### 4.9 Edge Packet Capture (`POST /v1/capture/start`, `POST /v1/capture/stop`)

- **`POST /v1/capture/start`** — Request (`CaptureStartRequest`):
  ```json
  {
    "name": "http-lab",
    "interface": "eth0",
    "bpf_filter": "not tcp port 7700"
  }
  ```
  Response `200 OK` (`CaptureStartResponse`):
  ```json
  {
    "status": "started",
    "name": "http-lab",
    "interface": "eth0",
    "file_path": "/home/tinsley/captures/http-lab.pcapng",
    "rel_path": "captures/http-lab.pcapng"
  }
  ```
- **`POST /v1/capture/stop`** — Empty `{}` → Response `200 OK` (`CaptureStopResponse`):
  ```json
  {
    "status": "stopped",
    "name": "http-lab",
    "file_path": "/home/tinsley/captures/http-lab.pcapng",
    "rel_path": "captures/http-lab.pcapng",
    "size_bytes": 148204
  }
  ```

---

## 5. Dual-Disk (`system.qcow2` + `home.qcow2`) Lifecycle & Tier-Upgrade State Transitions

### 5.1 Backing Chain Topology (plan.md §6.1 & §6.3)

```text
Read-Only Base Artifacts (<STORAGE_ROOT>\images\):
  debian13-base-<ver>.qcow2
       ▲
       │ (backing_file = "debian13-base-<ver>.qcow2", relative path, qcow2 format)
  debian13-desktop-<ver>.qcow2

Mutable Runtime VirtIO Disks (<STORAGE_ROOT>\vm\):
  1) system.qcow2 (32 GiB sparse qcow2 overlay, /dev/vda)
       └── backing_file -> <STORAGE_ROOT>\images\debian13-base-<ver>.qcow2    (ImageTier::Base)
        OR backing_file -> <STORAGE_ROOT>\images\debian13-desktop-<ver>.qcow2 (ImageTier::Desktop)

  2) home.qcow2   (32 GiB standalone sparse qcow2, /dev/vdb, ext4 mounted at /home)
       └── Independent data disk (NO backing_file)
```

### 5.2 Disk Lifecycle & Reset / Upgrade Transitions

| Transition / Action | Allowed From `VmState` | `system.qcow2` Action | `home.qcow2` Action | Post-State |
| :--- | :--- | :--- | :--- | :--- |
| **Initial Provisioning** | `Uninitialized` / `Downloading` | `qemu-img create -f qcow2 -F qcow2 -b <tier_img> system.qcow2 32G` | `qemu-img create -f qcow2 home.qcow2 32G` (if absent) | `Stopped` |
| **Reset System (`ResetMode::SystemOnly`)** | `Stopped` / `Error` | Delete & recreate `32G` overlay on current tier backing image | **Untouched (`/home/tinsley` 100% preserved)** | `Stopped` |
| **Factory Reset (`ResetMode::Factory`)** | `Stopped` / `Error` | Delete & recreate `32G` overlay | Delete & recreate empty `32G` qcow2 | `Stopped` |
| **Upgrade Base → Desktop (`ResetMode::UpgradeDesktop`)** | `Stopped` / `Error` (after `desktop` layer verified) | Delete & recreate `32G` overlay backed by `debian13-desktop-<ver>.qcow2`; bump config `tier="desktop"`, `vcpus>=4`, `memory_mb>=3072` | **Untouched (`/home/tinsley` 100% preserved)** | `Stopped` |
| **Dirty Boot Recovery** | `Stopped` / `Error` -> `Starting` | `qemu-img check -r leaks system.qcow2` | `qemu-img check -r leaks home.qcow2` | `Starting` |

### 5.3 Process Safety & Graceful Shutdown (plan.md §5.3 & §7.3)

1. **Job Object Guard**: Every `qemu-system-x86_64.exe` child process MUST be bound immediately after spawn to `tinsley_core::job_object::JobObject` (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), guaranteeing kernel-enforced cleanup if the host UI/CLI crashes or is killed.
2. **Graceful ACPI Powerdown**:
   - `Running` → `Stopping`: Send QMP `{"execute": "system_powerdown"}` and await process exit up to **25 seconds**.
   - Fallback after 25s: Send QMP `{"execute": "quit"}` (await up to 3s), then `JobObject::terminate` if still alive → `Stopped`.

---

## 6. Tauri v2 IPC Commands (`app/src-tauri` ↔ `app/ui/src/lib/ipc.ts`)

`app/src-tauri` exposes the following `#[tauri::command]` endpoints matching `app/ui/src/lib/ipc.ts`:

- `cmd_doctor() -> DoctorReport`
- `cmd_get_snapshot() -> AppSnapshot`
- `cmd_probe_mirrors(tier: ImageTier) -> Vec<MirrorProbe>`
- `cmd_download_image(tier: ImageTier) -> { sha256: String }` *(emits `"tinsley://download-progress"` `DownloadProgress` events)*
- `cmd_import_image(tier: ImageTier, file_path: String) -> { sha256: String }`
- `cmd_vm_start() -> RuntimeState`
- `cmd_vm_stop() -> RuntimeState`
- `cmd_vm_restart() -> RuntimeState`
- `cmd_vm_reset_system() -> RuntimeState`
- `cmd_vm_factory_reset() -> RuntimeState`
- `cmd_upgrade_to_desktop() -> RuntimeState`
- `cmd_port_add(rule: NewPortForwardRule) -> PortForwardRule`
- `cmd_port_remove(id: String) -> ()`
- `cmd_open_external_ssh() -> String`
- `cmd_desktop_start(mode: DesktopMode) -> { novnc_port: Option<u16>, rdp_port: Option<u16> }`
- `cmd_desktop_stop() -> ()`
- `cmd_open_rdp() -> String`
- `cmd_guest_exec(command: String) -> { exit_code: i32, stdout: String, stderr: String }`
- `cmd_capture_start(name: Option<String>) -> { file: String }`
- `cmd_capture_stop() -> { file: String }`
- `cmd_files_list(path: String) -> Vec<FileEntry>`
- `cmd_files_upload(dir_path: String, file_name: String, content_base64: String) -> FileEntry`
- `cmd_files_download(path: String) -> { host_path: String }`
- `cmd_update_resources(vcpus: u32, memory_mb: u32) -> VmConfig`
- `cmd_migrate_storage(new_dir: String) -> VmConfig`
- `cmd_apt_mirror() -> { mirror: String, latency_ms: u64 }`
- `cmd_network_proxy(port: Option<u16>) -> { proxy_url: Option<String> }`
- `cmd_export_diagnostics() -> { zip_path: String }`


---

## 7. Packaging Contracts (NSIS & MSIX Store) & Layered `cloud-init` / `fw_cfg` Isolation

### 7.1 Read-Only Install Directory vs Mutable User Data Separation (NSIS & MSIX `WindowsApps`)

Both the Tauri per-user **NSIS installer** (`%LOCALAPPDATA%\Programs\Tinsley-VM\`) and the **MSIX / Microsoft Store package** (`C:\Program Files\WindowsApps\<PackageFullName>\`) MUST treat the application installation directory as **100% immutable and read-only** at runtime:

1. **Zero VFS Virtualization & Zero Writes to `<exe_dir>`**:
   - In MSIX packages, `AppxManifest.xml` declares `<desktop6:FileSystemWriteVirtualization>disabled</desktop6:FileSystemWriteVirtualization>` and `<desktop6:RegistryWriteVirtualization>disabled</desktop6:RegistryWriteVirtualization>` so `%USERPROFILE%\.tinsley-vm\` (and any custom `D:\` / `E:\` `storage_dir`) writes directly to the real NTFS filesystem with zero MSIX container copy-on-write overhead on 32 GiB `.qcow2` sparse virtual disks.
   - Neither `tinsley-core`, `tinsley-cli`, nor `Tinsley-VM.exe` may ever create temporary files, logs, locks, PID files, or downloads inside `<exe_dir>`. All mutable state lives strictly in `AppPaths::data_dir()` (`%USERPROFILE%\.tinsley-vm\`) and `AppPaths::storage_root()`.
2. **Bundled QEMU Runtime Discovery Order (`AppPaths::find_qemu_runtime_dir`)**:
   1. `TINSLEY_RUNTIME_DIR` environment variable (`<dir>\qemu` or `<dir>`)
   2. `<exe_dir>\runtime\qemu\` (MSIX flat layout & Tauri `bundle.resources` `"../../runtime/qemu/": "runtime/qemu/"`)
   3. `<exe_dir>\resources\runtime\qemu\` (nested resource layout fallback)
   4. Ancestors of `<exe_dir>` containing `runtime\qemu\` (development `target\{debug,release}` runs)
   5. `<cwd>\runtime\qemu\`
3. **Image Manifest Discovery Order (`find_images_manifest`)**:
   1. `TINSLEY_IMAGES_MANIFEST` environment variable
   2. `<data_dir>\images-manifest.json` (allows hot manifest updates without modifying read-only `WindowsApps`)
   3. `<exe_dir>\images-manifest.json` (MSIX & NSIS root resource)
   4. `<exe_dir>\resources\images-manifest.json` (Tauri resource subfolder fallback)
   5. `<cwd>\images-manifest.json`
   6. Ancestors of `<exe_dir>` containing `images-manifest.json` (development workspace runs)

### 7.2 Layered NoCloud `cloud-init` vs Runtime `fw_cfg` Systemd Isolation

To keep `cloud-init` one-time provisioning deterministic across all 5 v0.1.2 Linux presets (`debian13`, `ubuntu2404`, `centos_stream9`, `fedora42`, `kali`) while avoiding boot-time race conditions with `fw_cfg` metadata injection:
1. Initial image creation binds the ephemeral local HTTP seed server (`tinsley_core::provisioner::spawn_nocloud_seed_server`) via `-smbios type=1,serial=ds=nocloud;s=http://10.0.2.2:<port>/`, running a one-shot provisioning script (`runcmd`) that installs `tinsley-agent`, configures user `tinsley` (`sudo`), expands ext4/XFS/Btrfs root filesystems, configures SELinux (`restorecon -RF` on Fedora/CentOS), and installs selected toolkits.
2. Subsequent runtime starts pass dynamic secrets (`agent_token`, `vnc_password`, `rdp_password`), SSH public keys (host `%USERPROFILE%\.ssh\id_*.pub` + custom keys), mirror/proxy settings, and forward metadata over QEMU `fw_cfg` (`opt/tinsley/config.json`).

---

## 8. v0.1.2 Extensions (Multi-Distro, Multi-Instance, SSH Auto-Import & Modular Toolkits)

### 8.1 Manifest Schema v2 (`images-manifest.json`)
- Retains `schemaVersion: 2` backwards-compatible `kind: "prebuilt"` entries (`debian13-base`, `debian13-desktop`) alongside official `kind: "cloud"` entries (`debian13-cloud`, `ubuntu2404-cloud`, `centos-stream9-cloud`, `fedora42-cloud`, `kali-cloud`).
- Dynamic upstream checksum resolution (`checksum_url` + `checksum_filename`) supports SHA-256 and SHA-512 GNU/BSD/wildcard formats, domestic mirrors (`USTC`, `TUNA`, `Aliyun`), and `.tar.xz` -> raw -> `qcow2` conversion for Kali.

### 8.2 Multi-Instance Storage & `install_drive` Check
- Instances live under `<storage_dir>/vm/<instance_id>/` (`system.qcow2`, `home.qcow2`, `runtime.json`, `secrets.json`, `ssh/`, `logs/`), preserving `<storage_dir>/vm/` for legacy `"default"` instances when legacy disk files already exist.
- Only one VM runs at a time; `switch_instance` requires the active VM to be stopped.
- `tinsley_core::doctor::inspect_install_drive` checks whether the application executable runs on Windows `%SystemDrive%` (`C:`) and warns with NTFS ACL / WHPX / Defender consequences and storage migration guidance if run from another drive.

### 8.3 Guest Package Catalog & Live Installation
- `GET /v1/packages/catalog`: inspects cross-distro toolkits (`net_core`, `packet_sec`, `web_lab`, `dev_build`, `desktop`) via `dpkg-query` / `rpm -q` and returns `distro`, `pkg_manager` (`apt` / `dnf`), and per-toolkit missing packages.
- `POST /v1/packages/install`: runs `apt-get` or `dnf` non-interactively against the requested toolkit list using configured `USTC / TUNA / Aliyun` mirrors and host proxy settings.

### 8.4 Desktop & SSH Security Hardening
- Windows private key files (`vm/<id>/ssh/id_ed25519`) receive strict NTFS owner-only ACLs (`icacls /inheritance:r /grant:r %USERNAME%:F`).
- Desktop sessions use per-instance randomized `vnc_password` and `rdp_password` from `secrets.json` delivered via `fw_cfg` (no hardcoded `tinsley` passwords or unauthenticated VNC when passwords are present).

Because `debian13-desktop-<ver>.qcow2` is built as an incremental qcow2 overlay on top of `debian13-base-<ver>.qcow2` (`cargo xtask build-guest --variant desktop`), `base` image finalization **MUST NOT** permanently disable `cloud-init` via `/etc/cloud/cloud-init.disabled` or `systemctl disable cloud-init*` (which would prevent the `desktop` build pass from executing its NoCloud `user-data`).

Instead, build-time vs runtime boot isolation is governed deterministically by the presence of the QEMU `-fw_cfg` runtime object (`/sys/firmware/qemu_fw_cfg/by_name/opt/tinsley/runtime/raw`):

| Boot Scenario | `-fw_cfg name=opt/tinsley/runtime,...` | `/sys/firmware/qemu_fw_cfg/by_name/opt/tinsley/runtime/raw` | `cloud-init*.service` (`ConditionPathExists=!.../raw`) | `tinsley-agent.service` (`ConditionPathExists=.../raw`) |
| :--- | :--- | :--- | :--- | :--- |
| **`xtask build-guest --variant base`** | Not passed (uses `-smbios type=1,serial=ds=nocloud;s=http://10.0.2.2:<port>/`) | **Absent** | **Runs** (provisions base packages, agent, systemd drop-ins, `cloud-init clean --logs`) | **Skipped** (prevents `apt` / `/dev/vdb` race during image build) |
| **`xtask build-guest --variant desktop`** | Not passed (uses NoCloud SMBIOS HTTP seed on top of `base`) | **Absent** | **Runs** (installs XFCE4, TigerVNC, noVNC, xrdp, Wireshark `dumpcap` caps, Firefox ESR, `cloud-init clean --logs`) | **Skipped** |
| **Normal User VM Boot (`tinsley-core`)** | Passed (`file=<STORAGE_ROOT>\vm\fw_cfg.json`) | **Present** | **Skipped in 0 ms** by systemd unit condition check | **Runs** (reads `fw_cfg`, mounts `home.qcow2`, provisions SSH key, serves `:7700`) |

Required systemd unit conditions inside the guest image:
- `/etc/systemd/system/{cloud-init-local,cloud-init,cloud-config,cloud-final}.service.d/tinsley.conf`:
  ```ini
  [Unit]
  ConditionPathExists=!/sys/firmware/qemu_fw_cfg/by_name/opt/tinsley/runtime/raw
  ```
- `/etc/systemd/system/tinsley-agent.service` (under `[Unit]`):
  ```ini
  ConditionPathExists=/sys/firmware/qemu_fw_cfg/by_name/opt/tinsley/runtime/raw
  ```
