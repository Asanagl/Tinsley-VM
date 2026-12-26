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

/// Supported Linux distribution presets for Tinsley-VM v0.1.2+.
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

    /// Concise model label used in default naming (`Tinsley-VM-{Model}-{N}`).
    pub fn model_label(self) -> &'static str {
        match self {
            DistroId::Debian13 => "Debian",
            DistroId::Ubuntu2404 => "Ubuntu",
            DistroId::CentosStream9 => "CentOS",
            DistroId::Fedora42 => "Fedora",
            DistroId::Kali => "Kali",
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

pub fn default_legacy_guest_username() -> String {
    "tinsley".to_string()
}

/// Default human-readable instance name following `Tinsley-VM-[Model]-[N]`,
/// picking the smallest `N >= 1` whose name and lowercase Linux username do not collide.
pub fn default_instance_name(distro: DistroId, existing: &[VmInstance]) -> String {
    let model = distro.model_label();
    let idx = next_default_instance_index(distro, existing);
    format!("Tinsley-VM-{model}-{idx}")
}

/// Default POSIX-safe Linux username matching `default_instance_name` (lowercase).
pub fn default_guest_username(distro: DistroId, existing: &[VmInstance]) -> String {
    let model = distro.model_label().to_ascii_lowercase();
    let idx = next_default_instance_index(distro, existing);
    format!("tinsley-vm-{model}-{idx}")
}

fn next_default_instance_index(distro: DistroId, existing: &[VmInstance]) -> usize {
    let model = distro.model_label();
    let model_lower = model.to_ascii_lowercase();
    let mut n = 1usize;
    loop {
        let candidate_name = format!("Tinsley-VM-{model}-{n}");
        let candidate_user = format!("tinsley-vm-{model_lower}-{n}");
        let taken = existing.iter().any(|inst| {
            inst.name.eq_ignore_ascii_case(&candidate_name)
                || inst.guest_username.eq_ignore_ascii_case(&candidate_user)
        });
        if !taken {
            return n;
        }
        n += 1;
    }
}

/// Normalize (trim + lowercase ASCII) and validate a POSIX Linux guest username.
pub fn normalize_and_validate_guest_username(raw: &str) -> CoreResult<String> {
    let user = raw.trim().to_ascii_lowercase();
    if user.is_empty() || user.len() > 32 {
        return Err(CoreError::ConfigError(
            "guest username must be 1..=32 ASCII characters".into(),
        ));
    }
    let bytes = user.as_bytes();
    let first_ok = bytes[0].is_ascii_lowercase() || bytes[0] == b'_';
    let rest_ok = bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-');
    if !first_ok || !rest_ok {
        return Err(CoreError::ConfigError(
            "guest username must match ^[a-z_][a-z0-9_-]{0,31}$".into(),
        ));
    }
    const RESERVED: &[&str] = &[
        "root",
        "daemon",
        "bin",
        "sys",
        "sync",
        "games",
        "man",
        "lp",
        "mail",
        "news",
        "uucp",
        "proxy",
        "www-data",
        "backup",
        "list",
        "irc",
        "nobody",
        "systemd-network",
        "systemd-resolve",
        "sshd",
        "messagebus",
        "polkitd",
        "xrdp",
    ];
    if RESERVED.contains(&user.as_str()) {
        return Err(CoreError::ConfigError(format!(
            "guest username `{user}` is reserved by the Linux system"
        )));
    }
    Ok(user)
}

/// Validate a password before passing it to `chpasswd` / cloud-init.
pub fn validate_password_secret(pw: &str) -> CoreResult<()> {
    if pw.is_empty() || pw.chars().count() > 128 {
        return Err(CoreError::ConfigError(
            "password must be 1..=128 characters".into(),
        ));
    }
    if pw.chars().any(|c| {
        c == '\0' || c == '\r' || c == '\n' || matches!(c, '\u{0085}' | '\u{2028}' | '\u{2029}')
    }) {
        return Err(CoreError::ConfigError(
            "password must not contain null or newline characters".into(),
        ));
    }
    Ok(())
}

/// Derive a valid lowercase RFC-1123 hostname from an instance display name.
pub fn derive_guest_hostname(name: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in name.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 63 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        fallback.to_ascii_lowercase()
    } else {
        trimmed
    }
}

/// Validate a single apt/dnf package name against strict safe characters.
pub fn validate_package_name(raw: &str) -> CoreResult<String> {
    let pkg = raw.trim();
    if pkg.is_empty() || pkg.len() > 128 {
        return Err(CoreError::ConfigError(format!(
            "package name `{raw}` must be 1..=128 characters"
        )));
    }
    let bytes = pkg.as_bytes();
    let first_ok = bytes[0].is_ascii_alphanumeric();
    let rest_ok = bytes[1..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'.' | b'+' | b'_' | b'-'));
    if !first_ok || !rest_ok {
        return Err(CoreError::ConfigError(format!(
            "invalid package name `{pkg}`: must match ^[A-Za-z0-9][A-Za-z0-9.+_-]{{0,127}}$"
        )));
    }
    Ok(pkg.to_string())
}

/// Desktop environment packages that trigger automatic VNC/noVNC/xrdp/icon bridge setup
/// and `ImageTier::Desktop` promotion across core, CLI, Tauri, Guest Agent, and UI.
pub const CUSTOM_DE_PACKAGES: &[&str] = &[
    "gnome-core",
    "gnome-shell",
    "gnome-session",
    "kali-desktop-gnome",
    "kali-desktop-xfce",
    "kali-desktop-kde",
    "kde-plasma-desktop",
    "plasma-desktop",
    "mate-desktop-environment",
    "mate-desktop-environment-core",
    "mate-desktop",
    "mate-session-manager",
    "lxqt",
    "lxqt-core",
    "lxqt-session",
    "xfce4",
    "xfce4-session",
];

/// Return `true` if `pkg` is a desktop environment package.
pub fn is_custom_desktop_package(pkg: &str) -> bool {
    let trimmed = pkg.trim();
    CUSTOM_DE_PACKAGES.contains(&trimmed)
}

/// Validate and deduplicate a list of custom package names (max 128).
pub fn normalize_and_validate_packages(pkgs: &[String]) -> CoreResult<Vec<String>> {
    let mut out = Vec::new();
    for raw in pkgs {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let valid = validate_package_name(trimmed)?;
        if !out.contains(&valid) {
            out.push(valid);
        }
    }
    if out.len() > 128 {
        return Err(CoreError::ConfigError(
            "at most 128 custom packages may be specified per request".into(),
        ));
    }
    Ok(out)
}

/// Network isolation & multi-VM topology mode (VMware-style).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NetworkMode {
    /// QEMU SLIRP NAT sharing the Windows host IP (customizable private /24 subnet & guest IP).
    #[default]
    Nat,
    /// QEMU SLIRP with `restrict=on` (blocks all guest outbound internet & LAN egress).
    Sandbox,
    /// Connects multiple running VMs on a shared localhost L2 virtual switch with static IPs.
    CustomLan,
}

impl NetworkMode {
    pub fn as_str(self) -> &'static str {
        match self {
            NetworkMode::Nat => "nat",
            NetworkMode::Sandbox => "sandbox",
            NetworkMode::CustomLan => "custom_lan",
        }
    }
}

impl fmt::Display for NetworkMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

fn default_network_subnet_cidr() -> String {
    SLIRP_SUBNET_CIDR.to_string()
}

fn default_network_guest_ip() -> String {
    SLIRP_GUEST_IP.to_string()
}

fn default_lan_segment() -> String {
    "lab-net-1".to_string()
}

/// Per-instance virtual network configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmNetworkConfig {
    #[serde(default)]
    pub mode: NetworkMode,
    #[serde(default = "default_network_subnet_cidr")]
    pub subnet_cidr: String,
    #[serde(default = "default_network_guest_ip")]
    pub guest_ip: String,
    #[serde(default = "default_lan_segment")]
    pub lan_segment: String,
    #[serde(default)]
    pub allow_internet: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mac_address: String,
}

impl Default for VmNetworkConfig {
    fn default() -> Self {
        Self {
            mode: NetworkMode::Nat,
            subnet_cidr: default_network_subnet_cidr(),
            guest_ip: default_network_guest_ip(),
            lan_segment: default_lan_segment(),
            allow_internet: false,
            mac_address: String::new(),
        }
    }
}

/// Network configuration payload injected to Guest Agent via QEMU `fw_cfg`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FwCfgNetwork {
    pub mode: NetworkMode,
    pub primary_subnet_cidr: String,
    pub primary_ip: String,
    pub primary_gateway: String,
    pub primary_dns: String,
    pub primary_mac: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_subnet_cidr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_ip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_mac: Option<String>,
}

/// Validate that `cidr` is a strict RFC1918 private IPv4 `/24` (`a.b.c.0/24`) and return `[a, b, c]`.
pub fn parse_private_ipv4_slash24(cidr: &str) -> CoreResult<[u8; 3]> {
    let trimmed = cidr.trim();
    let Some((ip_str, prefix_str)) = trimmed.split_once('/') else {
        return Err(CoreError::ConfigError(format!(
            "invalid subnet CIDR `{trimmed}`: expected RFC1918 /24 such as 10.0.2.0/24"
        )));
    };
    if prefix_str != "24" {
        return Err(CoreError::ConfigError(format!(
            "invalid subnet CIDR `{trimmed}`: only /24 subnets are supported"
        )));
    }
    let ip: std::net::Ipv4Addr = ip_str.parse().map_err(|_| {
        CoreError::ConfigError(format!(
            "invalid subnet IPv4 address `{ip_str}` in `{trimmed}`"
        ))
    })?;
    let octets = ip.octets();
    if octets[3] != 0 {
        return Err(CoreError::ConfigError(format!(
            "invalid subnet CIDR `{trimmed}`: network address must end in .0/24"
        )));
    }
    let is_rfc1918 = octets[0] == 10
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 168);
    if !is_rfc1918 {
        return Err(CoreError::ConfigError(format!(
            "subnet `{trimmed}` must be an RFC1918 private range (10.x.x.0/24, 172.16-31.x.0/24, or 192.168.x.0/24)"
        )));
    }
    Ok([octets[0], octets[1], octets[2]])
}

/// Derive QEMU SLIRP host gateway (`.2`) and DNS server (`.3`) for a validated `/24` subnet.
pub fn derive_subnet_gateway_dns(cidr: &str) -> CoreResult<(String, String)> {
    let [a, b, c] = parse_private_ipv4_slash24(cidr)?;
    Ok((format!("{a}.{b}.{c}.2"), format!("{a}.{b}.{c}.3")))
}

/// Validate a virtual LAN segment identifier (`^[A-Za-z0-9][A-Za-z0-9_-]{0,31}$`).
pub fn validate_lan_segment(raw: &str) -> CoreResult<String> {
    let seg = raw.trim();
    if seg.is_empty() || seg.len() > 32 {
        return Err(CoreError::ConfigError(
            "LAN segment name must be 1..=32 ASCII characters".into(),
        ));
    }
    let bytes = seg.as_bytes();
    let first_ok = bytes[0].is_ascii_alphanumeric();
    let rest_ok = bytes[1..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-');
    if !first_ok || !rest_ok {
        return Err(CoreError::ConfigError(format!(
            "invalid LAN segment `{seg}`: must match ^[A-Za-z0-9][A-Za-z0-9_-]{{0,31}}$"
        )));
    }
    Ok(seg.to_string())
}

/// Normalize and validate an optional unicast colon-separated MAC address (`xx:xx:xx:xx:xx:xx`).
pub fn normalize_and_validate_mac(raw: &str) -> CoreResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.len() != 6 || parts.iter().any(|p| p.len() != 2) {
        return Err(CoreError::ConfigError(format!(
            "invalid MAC address `{trimmed}`: expected xx:xx:xx:xx:xx:xx"
        )));
    }
    let mut octets = [0u8; 6];
    for (i, part) in parts.iter().enumerate() {
        octets[i] = u8::from_str_radix(part, 16).map_err(|_| {
            CoreError::ConfigError(format!("invalid hex octet `{part}` in MAC `{trimmed}`"))
        })?;
    }
    if (octets[0] & 1) != 0 {
        return Err(CoreError::ConfigError(format!(
            "MAC address `{trimmed}` must be unicast (first octet must be even)"
        )));
    }
    if octets == [0, 0, 0, 0, 0, 0] || octets == [0xff; 6] {
        return Err(CoreError::ConfigError(format!(
            "MAC address `{trimmed}` cannot be all-zero or broadcast"
        )));
    }
    Ok(format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        octets[0], octets[1], octets[2], octets[3], octets[4], octets[5]
    ))
}

/// Validate and normalize a `VmNetworkConfig`.
pub fn validate_vm_network_config(net: &VmNetworkConfig) -> CoreResult<VmNetworkConfig> {
    let [a, b, c] = parse_private_ipv4_slash24(&net.subnet_cidr)?;
    let normalized_cidr = format!("{a}.{b}.{c}.0/24");
    let ip_str = net.guest_ip.trim();
    let ip: std::net::Ipv4Addr = ip_str
        .parse()
        .map_err(|_| CoreError::ConfigError(format!("invalid guest IPv4 address `{ip_str}`")))?;
    let octets = ip.octets();
    if [octets[0], octets[1], octets[2]] != [a, b, c] {
        return Err(CoreError::ConfigError(format!(
            "guest IP `{ip}` is outside subnet `{normalized_cidr}`"
        )));
    }
    if octets[3] < 4 || octets[3] > 254 {
        return Err(CoreError::ConfigError(format!(
            "guest IP `{ip}` host octet must be between 4 and 254 (.0-.3 and .255 are reserved)"
        )));
    }
    let seg_raw = if net.lan_segment.trim().is_empty() {
        default_lan_segment()
    } else {
        net.lan_segment.clone()
    };
    let lan_segment = validate_lan_segment(&seg_raw)?;
    let mac_address = normalize_and_validate_mac(&net.mac_address)?;
    Ok(VmNetworkConfig {
        mode: net.mode,
        subnet_cidr: normalized_cidr,
        guest_ip: ip.to_string(),
        lan_segment,
        allow_internet: net.allow_internet,
        mac_address,
    })
}

/// Derive a deterministic locally-administered unicast MAC address from `(scope, instance_id)`.
pub fn derive_deterministic_mac(scope: &str, instance_id: &str, third_octet: u8) -> [u8; 6] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(scope.as_bytes());
    hasher.update(b":");
    hasher.update(instance_id.as_bytes());
    let digest = hasher.finalize();
    let mut last = digest[2];
    if [third_octet, digest[0], digest[1], last] == [0x00, 0x12, 0x34, 0x56] {
        last ^= 0x01;
    }
    [0x52, 0x54, third_octet, digest[0], digest[1], last]
}

fn format_mac(mac: [u8; 6]) -> String {
    format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

/// Resolve primary (`eth0`) MAC for an instance, preserving legacy `52:54:00:12:34:56`
/// for default `10.0.2.0/24` + `10.0.2.15` configs so existing fastboot profiles stay intact.
pub fn effective_primary_mac(instance_id: &str, net: &VmNetworkConfig) -> String {
    if !net.mac_address.trim().is_empty()
        && let Ok(norm) = normalize_and_validate_mac(&net.mac_address)
    {
        return norm;
    }
    if net.mode != NetworkMode::CustomLan
        && net.subnet_cidr.trim() == SLIRP_SUBNET_CIDR
        && net.guest_ip.trim() == SLIRP_GUEST_IP
    {
        return "52:54:00:12:34:56".to_string();
    }
    format_mac(derive_deterministic_mac("primary", instance_id, 0x00))
}

/// Resolve secondary virtual LAN (`eth1`) MAC bytes and formatted string.
pub fn effective_lan_mac(instance_id: &str) -> ([u8; 6], String) {
    let bytes = derive_deterministic_mac("lan", instance_id, 0x01);
    (bytes, format_mac(bytes))
}

/// Return the first other VM instance whose configured `guest_ip` collides with `candidate`.
pub fn check_instance_ip_conflict<'a>(
    instances: &'a [VmInstance],
    target_id: &str,
    candidate: &VmNetworkConfig,
) -> Option<&'a VmInstance> {
    let target_ip = candidate.guest_ip.trim();
    instances
        .iter()
        .find(|inst| inst.id != target_id && inst.network.guest_ip.trim() == target_ip)
}

/// Pick the first unoccupied host IPv4 address inside a validated RFC1918 `/24` subnet.
pub fn suggest_available_guest_ip(
    subnet_cidr: &str,
    instances: &[VmInstance],
    exclude_instance_id: Option<&str>,
) -> CoreResult<String> {
    let [a, b, c] = parse_private_ipv4_slash24(subnet_cidr)?;
    let used: std::collections::HashSet<&str> = instances
        .iter()
        .filter(|inst| exclude_instance_id != Some(inst.id.as_str()))
        .map(|inst| inst.network.guest_ip.trim())
        .collect();
    let order: Vec<u8> = if [a, b, c] == [10, 0, 2] {
        (15u8..=254).chain(10u8..=14).chain(4u8..=9).collect()
    } else {
        (10u8..=254).chain(4u8..=9).collect()
    };
    for octet in order {
        let candidate = format!("{a}.{b}.{c}.{octet}");
        if !used.contains(candidate.as_str()) {
            return Ok(candidate);
        }
    }
    Err(CoreError::ConfigError(format!(
        "no unoccupied host IP addresses remain in subnet `{a}.{b}.{c}.0/24`"
    )))
}

/// Persistent VM instance metadata for multi-instance management (supports concurrent VMs).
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_packages: Vec<String>,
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
    #[serde(default = "default_legacy_guest_username")]
    pub guest_username: String,
    #[serde(default)]
    pub network: VmNetworkConfig,
}

impl VmInstance {
    /// Return the instance's validated Linux username, falling back to `"tinsley"` for legacy entries.
    pub fn effective_guest_username(&self) -> &str {
        let u = self.guest_username.trim();
        if u.is_empty() { "tinsley" } else { u }
    }
}

/// VM boot mode for launch telemetry and fallback tracking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BootMode {
    Direct,
    #[default]
    Firmware,
}

/// Virtio-balloon memory reclamation snapshot (all values in MiB).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BalloonState {
    pub configured_mb: u64,
    pub actual_mb: u64,
    pub reclaimed_mb: u64,
}

/// High-level change event categories emitted by `VmManager::subscribe()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VmEventKind {
    Runtime,
    Health,
    Balloon,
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
    /// Recreate `vm/system.qcow2` overlay; preserve `vm/home.qcow2` (`/home/tinsley`).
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
        self.to_qmp_hostfwd_add_for(netdev_id, "")
    }

    /// Format HMP `hostfwd_add` command targeting an explicit guest IP when provided.
    pub fn to_qmp_hostfwd_add_for(&self, netdev_id: &str, guest_ip: &str) -> String {
        format!(
            "hostfwd_add {} {}:{}:{}-{}:{}",
            netdev_id,
            self.protocol.as_str(),
            self.bind_addr,
            self.host_port,
            guest_ip.trim(),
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
        self.to_qemu_hostfwd_arg_for("")
    }

    /// Format `-netdev user,...,hostfwd=...` targeting an explicit guest IP when provided.
    pub fn to_qemu_hostfwd_arg_for(&self, guest_ip: &str) -> String {
        format!(
            "hostfwd={}:{}:{}-{}:{}",
            self.protocol.as_str(),
            self.bind_addr,
            self.host_port,
            guest_ip.trim(),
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
    "tinsley".to_string()
}

fn default_instance_id() -> String {
    "default".to_string()
}

/// Persistent user configuration (`%USERPROFILE%\.tinsley-vm\config.json`).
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
    #[serde(default = "default_true", alias = "fastBoot")]
    pub fast_boot: bool,
    #[serde(default = "default_true", alias = "closeToTray")]
    pub close_to_tray: bool,
    #[serde(default = "default_true", alias = "idleReclaim")]
    pub idle_reclaim: bool,
    #[serde(default = "default_true", alias = "autoCheckUpdates")]
    pub auto_check_updates: bool,
    #[serde(default, alias = "updateIncludePrereleases")]
    pub update_include_prereleases: bool,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        alias = "skippedUpdateVersion"
    )]
    pub skipped_update_version: String,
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
            fast_boot: true,
            close_to_tray: true,
            idle_reclaim: true,
            auto_check_updates: true,
            update_include_prereleases: false,
            skipped_update_version: String::new(),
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_mode: Option<BootMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_channel_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_mode: Option<NetworkMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest_ip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_ip: Option<String>,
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

/// Read-only per-boot JSON injected via QEMU `-fw_cfg name=opt/tinsley/runtime,file=...`
/// and read inside Linux at `/sys/firmware/qemu_fw_cfg/by_name/opt/tinsley/runtime/raw`.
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
    #[serde(default = "default_legacy_guest_username")]
    pub guest_username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_password: Option<String>,
    #[serde(default)]
    pub distro: DistroId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<FwCfgNetwork>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<ShellStatus>,
    #[serde(default)]
    pub listening_ports: Vec<DetectedPort>,
}

impl HealthSnapshot {
    /// Convert raw `tinsley-agent` `GET /v1/healthz` JSON payload into normalized `HealthSnapshot`.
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
            shell: wire.shell.clone(),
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balloon: Option<BalloonState>,
    #[serde(default)]
    pub push_active: bool,
    #[serde(default)]
    pub seq: u64,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub instance_states: HashMap<String, VmState>,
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
// Guest `tinsley-agent` (:7700) Exact Wire Schemas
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

/// Wire response returned directly by `tinsley-agent` `GET /v1/healthz`.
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<ShellStatus>,
    #[serde(default)]
    pub listening_ports: Vec<DetectedPort>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellStatus {
    pub default: String,
    #[serde(default)]
    pub zsh_installed: bool,
    #[serde(default)]
    pub autosuggestions: bool,
    #[serde(default)]
    pub syntax_highlighting: bool,
    #[serde(default)]
    pub fzf: bool,
    #[serde(default)]
    pub zshrc_configured: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellSetupResponse {
    pub ok: bool,
    pub shell: ShellStatus,
    #[serde(default)]
    pub log: String,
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
    #[serde(default)]
    pub toolkits: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageSearchItem {
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub installed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageSearchResponse {
    pub distro: String,
    pub pkg_manager: String,
    pub query: String,
    #[serde(default)]
    pub results: Vec<PackageSearchItem>,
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

    #[error("another Tinsley-VM instance is already running: {0}")]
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

/// Transport client communicating with guest `tinsley-agent` (`:7700`).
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
    async fn search_packages(&self, query: &str, limit: u16) -> CoreResult<PackageSearchResponse>;
    async fn install_packages(
        &self,
        req: &PackageInstallRequest,
    ) -> CoreResult<PackageInstallResponse>;
    async fn set_root_password(&self, password: &str) -> CoreResult<()>;
    async fn setup_zsh_shell(&self) -> CoreResult<ShellSetupResponse>;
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
    fn default_naming_and_credential_validation_rules() {
        let mut existing: Vec<VmInstance> = Vec::new();
        assert_eq!(
            default_instance_name(DistroId::Kali, &existing),
            "Tinsley-VM-Kali-1"
        );
        assert_eq!(
            default_guest_username(DistroId::Kali, &existing),
            "tinsley-vm-kali-1"
        );
        existing.push(VmInstance {
            id: "k1".into(),
            name: "Tinsley-VM-Kali-1".into(),
            distro: DistroId::Kali,
            tier: ImageTier::Base,
            toolkits: vec![],
            custom_packages: vec![],
            vcpus: 2,
            memory_mb: 1536,
            provisioned: true,
            legacy_prebuilt: false,
            created_at: String::new(),
            guest_username: "tinsley-vm-kali-1".into(),
            network: VmNetworkConfig::default(),
        });
        assert_eq!(
            default_instance_name(DistroId::Kali, &existing),
            "Tinsley-VM-Kali-2"
        );
        assert_eq!(
            default_guest_username(DistroId::Kali, &existing),
            "tinsley-vm-kali-2"
        );

        assert_eq!(
            normalize_and_validate_packages(&[
                " htop ".into(),
                "g++".into(),
                "htop".into(),
                "".into(),
            ])
            .unwrap(),
            vec!["htop", "g++"]
        );
        assert!(validate_package_name("-o").is_err());
        assert!(validate_package_name("htop;rm").is_err());
        assert!(validate_package_name("../pkg").is_err());
        assert_eq!(
            default_instance_name(DistroId::Debian13, &existing),
            "Tinsley-VM-Debian-1"
        );
        assert_eq!(
            normalize_and_validate_guest_username("  Alice_01 ").unwrap(),
            "alice_01"
        );
        assert!(normalize_and_validate_guest_username("root").is_err());
        assert!(normalize_and_validate_guest_username("1bad").is_err());
        assert!(normalize_and_validate_guest_username("a;rm -rf").is_err());
        assert!(validate_password_secret("S3cure!Pass").is_ok());
        assert!(validate_password_secret("").is_err());
        assert!(validate_password_secret("bad\nroot:x").is_err());
        assert_eq!(
            derive_guest_hostname("Tinsley-VM-Kali-1", "tinsley-vm"),
            "tinsley-vm-kali-1"
        );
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
            "capture": { "active": true, "file_path": "/home/tinsley/captures/lab.pcapng" },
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

    #[test]
    fn network_validation_mac_derivation_and_ip_suggestion() {
        assert_eq!(
            parse_private_ipv4_slash24("10.0.2.0/24").unwrap(),
            [10, 0, 2]
        );
        assert_eq!(
            parse_private_ipv4_slash24("172.16.10.0/24").unwrap(),
            [172, 16, 10]
        );
        assert_eq!(
            parse_private_ipv4_slash24("192.168.50.0/24").unwrap(),
            [192, 168, 50]
        );
        assert!(parse_private_ipv4_slash24("8.8.8.0/24").is_err());
        assert!(parse_private_ipv4_slash24("10.0.2.1/24").is_err());
        assert!(parse_private_ipv4_slash24("10.0.2.0/16").is_err());
        assert!(parse_private_ipv4_slash24("172.32.0.0/24").is_err());
        assert_eq!(
            derive_subnet_gateway_dns("192.168.50.0/24").unwrap(),
            ("192.168.50.2".into(), "192.168.50.3".into())
        );

        let valid = VmNetworkConfig {
            mode: NetworkMode::Sandbox,
            subnet_cidr: "192.168.50.0/24".into(),
            guest_ip: "192.168.50.20".into(),
            lan_segment: " lab_1 ".into(),
            allow_internet: false,
            mac_address: "52:54:00:AB:CD:EF".into(),
        };
        let norm = validate_vm_network_config(&valid).unwrap();
        assert_eq!(norm.lan_segment, "lab_1");
        assert_eq!(norm.mac_address, "52:54:00:ab:cd:ef");

        // Reserved gateway/DNS/broadcast/out-of-subnet rejected
        for bad_ip in [
            "192.168.50.0",
            "192.168.50.1",
            "192.168.50.2",
            "192.168.50.3",
            "192.168.50.255",
            "10.0.2.15",
        ] {
            let bad = VmNetworkConfig {
                guest_ip: bad_ip.into(),
                ..norm.clone()
            };
            assert!(
                validate_vm_network_config(&bad).is_err(),
                "expected {bad_ip} to fail"
            );
        }
        assert!(normalize_and_validate_mac("53:54:00:11:22:33").is_err()); // multicast
        assert!(normalize_and_validate_mac("00:00:00:00:00:00").is_err());
        assert!(validate_lan_segment("bad segment;").is_err());

        // Legacy default preserves 52:54:00:12:34:56; custom IP/mode derives distinct unicast MAC
        assert_eq!(
            effective_primary_mac("default", &VmNetworkConfig::default()),
            "52:54:00:12:34:56"
        );
        let custom_mac = effective_primary_mac("inst-a", &norm);
        assert_ne!(custom_mac, "52:54:00:12:34:56");
        let (_, lan_mac) = effective_lan_mac("inst-a");
        assert!(lan_mac.starts_with("52:54:01:"));

        let instances = vec![
            VmInstance {
                id: "a".into(),
                name: "VM-A".into(),
                distro: DistroId::Debian13,
                tier: ImageTier::Base,
                toolkits: vec![],
                custom_packages: vec![],
                vcpus: 2,
                memory_mb: 1536,
                provisioned: true,
                legacy_prebuilt: false,
                created_at: String::new(),
                guest_username: "tinsley".into(),
                network: VmNetworkConfig::default(),
            },
            VmInstance {
                id: "b".into(),
                name: "VM-B".into(),
                distro: DistroId::Kali,
                tier: ImageTier::Base,
                toolkits: vec![],
                custom_packages: vec![],
                vcpus: 2,
                memory_mb: 1536,
                provisioned: true,
                legacy_prebuilt: false,
                created_at: String::new(),
                guest_username: "tinsley".into(),
                network: VmNetworkConfig {
                    guest_ip: "10.0.2.16".into(),
                    ..VmNetworkConfig::default()
                },
            },
        ];
        assert_eq!(
            suggest_available_guest_ip("10.0.2.0/24", &instances, None).unwrap(),
            "10.0.2.17"
        );
        assert_eq!(
            check_instance_ip_conflict(&instances, "b", &VmNetworkConfig::default())
                .map(|i| i.id.as_str()),
            Some("a")
        );
    }
}
