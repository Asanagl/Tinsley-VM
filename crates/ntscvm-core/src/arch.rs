//! Cross-layer architectural domain types, wire DTOs, errors, and core service traits.
//!
//! All field names and enum encodings strictly match `plan.md` Sections 5–10 and
//! `docs/architecture-contracts.md`.

use std::collections::HashMap;
use std::fmt;

pub use async_trait::async_trait;
use serde::{Deserialize, Deserializer, Serialize};

/// Default DISM command for enabling Windows Hypervisor Platform (WHPX).
pub const DISM_ENABLE_WHPX_CMD: &str =
    "dism /online /enable-feature /featurename:HypervisorPlatform /all /norestart";

/// Minimum required Windows 10 22H2 build number (`plan.md` §7.3).
pub const MIN_WINDOWS_BUILD: u32 = 19045;

/// SLIRP guest network constants (`plan.md` §2 & §7.1).
pub const SLIRP_SUBNET_CIDR: &str = "10.0.2.0/24";
pub const SLIRP_HOST_GATEWAY_IP: &str = "10.0.2.2";
pub const SLIRP_DNS_IP: &str = "10.0.2.3";
pub const SLIRP_GUEST_IP: &str = "10.0.2.15";
pub const GUEST_AGENT_PORT: u16 = 7700;
pub const GUEST_SSH_PORT: u16 = 22;
pub const GUEST_VNC_RFB_PORT: u16 = 5901;
pub const GUEST_NOVNC_WS_PORT: u16 = 6080;
pub const GUEST_XRDP_PORT: u16 = 3389;

// ---------------------------------------------------------------------------
// Core Lifecycle & Configuration Enums
// ---------------------------------------------------------------------------

/// Virtual machine lifecycle state machine (`plan.md` §5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum VmState {
    #[default]
    #[serde(alias = "uninitialized")]
    Uninitialized,
    #[serde(alias = "downloading")]
    Downloading,
    #[serde(alias = "stopped")]
    Stopped,
    #[serde(alias = "starting")]
    Starting,
    #[serde(alias = "running")]
    Running,
    #[serde(alias = "stopping")]
    Stopping,
    #[serde(alias = "resetting")]
    Resetting,
    #[serde(alias = "error")]
    Error,
}

impl VmState {
    /// Validate state transitions per `plan.md` §5.3 state machine diagram.
    pub fn can_transition_to(self, next: VmState) -> bool {
        if self == next {
            return true;
        }
        matches!(
            (self, next),
            (VmState::Uninitialized, VmState::Downloading)
                | (VmState::Uninitialized, VmState::Stopped)
                | (VmState::Downloading, VmState::Stopped)
                | (VmState::Downloading, VmState::Error)
                | (VmState::Stopped, VmState::Downloading)
                | (VmState::Stopped, VmState::Starting)
                | (VmState::Stopped, VmState::Resetting)
                | (VmState::Starting, VmState::Running)
                | (VmState::Starting, VmState::Stopping)
                | (VmState::Starting, VmState::Error)
                | (VmState::Running, VmState::Stopping)
                | (VmState::Running, VmState::Stopped)
                | (VmState::Running, VmState::Error)
                | (VmState::Stopping, VmState::Stopped)
                | (VmState::Stopping, VmState::Error)
                | (VmState::Resetting, VmState::Stopped)
                | (VmState::Resetting, VmState::Error)
                | (VmState::Error, VmState::Stopped)
                | (VmState::Error, VmState::Downloading)
                | (VmState::Error, VmState::Starting)
                | (VmState::Error, VmState::Resetting)
        )
    }

    pub fn can_start(self) -> bool {
        matches!(self, VmState::Stopped | VmState::Error)
    }

    pub fn can_stop(self) -> bool {
        matches!(self, VmState::Running | VmState::Starting)
    }

    pub fn can_reset(self) -> bool {
        matches!(self, VmState::Stopped | VmState::Error)
    }

    pub fn is_active(self) -> bool {
        matches!(
            self,
            VmState::Starting | VmState::Running | VmState::Stopping
        )
    }
}

impl fmt::Display for VmState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            VmState::Uninitialized => "Uninitialized",
            VmState::Downloading => "Downloading",
            VmState::Stopped => "Stopped",
            VmState::Starting => "Starting",
            VmState::Running => "Running",
            VmState::Stopping => "Stopping",
            VmState::Resetting => "Resetting",
            VmState::Error => "Error",
        };
        f.write_str(s)
    }
}

/// Layered read-only base image tier (`plan.md` §6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ImageTier {
    #[default]
    #[serde(alias = "Base")]
    Base,
    #[serde(alias = "Desktop")]
    Desktop,
}

impl ImageTier {
    pub fn as_str(self) -> &'static str {
        match self {
            ImageTier::Base => "base",
            ImageTier::Desktop => "desktop",
        }
    }

    pub fn artifact_id(self) -> &'static str {
        match self {
            ImageTier::Base => "debian13-base",
            ImageTier::Desktop => "debian13-desktop",
        }
    }

    pub fn default_vcpus(self) -> u32 {
        match self {
            ImageTier::Base => 2,
            ImageTier::Desktop => 4,
        }
    }

    pub fn default_memory_mb(self) -> u32 {
        match self {
            ImageTier::Base => 1536,
            ImageTier::Desktop => 3072,
        }
    }
}

impl fmt::Display for ImageTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Supported Linux distribution presets for NtscVM-Cage v0.1.2+.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DistroId {
    #[default]
    #[serde(alias = "debian", alias = "Debian13")]
    Debian13,
    #[serde(alias = "ubuntu", alias = "Ubuntu2404")]
    Ubuntu2404,
    #[serde(alias = "centos", alias = "centos9", alias = "CentosStream9")]
    CentosStream9,
    #[serde(alias = "fedora", alias = "Fedora42")]
    Fedora42,
    #[serde(alias = "kali-linux", alias = "Kali")]
    Kali,
}

impl DistroId {
    pub const ALL: [DistroId; 5] = [
        DistroId::Debian13,
        DistroId::Ubuntu2404,
        DistroId::CentosStream9,
        DistroId::Fedora42,
        DistroId::Kali,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            DistroId::Debian13 => "debian13",
            DistroId::Ubuntu2404 => "ubuntu2404",
            DistroId::CentosStream9 => "centos_stream9",
            DistroId::Fedora42 => "fedora42",
            DistroId::Kali => "kali",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            DistroId::Debian13 => "Debian 13 (Trixie)",
            DistroId::Ubuntu2404 => "Ubuntu 24.04 LTS",
            DistroId::CentosStream9 => "CentOS Stream 9",
            DistroId::Fedora42 => "Fedora Cloud 42",
            DistroId::Kali => "Kali Linux",
        }
    }

    pub fn pkg_manager(self) -> &'static str {
        match self {
            DistroId::Debian13 | DistroId::Ubuntu2404 | DistroId::Kali => "apt",
            DistroId::CentosStream9 | DistroId::Fedora42 => "dnf",
        }
    }

    pub fn default_image_id(self) -> &'static str {
        match self {
            DistroId::Debian13 => "debian13-cloud",
            DistroId::Ubuntu2404 => "ubuntu2404-cloud",
            DistroId::CentosStream9 => "centos-stream9-cloud",
            DistroId::Fedora42 => "fedora42-cloud",
            DistroId::Kali => "kali-cloud",
        }
    }

    pub fn sudo_group(self) -> &'static str {
        match self {
            DistroId::Debian13 | DistroId::Ubuntu2404 | DistroId::Kali => "sudo",
            DistroId::CentosStream9 | DistroId::Fedora42 => "wheel",
        }
    }

    pub fn ssh_service(self) -> &'static str {
        match self {
            DistroId::Debian13 | DistroId::Ubuntu2404 | DistroId::Kali => "ssh",
            DistroId::CentosStream9 | DistroId::Fedora42 => "sshd",
        }
    }

    pub fn firefox_bin(self) -> &'static str {
        match self {
            DistroId::Debian13 | DistroId::Kali => "firefox-esr",
            _ => "firefox",
        }
    }
}

impl fmt::Display for DistroId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Standardized modular software toolkits selectable during creation or post-boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolkitId {
    NetCore,
    PacketSec,
    WebLab,
    DevBuild,
    Desktop,
}

impl ToolkitId {
    pub const ALL: [ToolkitId; 5] = [
        ToolkitId::NetCore,
        ToolkitId::PacketSec,
        ToolkitId::WebLab,
        ToolkitId::DevBuild,
        ToolkitId::Desktop,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ToolkitId::NetCore => "net_core",
            ToolkitId::PacketSec => "packet_sec",
            ToolkitId::WebLab => "web_lab",
            ToolkitId::DevBuild => "dev_build",
            ToolkitId::Desktop => "desktop",
        }
    }
}

impl fmt::Display for ToolkitId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Persistent VM instance metadata for multi-instance management (single active VM at a time).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmInstance {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub distro: DistroId,
    #[serde(default)]
    pub tier: ImageTier,
    #[serde(default)]
    pub toolkits: Vec<ToolkitId>,
    #[serde(default = "default_vcpus")]
    pub vcpus: u32,
    #[serde(default = "default_memory_mb")]
    pub memory_mb: u32,
    #[serde(default)]
    pub provisioned: bool,
    #[serde(default)]
    pub legacy_prebuilt: bool,
    #[serde(default)]
    pub created_at: String,
}

/// QEMU hypervisor acceleration backend (`plan.md` §3, §7.1, §7.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AccelMode {
    #[default]
    #[serde(alias = "WHPX", alias = "Whpx")]
    Whpx,
    #[serde(alias = "TCG", alias = "Tcg")]
    Tcg,
    #[serde(alias = "Auto", alias = "AUTO")]
    Auto,
}

impl AccelMode {
    pub fn resolve(self, whpx_available: bool) -> AccelMode {
        match self {
            AccelMode::Auto => {
                if whpx_available {
                    AccelMode::Whpx
                } else {
                    AccelMode::Tcg
                }
            }
            AccelMode::Whpx => AccelMode::Whpx,
            AccelMode::Tcg => AccelMode::Tcg,
        }
    }

    pub fn as_log_str(self) -> &'static str {
        match self {
            AccelMode::Whpx => {
                #[cfg(target_os = "linux")]
                {
                    "kvm"
                }
                #[cfg(not(target_os = "linux"))]
                {
                    "whpx"
                }
            }
            AccelMode::Tcg => "tcg",
            AccelMode::Auto => "auto",
        }
    }
}

/// Guest graphical desktop session mode (`plan.md` §2 & §8.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DesktopMode {
    #[default]
    #[serde(alias = "None", alias = "off", alias = "stopped")]
    None,
    #[serde(rename = "vnc", alias = "novnc", alias = "Vnc", alias = "NoVnc")]
    Vnc,
    #[serde(rename = "rdp", alias = "xrdp", alias = "Rdp", alias = "Xrdp")]
    Rdp,
}

impl DesktopMode {
    pub fn as_agent_str(self) -> &'static str {
        match self {
            DesktopMode::None => "none",
            DesktopMode::Vnc => "vnc",
            DesktopMode::Rdp => "rdp",
        }
    }
}

/// Dual-disk reset and tier-upgrade mode (`plan.md` §6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResetMode {
    /// Recreate `vm/system.qcow2` overlay; preserve `vm/home.qcow2` (`/home/ntsc`).
    #[serde(alias = "ResetSystem", alias = "system")]
    SystemOnly,
    /// Recreate both `vm/system.qcow2` and `vm/home.qcow2`.
    #[serde(alias = "FactoryReset", alias = "all")]
    Factory,
    /// Seamless upgrade from Base -> Desktop: rebuild `vm/system.qcow2` on desktop layer while keeping `vm/home.qcow2`.
    #[serde(alias = "UpgradeToDesktop", alias = "desktop_upgrade")]
    UpgradeDesktop,
}

/// L4 transport protocol for SLIRP `hostfwd` rules (`plan.md` §7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    #[default]
    #[serde(alias = "TCP", alias = "Tcp")]
    Tcp,
    #[serde(alias = "UDP", alias = "Udp")]
    Udp,
}

impl Protocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Protocol::Tcp => "tcp",
            Protocol::Udp => "udp",
        }
    }
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

// ---------------------------------------------------------------------------
// Port Forwarding & Discovery DTOs
// ---------------------------------------------------------------------------

fn default_bind_addr() -> String {
    "127.0.0.1".to_string()
}

fn default_any_addr() -> String {
    "0.0.0.0".to_string()
}

fn default_true() -> bool {
    true
}

fn deserialize_null_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<String>::deserialize(deserializer)?;
    Ok(opt.unwrap_or_else(|| "unknown".to_string()))
}

/// Persistent or dynamic SLIRP port-forwarding rule (`plan.md` §7.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortForwardRule {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub protocol: Protocol,
    #[serde(default = "default_bind_addr", alias = "bindAddr")]
    pub bind_addr: String,
    #[serde(alias = "hostPort")]
    pub host_port: u16,
    #[serde(alias = "guestPort")]
    pub guest_port: u16,
    #[serde(default, alias = "autoDetected")]
    pub auto_detected: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl PortForwardRule {
    /// Returns `true` when rule binds to any non-loopback address (`0.0.0.0`, `::`, LAN IP)
    /// or when `bind_addr` is empty/unparseable (which QEMU SLIRP treats as `INADDR_ANY`).
    pub fn is_lan_exposed(&self) -> bool {
        use std::str::FromStr;
        match std::net::IpAddr::from_str(self.bind_addr.trim()) {
            Ok(ip) => !ip.is_loopback(),
            Err(_) => true,
        }
    }

    /// Format HMP `hostfwd_add` command (`hostfwd_add net0 tcp:127.0.0.1:8080-:80`).
    pub fn to_qmp_hostfwd_add(&self, netdev_id: &str) -> String {
        format!(
            "hostfwd_add {} {}:{}:{}-:{}",
            netdev_id,
            self.protocol.as_str(),
            self.bind_addr,
            self.host_port,
            self.guest_port
        )
    }

    /// Format HMP `hostfwd_remove` command (`hostfwd_remove net0 tcp:127.0.0.1:8080`).
    pub fn to_qmp_hostfwd_remove(&self, netdev_id: &str) -> String {
        format!(
            "hostfwd_remove {} {}:{}:{}",
            netdev_id,
            self.protocol.as_str(),
            self.bind_addr,
            self.host_port
        )
    }

    /// Format `-netdev user,...,hostfwd=...` boot flag fragment.
    pub fn to_qemu_hostfwd_arg(&self) -> String {
        format!(
            "hostfwd={}:{}:{}-:{}",
            self.protocol.as_str(),
            self.bind_addr,
            self.host_port,
            self.guest_port
        )
    }
}

/// Active listening socket discovered inside the Guest VM (`plan.md` §7.2 & §8.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedPort {
    pub protocol: Protocol,
    #[serde(alias = "guest_port", alias = "guestPort")]
    pub port: u16,
    #[serde(
        default = "default_unknown_process",
        deserialize_with = "deserialize_null_string",
        alias = "process",
        alias = "processName"
    )]
    pub process_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(
        default = "default_any_addr",
        alias = "listen_addr",
        alias = "bindAddr"
    )]
    pub bind_addr: String,
}

fn default_unknown_process() -> String {
    "unknown".to_string()
}

// ---------------------------------------------------------------------------
// Configuration, Runtime State & fw_cfg Injection DTOs
// ---------------------------------------------------------------------------

fn default_vcpus() -> u32 {
    2
}

fn default_memory_mb() -> u32 {
    1536
}

fn default_disk_gb() -> u32 {
    32
}

fn default_apt_mirror() -> String {
    "auto".to_string()
}

fn default_language() -> String {
    "zh-CN".to_string()
}

fn default_schema_version() -> u32 {
    1
}

fn default_hostname() -> String {
    "ntscvm".to_string()
}

fn default_instance_id() -> String {
    "default".to_string()
}

/// Persistent user configuration (`%USERPROFILE%\.ntscvm-cage\config.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmConfig {
    #[serde(default, alias = "image_tier", alias = "imageTier")]
    pub tier: ImageTier,
    #[serde(default = "default_vcpus", alias = "cpus")]
    pub vcpus: u32,
    #[serde(default = "default_memory_mb", alias = "memoryMb")]
    pub memory_mb: u32,
    #[serde(default, alias = "accel_mode", alias = "accelMode")]
    pub accel: AccelMode,
    #[serde(default, alias = "storageDir")]
    pub storage_dir: String,
    #[serde(default = "default_apt_mirror", alias = "aptMirror")]
    pub apt_mirror: String,
    #[serde(default, alias = "hostProxyPort")]
    pub host_proxy_port: Option<u16>,
    #[serde(default, alias = "downloadUseProxy")]
    pub download_use_proxy: bool,
    #[serde(default, alias = "portForwards")]
    pub port_forwards: Vec<PortForwardRule>,
    #[serde(default = "default_disk_gb", alias = "systemDiskGb")]
    pub system_disk_gb: u32,
    #[serde(default = "default_disk_gb", alias = "homeDiskGb")]
    pub home_disk_gb: u32,
    #[serde(default, alias = "defaultDesktopMode")]
    pub default_desktop_mode: DesktopMode,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default, alias = "setupCompleted")]
    pub setup_completed: bool,
    #[serde(default = "default_instance_id", alias = "activeInstanceId")]
    pub active_instance_id: String,
    #[serde(default)]
    pub instances: Vec<VmInstance>,
    #[serde(default = "default_true", alias = "importHostSshKeys")]
    pub import_host_ssh_keys: bool,
    #[serde(default, alias = "customSshPublicKeys")]
    pub custom_ssh_public_keys: Vec<String>,
}

impl Default for VmConfig {
    fn default() -> Self {
        Self::for_tier(ImageTier::Base)
    }
}

impl VmConfig {
    pub fn for_tier(tier: ImageTier) -> Self {
        Self {
            tier,
            vcpus: tier.default_vcpus(),
            memory_mb: tier.default_memory_mb(),
            accel: AccelMode::Whpx,
            storage_dir: String::new(),
            apt_mirror: default_apt_mirror(),
            host_proxy_port: None,
            download_use_proxy: false,
            port_forwards: Vec::new(),
            system_disk_gb: default_disk_gb(),
            home_disk_gb: default_disk_gb(),
            default_desktop_mode: DesktopMode::None,
            language: default_language(),
            setup_completed: false,
            active_instance_id: default_instance_id(),
            instances: Vec::new(),
            import_host_ssh_keys: true,
            custom_ssh_public_keys: Vec::new(),
        }
    }

    pub fn active_instance(&self) -> Option<&VmInstance> {
        self.instances
            .iter()
            .find(|inst| inst.id == self.active_instance_id)
            .or_else(|| self.instances.first())
    }

    pub fn active_instance_mut(&mut self) -> Option<&mut VmInstance> {
        let target_id = self.active_instance_id.clone();
        if let Some(pos) = self.instances.iter().position(|inst| inst.id == target_id) {
            self.instances.get_mut(pos)
        } else {
            self.instances.first_mut()
        }
    }
}

/// Live VM session metadata persisted to `<STORAGE_ROOT>\vm\<instance>\runtime.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RuntimeState {
    #[serde(default)]
    pub state: VmState,
    #[serde(default = "default_instance_id")]
    pub instance_id: String,
    #[serde(default)]
    pub distro: DistroId,
    #[serde(default, alias = "image_tier")]
    pub tier: ImageTier,
    #[serde(default, alias = "active_accel")]
    pub accel: AccelMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qemu_pid: Option<u32>,
    #[serde(default)]
    pub agent_port: Option<u16>,
    #[serde(default)]
    pub agent_token: Option<String>,
    #[serde(default)]
    pub novnc_port: Option<u16>,
    #[serde(default)]
    pub rdp_port: Option<u16>,
    #[serde(default)]
    pub ssh_port: Option<u16>,
    #[serde(default)]
    pub qmp_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, alias = "last_error")]
    pub error_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provisioning_stage: Option<String>,
    #[serde(default)]
    pub active_forwards: Vec<PortForwardRule>,
}

impl RuntimeState {
    /// Produce a sanitized copy with `agent_token` redacted for diagnostic bundle export.
    pub fn sanitized(&self) -> Self {
        let mut copy = self.clone();
        if copy.agent_token.is_some() {
            copy.agent_token = Some("[REDACTED]".to_string());
        }
        copy
    }
}

/// Read-only per-boot JSON injected via QEMU `-fw_cfg name=opt/ntscvm/runtime,file=...`
/// and read inside Linux at `/sys/firmware/qemu_fw_cfg/by_name/opt/ntscvm/runtime/raw`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FwCfgPayload {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub agent_token: String,
    #[serde(default, alias = "ssh_pubkeys")]
    pub ssh_public_keys: Vec<String>,
    #[serde(default = "default_hostname")]
    pub hostname: String,
    #[serde(default)]
    pub desktop_mode: DesktopMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_proxy_port: Option<u16>,
    #[serde(default = "default_true")]
    pub auto_apt_mirror: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vnc_password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rdp_password: Option<String>,
    #[serde(default)]
    pub distro: DistroId,
}

// ---------------------------------------------------------------------------
// Environment Doctor DTOs (`plan.md` §7.3 & §12)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    #[serde(alias = "Pass", alias = "ok")]
    Pass,
    #[serde(alias = "Warn", alias = "warning")]
    Warn,
    #[serde(alias = "Fail", alias = "error")]
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub id: String,
    #[serde(alias = "title")]
    pub name: String,
    pub status: CheckStatus,
    pub message: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "remediation_cmd"
    )]
    pub remediation: Option<String>,
    #[serde(default)]
    pub blocking: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallDriveInfo {
    pub exe_path: String,
    pub exe_drive: String,
    pub system_drive: String,
    pub on_system_drive: bool,
    pub storage_drive: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorReport {
    #[serde(alias = "ready")]
    pub passed: bool,
    pub whpx_available: bool,
    pub recommended_accel: AccelMode,
    #[serde(default = "default_dism_cmd")]
    pub dism_command: String,
    #[serde(default)]
    pub os_build: u32,
    #[serde(default)]
    pub free_disk_bytes: u64,
    #[serde(default)]
    pub total_memory_mb: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_drive: Option<InstallDriveInfo>,
    pub checks: Vec<DoctorCheck>,
}

fn default_dism_cmd() -> String {
    DISM_ENABLE_WHPX_CMD.to_string()
}

// ---------------------------------------------------------------------------
// Guest Health, Downloader & UI Snapshot DTOs
// ---------------------------------------------------------------------------

/// Normalized telemetry & topology snapshot consumed by CLI & UI (`plan.md` §8.1 & §8.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HealthSnapshot {
    pub ready: bool,
    pub cpu_percent: f64,
    pub ram_used_mb: u64,
    pub ram_total_mb: u64,
    pub disk_used_gb: f64,
    pub disk_total_gb: f64,
    #[serde(alias = "uptime_sec")]
    pub uptime_secs: u64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    #[serde(default)]
    pub rx_bps: u64,
    #[serde(default)]
    pub tx_bps: u64,
    #[serde(default)]
    pub desktop_mode: DesktopMode,
    #[serde(default)]
    pub desktop_running: bool,
    #[serde(default)]
    pub capture_active: bool,
    #[serde(default)]
    pub capture_file: Option<String>,
    #[serde(default)]
    pub primary_interface: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distro: Option<String>,
    #[serde(default)]
    pub listening_ports: Vec<DetectedPort>,
}

impl HealthSnapshot {
    /// Convert raw `ntscvm-agent` `GET /v1/healthz` JSON payload into normalized `HealthSnapshot`.
    pub fn from_agent_wire(wire: &AgentHealthzWire, rx_bps: u64, tx_bps: u64) -> Self {
        const MB: u64 = 1024 * 1024;
        const GB_F: f64 = 1024.0 * 1024.0 * 1024.0;

        let disk_used = wire
            .disk
            .root_used_bytes
            .saturating_add(wire.disk.home_used_bytes);
        let disk_total = wire.disk.root_total_bytes.max(wire.disk.home_total_bytes);

        Self {
            ready: wire.ready,
            cpu_percent: wire.cpu_percent,
            ram_used_mb: wire.memory.used_bytes / MB,
            ram_total_mb: wire.memory.total_bytes / MB,
            disk_used_gb: ((disk_used as f64 / GB_F) * 100.0).round() / 100.0,
            disk_total_gb: ((disk_total as f64 / GB_F) * 100.0).round() / 100.0,
            uptime_secs: wire.uptime_sec,
            rx_bytes: wire.network.rx_bytes,
            tx_bytes: wire.network.tx_bytes,
            rx_bps,
            tx_bps,
            desktop_mode: wire.desktop.mode,
            desktop_running: wire.desktop.status == "running",
            capture_active: wire.capture.active,
            capture_file: wire.capture.file_path.clone(),
            primary_interface: if wire.network.interface.is_empty() {
                "eth0".to_string()
            } else {
                wire.network.interface.clone()
            },
            distro: wire.distro.clone(),
            listening_ports: wire.listening_ports.clone(),
        }
    }
}

/// Live host CPU/RAM and QEMU process footprint telemetry for UI resource comparison.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostMetrics {
    pub logical_cores: u32,
    pub cpu_total_percent: f64,
    pub qemu_cpu_percent: f64,
    pub ram_total_mb: u64,
    pub ram_used_mb: u64,
    pub qemu_ram_mb: u64,
}

/// Combined polling snapshot for Desktop UI (`cmd_get_snapshot`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppSnapshot {
    pub config: VmConfig,
    pub runtime: RuntimeState,
    pub health: Option<HealthSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<HostMetrics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_drive: Option<InstallDriveInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorProbe {
    pub name: String,
    pub url: String,
    pub latency_ms: Option<u64>,
    pub selected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadPhase {
    Probing,
    Downloading,
    Verifying,
    Extracting,
    Initializing,
    Provisioning,
    Done,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub tier: ImageTier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distro: Option<DistroId>,
    pub mirror_name: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub speed_bps: u64,
    pub phase: DownloadPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_index: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_total: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: String,
}

// ---------------------------------------------------------------------------
// Guest `ntscvm-agent` (:7700) Exact Wire Schemas
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AgentMemoryStats {
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub used_bytes: u64,
    #[serde(default)]
    pub percent: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentDiskStats {
    #[serde(default)]
    pub root_total_bytes: u64,
    #[serde(default)]
    pub root_used_bytes: u64,
    #[serde(default)]
    pub home_total_bytes: u64,
    #[serde(default)]
    pub home_used_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentNetStats {
    #[serde(default)]
    pub interface: String,
    #[serde(default)]
    pub rx_bytes: u64,
    #[serde(default)]
    pub tx_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentDesktopState {
    #[serde(default)]
    pub mode: DesktopMode,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub vnc_port: u16,
    #[serde(default)]
    pub novnc_port: u16,
    #[serde(default)]
    pub rdp_port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentCaptureState {
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub interface: Option<String>,
    #[serde(default)]
    pub file_path: Option<String>,
}

/// Wire response returned directly by `ntscvm-agent` `GET /v1/healthz`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentHealthzWire {
    pub ready: bool,
    #[serde(default)]
    pub uptime_sec: u64,
    #[serde(default)]
    pub cpu_percent: f64,
    #[serde(default)]
    pub memory: AgentMemoryStats,
    #[serde(default)]
    pub disk: AgentDiskStats,
    #[serde(default)]
    pub network: AgentNetStats,
    #[serde(default)]
    pub desktop: AgentDesktopState,
    #[serde(default)]
    pub capture: AgentCaptureState,
    #[serde(default)]
    pub distro: Option<String>,
    #[serde(default)]
    pub listening_ports: Vec<DetectedPort>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolkitStatus {
    pub id: String,
    pub name: String,
    pub installed: bool,
    #[serde(default)]
    pub packages: Vec<String>,
    #[serde(default)]
    pub missing_packages: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageCatalogResponse {
    pub distro: String,
    pub pkg_manager: String,
    pub toolkits: Vec<ToolkitStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageInstallRequest {
    pub toolkits: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageInstallResponse {
    pub exit_code: i32,
    #[serde(default)]
    pub installed: Vec<String>,
    #[serde(default)]
    pub skipped: Vec<String>,
    #[serde(default)]
    pub log: String,
}

/// JSON control message sent over `WS /v1/pty` text frames to resize terminal dimensions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyResizeControl {
    #[serde(rename = "type")]
    pub msg_type: String,
    pub cols: u16,
    pub rows: u16,
}

impl PtyResizeControl {
    pub fn new(cols: u16, rows: u16) -> Self {
        Self {
            msg_type: "resize".to_string(),
            cols,
            rows,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecRequest {
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_sec: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecResponse {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    #[serde(default)]
    pub timed_out: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopModeRequest {
    pub mode: DesktopMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AptMirrorRequest {
    pub mirror: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AptMirrorResponse {
    pub selected: String,
    pub url: String,
    #[serde(default)]
    pub sources_path: String,
    #[serde(default)]
    pub latencies_ms: HashMap<String, Option<f64>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyConfigRequest {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyConfigResponse {
    pub enabled: bool,
    pub proxy_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentFileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub mtime: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileListResponse {
    pub path: String,
    pub entries: Vec<AgentFileEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileUploadResponse {
    pub path: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureStartRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default = "default_auto_interface")]
    pub interface: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bpf_filter: Option<String>,
}

fn default_auto_interface() -> String {
    "auto".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureStartResponse {
    pub status: String,
    pub name: String,
    pub interface: String,
    pub file_path: String,
    #[serde(default)]
    pub rel_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureStopResponse {
    pub status: String,
    #[serde(default)]
    pub name: Option<String>,
    pub file_path: Option<String>,
    #[serde(default)]
    pub rel_path: Option<String>,
    #[serde(default)]
    pub size_bytes: u64,
}

// ---------------------------------------------------------------------------
// Unified Error Model (`CoreError`)
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("invalid VM state transition from {from} to {to} ({action})")]
    InvalidStateTransition {
        from: VmState,
        to: VmState,
        action: String,
    },

    #[error("another NtscVM-Cage instance is already running: {0}")]
    InstanceLocked(String),

    #[error("environment preflight check failed: {0}")]
    DoctorBlocked(String),

    #[error("host port {bind_addr}:{port} is unavailable: {reason}")]
    PortConflict {
        bind_addr: String,
        port: u16,
        reason: String,
    },

    #[error("LAN exposure (0.0.0.0:{port}) requires explicit user confirmation")]
    LanExposureUnconfirmed { port: u16 },

    #[error("QMP protocol error: {0}")]
    QmpError(String),

    #[error("QEMU process error: {0}")]
    QemuProcessError(String),

    #[error("virtual disk error: {0}")]
    DiskImageError(String),

    #[error("image download error: {0}")]
    DownloadError(String),

    #[error("checksum verification failed for {artifact}: expected {expected}, got {actual}")]
    HashMismatch {
        artifact: String,
        expected: String,
        actual: String,
    },

    #[error("guest agent error (HTTP {status:?}): {message}")]
    AgentError {
        status: Option<u16>,
        message: String,
    },

    #[error("Windows Job Object error: {0}")]
    JobObjectError(String),

    #[error("configuration error: {0}")]
    ConfigError(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("{0}")]
    Other(String),
}

pub type CoreResult<T> = Result<T, CoreError>;

// ---------------------------------------------------------------------------
// Core Architectural Traits
// ---------------------------------------------------------------------------

/// Dynamic SLIRP port-forwarding controller (implemented by `QmpClient`).
#[async_trait]
pub trait PortForwarder: Send + Sync {
    async fn add_forward(&self, rule: &PortForwardRule) -> CoreResult<()>;
    async fn remove_forward(&self, rule: &PortForwardRule) -> CoreResult<()>;
    async fn list_forwards(&self) -> CoreResult<Vec<PortForwardRule>>;
}

/// Transport client communicating with guest `ntscvm-agent` (`:7700`).
#[async_trait]
pub trait AgentTransport: Send + Sync {
    async fn healthz(&self) -> CoreResult<AgentHealthzWire>;
    async fn exec(&self, req: &ExecRequest) -> CoreResult<ExecResponse>;
    async fn desktop_start(&self, mode: DesktopMode) -> CoreResult<AgentDesktopState>;
    async fn desktop_stop(&self) -> CoreResult<AgentDesktopState>;
    async fn desktop_switch_mode(&self, mode: DesktopMode) -> CoreResult<AgentDesktopState>;
    async fn select_apt_mirror(&self, req: &AptMirrorRequest) -> CoreResult<AptMirrorResponse>;
    async fn set_network_proxy(&self, req: &ProxyConfigRequest) -> CoreResult<ProxyConfigResponse>;
    async fn list_files(&self, path: &str) -> CoreResult<FileListResponse>;
    async fn upload_file(&self, remote_path: &str, data: Vec<u8>)
    -> CoreResult<FileUploadResponse>;
    async fn download_file(&self, remote_path: &str) -> CoreResult<Vec<u8>>;
    async fn capture_start(&self, req: &CaptureStartRequest) -> CoreResult<CaptureStartResponse>;
    async fn capture_stop(&self) -> CoreResult<CaptureStopResponse>;
    async fn package_catalog(&self) -> CoreResult<PackageCatalogResponse>;
    async fn install_packages(
        &self,
        req: &PackageInstallRequest,
    ) -> CoreResult<PackageInstallResponse>;
    fn pty_ws_url(&self, cols: u16, rows: u16) -> String;
}

/// High-level VM lifecycle orchestrator shared between CLI and Tauri UI.
#[async_trait]
pub trait VmLifecycle: Send + Sync {
    async fn status(&self) -> CoreResult<RuntimeState>;
    async fn start(&self) -> CoreResult<RuntimeState>;
    async fn stop(&self) -> CoreResult<RuntimeState>;
    async fn restart(&self) -> CoreResult<RuntimeState>;
    async fn reset(&self, mode: ResetMode) -> CoreResult<RuntimeState>;
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vm_state_machine_matches_plan_diagram() {
        assert!(VmState::Uninitialized.can_transition_to(VmState::Downloading));
        assert!(VmState::Downloading.can_transition_to(VmState::Stopped));
        assert!(VmState::Downloading.can_transition_to(VmState::Error));
        assert!(VmState::Stopped.can_transition_to(VmState::Starting));
        assert!(VmState::Starting.can_transition_to(VmState::Running));
        assert!(VmState::Running.can_transition_to(VmState::Stopping));
        assert!(VmState::Stopping.can_transition_to(VmState::Stopped));
        assert!(VmState::Stopped.can_transition_to(VmState::Resetting));
        assert!(VmState::Resetting.can_transition_to(VmState::Stopped));
        assert!(VmState::Error.can_transition_to(VmState::Stopped));

        // Invalid direct jumps
        assert!(!VmState::Uninitialized.can_transition_to(VmState::Running));
        assert!(!VmState::Running.can_transition_to(VmState::Resetting));
    }

    #[test]
    fn port_forward_rule_matches_plan_json_and_qmp_commands() {
        let plan_json = r#"{
            "id": "pf-http-8080",
            "name": "Nginx 实验站",
            "protocol": "tcp",
            "bind_addr": "127.0.0.1",
            "host_port": 8080,
            "guest_port": 80,
            "auto_detected": false,
            "enabled": true
        }"#;
        let rule: PortForwardRule = serde_json::from_str(plan_json).unwrap();
        assert_eq!(rule.protocol, Protocol::Tcp);
        assert!(!rule.is_lan_exposed());
        assert_eq!(
            rule.to_qmp_hostfwd_add("net0"),
            "hostfwd_add net0 tcp:127.0.0.1:8080-:80"
        );
        assert_eq!(
            rule.to_qmp_hostfwd_remove("net0"),
            "hostfwd_remove net0 tcp:127.0.0.1:8080"
        );
    }

    #[test]
    fn detected_port_bridges_agent_wire_and_ui_schema() {
        let agent_json = r#"{
            "protocol": "tcp",
            "bind_addr": "0.0.0.0",
            "port": 8000,
            "pid": 2194,
            "process": "python3"
        }"#;
        let p: DetectedPort = serde_json::from_str(agent_json).unwrap();
        assert_eq!(p.port, 8000);
        assert_eq!(p.process_name, "python3");

        let null_proc_json = r#"{
            "protocol": "tcp",
            "bind_addr": "0.0.0.0",
            "port": 22,
            "pid": null,
            "process": null
        }"#;
        let p2: DetectedPort = serde_json::from_str(null_proc_json).unwrap();
        assert_eq!(p2.port, 22);
        assert_eq!(p2.process_name, "unknown");
    }

    #[test]
    fn health_snapshot_converts_from_agent_wire() {
        let wire_json = r#"{
            "ready": true,
            "uptime_sec": 95,
            "cpu_percent": 12.5,
            "memory": { "total_bytes": 1610612736, "used_bytes": 536870912, "percent": 33.3 },
            "disk": {
                "root_total_bytes": 34359738368,
                "root_used_bytes": 2147483648,
                "home_total_bytes": 34359738368,
                "home_used_bytes": 536870912
            },
            "network": { "interface": "eth0", "rx_bytes": 10000, "tx_bytes": 5000 },
            "desktop": { "mode": "novnc", "status": "running", "vnc_port": 5901, "novnc_port": 6080, "rdp_port": 3389 },
            "capture": { "active": true, "file_path": "/home/ntsc/captures/lab.pcapng" },
            "listening_ports": [
                { "protocol": "tcp", "bind_addr": "0.0.0.0", "port": 8080, "pid": 900, "process": "python3" }
            ]
        }"#;
        let wire: AgentHealthzWire = serde_json::from_str(wire_json).unwrap();
        let snap = HealthSnapshot::from_agent_wire(&wire, 2048, 1024);
        assert!(snap.ready);
        assert_eq!(snap.ram_total_mb, 1536);
        assert_eq!(snap.ram_used_mb, 512);
        assert_eq!(snap.desktop_mode, DesktopMode::Vnc);
        assert!(snap.desktop_running);
        assert!(snap.capture_active);
        assert_eq!(snap.listening_ports.len(), 1);
    }

    #[test]
    fn is_lan_exposed_checks_ip_loopback_strictly() {
        let make = |addr: &str| PortForwardRule {
            id: "pf-test".to_string(),
            name: "Test".to_string(),
            protocol: Protocol::Tcp,
            bind_addr: addr.to_string(),
            host_port: 8080,
            guest_port: 80,
            auto_detected: false,
            enabled: true,
        };

        assert!(!make("127.0.0.1").is_lan_exposed());
        assert!(!make(" 127.0.0.53 ").is_lan_exposed());
        assert!(!make("::1").is_lan_exposed());

        assert!(make("0.0.0.0").is_lan_exposed());
        assert!(make("::").is_lan_exposed());
        assert!(make("192.168.1.50").is_lan_exposed());
        assert!(make("").is_lan_exposed());
        assert!(make("   ").is_lan_exposed());
        assert!(make("127.0.0.1,guestfwd=tcp:10.0.2.100:80").is_lan_exposed());
    }
}
