//! Actionable failure diagnosis, ANSI/secret log scrubbing, local host proxy detection,
//! safe download cache cleanup, and elevated WHPX enablement helpers.

use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::arch::{CheckStatus, CoreError, CoreResult, DISM_ENABLE_WHPX_CMD, DoctorReport};
use crate::events::sanitize_text;
use crate::paths::AppPaths;

const COMMON_PROXY_PORTS: &[u16] = &[7897, 7890, 10808, 10809, 2080, 1080, 8080, 8118];

/// One-click remediation action identifiers exposed to CLI and Desktop UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemediationActionKind {
    EnableWhpx,
    MigrateStorage,
    ClearDownloadCache,
    ProbeMirrors,
    DetectHostProxy,
    OpenInstallDir,
    OpenWizard,
    ExportDiagnostics,
    RetryDeploy,
}

/// Structured remediation action displayed alongside a diagnosed failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemediationAction {
    pub kind: RemediationActionKind,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub primary: bool,
}

/// Root-cause classification for provisioning, doctor, or VM runtime failures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureDiagnosis {
    pub code: String,
    pub severity: String,
    pub title: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default)]
    pub actions: Vec<RemediationAction>,
}

/// Live streaming provisioning log batch emitted over Tauri events (`tinsley://provision-log`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvisionLogChunk {
    pub instance_id: String,
    pub source: String,
    pub lines: Vec<String>,
}

/// Result of probing Windows system proxy, environment variables, and common localhost ports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostProxyDetection {
    pub detected_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default)]
    pub candidates_checked: Vec<u16>,
}

/// Summary of safe partial/temp file cleanup inside `downloads/` and `images/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheCleanResult {
    pub removed_files: usize,
    pub freed_bytes: u64,
}

fn ansi_osc_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)").unwrap())
}

fn ansi_csi_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]").unwrap())
}

/// Strip ANSI escape codes, resolve carriage-return progress overwrites, drop non-tab control
/// characters, and scrub secrets (`Bearer`, tokens, passwords, SSH private keys).
pub fn strip_ansi_and_control(raw: &str) -> String {
    let no_osc = ansi_osc_regex().replace_all(raw, "");
    let no_csi = ansi_csi_regex().replace_all(&no_osc, "");
    let mut lines_out = Vec::new();

    for raw_line in no_csi.split('\n') {
        let last_segment = raw_line
            .split('\r')
            .rfind(|seg| !seg.is_empty())
            .unwrap_or("");
        let cleaned: String = last_segment
            .chars()
            .filter(|c| *c == '\t' || !c.is_control())
            .collect();
        let trimmed = cleaned.trim_end();
        if !trimmed.is_empty() {
            lines_out.push(sanitize_text(trimmed));
        }
    }

    lines_out.join("\n")
}

/// Classify a runtime, doctor, or provisioning error into a structured diagnosis with targeted
/// one-click remediation actions.
pub fn classify_failure(
    error_msg: &str,
    serial_tail: Option<&str>,
    doctor: Option<&DoctorReport>,
) -> FailureDiagnosis {
    let err_trim = sanitize_text(error_msg.trim());
    let combined = match serial_tail {
        Some(tail) if !tail.trim().is_empty() => {
            format!("{err_trim}\n{}", strip_ansi_and_control(tail))
        }
        _ => err_trim.clone(),
    };
    let lower = combined.to_ascii_lowercase();

    let detail = if let Some(tail) = serial_tail {
        let cleaned = strip_ansi_and_control(tail);
        if cleaned.is_empty() {
            (!err_trim.is_empty()).then_some(err_trim.clone())
        } else {
            let tail_lines: Vec<&str> = cleaned.lines().collect();
            let start = tail_lines.len().saturating_sub(24);
            Some(tail_lines[start..].join("\n"))
        }
    } else {
        (!err_trim.is_empty()).then_some(err_trim.clone())
    };

    // 1. WHPX disabled / hypervisor unavailable
    let doctor_whpx_missing = doctor.is_some_and(|d| !d.whpx_available);
    if lower.contains("whpx")
        || lower.contains("hypervisorplatform")
        || lower.contains("hypervisor platform")
        || lower.contains("winhvplatform")
        || (doctor_whpx_missing && lower.contains("accel"))
    {
        return FailureDiagnosis {
            code: "whpx_disabled".into(),
            severity: "warn".into(),
            title: "WHPX 硬件虚拟化未开启".into(),
            summary:
                "当前未检测到 Windows Hypervisor Platform，启用后可获得接近原生的启动与运行速度。"
                    .into(),
            detail,
            actions: vec![
                RemediationAction {
                    kind: RemediationActionKind::EnableWhpx,
                    label: "管理员一键开启 WHPX".into(),
                    command: Some(DISM_ENABLE_WHPX_CMD.into()),
                    primary: true,
                },
                RemediationAction {
                    kind: RemediationActionKind::ExportDiagnostics,
                    label: "导出诊断包".into(),
                    command: None,
                    primary: false,
                },
            ],
        };
    }

    // 2. Disk space insufficient
    let doctor_disk_fail = doctor.is_some_and(|d| {
        d.checks
            .iter()
            .any(|c| c.id == "disk_space" && c.status == CheckStatus::Fail)
    });
    if doctor_disk_fail
        || lower.contains("disk_space")
        || lower.contains("no space left")
        || lower.contains("insufficient disk")
        || lower.contains("os error 112")
        || lower.contains("enospc")
        || lower.contains("可用空间不足")
    {
        return FailureDiagnosis {
            code: "disk_space_low".into(),
            severity: "error".into(),
            title: "目标磁盘空间不足".into(),
            summary:
                "镜像下载或虚拟机磁盘写入空间不足，建议先清理残留缓存或将存储目录迁移至更大分区。"
                    .into(),
            detail,
            actions: vec![
                RemediationAction {
                    kind: RemediationActionKind::ClearDownloadCache,
                    label: "清理下载缓存".into(),
                    command: None,
                    primary: true,
                },
                RemediationAction {
                    kind: RemediationActionKind::MigrateStorage,
                    label: "迁移存储目录".into(),
                    command: None,
                    primary: false,
                },
                RemediationAction {
                    kind: RemediationActionKind::ExportDiagnostics,
                    label: "导出诊断包".into(),
                    command: None,
                    primary: false,
                },
            ],
        };
    }

    // 3. QEMU runtime blocked by SAC / Defender / AV / missing binary
    if lower.contains("4551")
        || lower.contains("smart app control")
        || lower.contains("智能应用控制")
        || lower.contains("access is denied")
        || lower.contains("os error 5")
        || lower.contains("os error 740")
        || lower.contains("qemu-system-x86_64")
        || lower.contains("qemu_runtime")
        || lower.contains("杀毒软件")
    {
        return FailureDiagnosis {
            code: "qemu_blocked".into(),
            severity: "error".into(),
            title: "QEMU 运行时被拦截或缺失".into(),
            summary: "Windows 安全策略、智能应用控制 (SAC) 或杀毒软件阻止了 QEMU 执行，请打开程序目录检查或加入白名单。".into(),
            detail,
            actions: vec![
                RemediationAction {
                    kind: RemediationActionKind::OpenInstallDir,
                    label: "打开程序目录".into(),
                    command: None,
                    primary: true,
                },
                RemediationAction {
                    kind: RemediationActionKind::ExportDiagnostics,
                    label: "导出诊断包".into(),
                    command: None,
                    primary: false,
                },
                RemediationAction {
                    kind: RemediationActionKind::RetryDeploy,
                    label: "重试".into(),
                    command: None,
                    primary: false,
                },
            ],
        };
    }

    // 3.5 Unprovisioned raw cloud image / missing agent
    if lower.contains("unprovisioned")
        || lower.contains("raw cloud image")
        || lower.contains("尚未完成实例装机")
        || lower.contains("tinsley-agent did not become ready")
    {
        return FailureDiagnosis {
            code: "unprovisioned_image".into(),
            severity: "error".into(),
            title: "实例尚未完成初始化或 Agent 未就绪".into(),
            summary: "检测到当前磁盘未完成自动装机（可能仅为原始云镜像）或 Guest Agent 启动超时，请前往部署向导重新创建并完成自动装机。".into(),
            detail,
            actions: vec![
                RemediationAction {
                    kind: RemediationActionKind::OpenWizard,
                    label: "前往部署向导".into(),
                    command: None,
                    primary: true,
                },
                RemediationAction {
                    kind: RemediationActionKind::ExportDiagnostics,
                    label: "导出诊断包".into(),
                    command: None,
                    primary: false,
                },
            ],
        };
    }

    // 4. First-boot NoCloud provisioning timeout
    if lower.contains("provisioning timed out")
        || lower.contains("did not complete")
        || lower.contains("nocloud")
        || lower.contains("cloud provisioning")
        || lower.contains("cloud-init")
        || lower.contains("装机超时")
    {
        return FailureDiagnosis {
            code: "provision_timeout".into(),
            severity: "error".into(),
            title: "自动装机阶段超时或中断".into(),
            summary:
                "虚拟机首次启动时未能完成软件源访问或初始化脚本，请检查宿主机代理与镜像源后重试。"
                    .into(),
            detail,
            actions: vec![
                RemediationAction {
                    kind: RemediationActionKind::DetectHostProxy,
                    label: "探测并同步代理".into(),
                    command: None,
                    primary: true,
                },
                RemediationAction {
                    kind: RemediationActionKind::ProbeMirrors,
                    label: "重新测速镜像源".into(),
                    command: None,
                    primary: false,
                },
                RemediationAction {
                    kind: RemediationActionKind::ExportDiagnostics,
                    label: "导出诊断包".into(),
                    command: None,
                    primary: false,
                },
                RemediationAction {
                    kind: RemediationActionKind::RetryDeploy,
                    label: "重新部署".into(),
                    command: None,
                    primary: false,
                },
            ],
        };
    }

    // 5. Mirror / network download timeout or failure
    if lower.contains("timeout")
        || lower.contains("timed out")
        || lower.contains("dns")
        || lower.contains("connection refused")
        || lower.contains("connection reset")
        || lower.contains("error sending request")
        || lower.contains("mirror")
        || lower.contains("checksum")
        || lower.contains("sha-256")
        || lower.contains("sha256")
        || lower.contains("download")
        || lower.contains("502")
        || lower.contains("503")
        || lower.contains("504")
        || lower.contains("404")
    {
        return FailureDiagnosis {
            code: "mirror_timeout".into(),
            severity: "error".into(),
            title: "镜像源连接超时或校验失败".into(),
            summary: "无法稳定访问镜像源或下载分片已损坏，可自动探测宿主机代理、清理半成品缓存并重新测速镜像源。".into(),
            detail,
            actions: vec![
                RemediationAction {
                    kind: RemediationActionKind::DetectHostProxy,
                    label: "探测并同步代理".into(),
                    command: None,
                    primary: true,
                },
                RemediationAction {
                    kind: RemediationActionKind::ProbeMirrors,
                    label: "重新测速镜像源".into(),
                    command: None,
                    primary: false,
                },
                RemediationAction {
                    kind: RemediationActionKind::ClearDownloadCache,
                    label: "清理下载缓存".into(),
                    command: None,
                    primary: false,
                },
                RemediationAction {
                    kind: RemediationActionKind::RetryDeploy,
                    label: "重试".into(),
                    command: None,
                    primary: false,
                },
            ],
        };
    }

    // 6. Unknown / generic fallback
    FailureDiagnosis {
        code: "unknown_error".into(),
        severity: "error".into(),
        title: "操作未完成".into(),
        summary: "请展开详细信息查看原因，或导出脱敏诊断包以便定位问题。".into(),
        detail,
        actions: vec![
            RemediationAction {
                kind: RemediationActionKind::ExportDiagnostics,
                label: "导出诊断包".into(),
                command: None,
                primary: true,
            },
            RemediationAction {
                kind: RemediationActionKind::RetryDeploy,
                label: "重试".into(),
                command: None,
                primary: false,
            },
        ],
    }
}

/// Extract a valid TCP port from common proxy string formats (`http://127.0.0.1:7897`,
/// `127.0.0.1:7890`, `http=127.0.0.1:7890;https=127.0.0.1:7890`, etc.).
pub fn parse_proxy_port(raw: &str) -> Option<u16> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let segments: Vec<&str> = trimmed
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    // Prefer https= or http= when semicolon-delimited Windows ProxyServer syntax is used.
    let ordered = segments
        .iter()
        .copied()
        .filter(|s| s.to_ascii_lowercase().starts_with("https="))
        .chain(
            segments
                .iter()
                .copied()
                .filter(|s| s.to_ascii_lowercase().starts_with("http=")),
        )
        .chain(segments.iter().copied());

    for seg in ordered {
        let value = seg.split_once('=').map(|(_, v)| v).unwrap_or(seg).trim();
        let without_scheme = value
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or(value);
        let host_port = without_scheme.split('/').next().unwrap_or(without_scheme);
        let host_port = host_port
            .rsplit_once('@')
            .map(|(_, hp)| hp)
            .unwrap_or(host_port);
        if let Some((_, port_str)) = host_port.rsplit_once(':')
            && let Ok(port) = port_str.trim().parse::<u16>()
            && port > 0
        {
            return Some(port);
        }
    }
    None
}

fn is_localhost_port_listening(port: u16) -> bool {
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    TcpStream::connect_timeout(&addr, Duration::from_millis(120)).is_ok()
}

/// Detect an active local host proxy via Windows system proxy registry, environment variables,
/// and quick localhost TCP probes on common proxy ports.
pub fn detect_local_host_proxy() -> HostProxyDetection {
    let candidates_checked = COMMON_PROXY_PORTS.to_vec();

    #[cfg(windows)]
    if let Some((enabled, server)) = read_windows_proxy_setting()
        && enabled
        && let Some(port) = parse_proxy_port(&server)
    {
        return HostProxyDetection {
            detected_port: Some(port),
            source: Some("windows_system_proxy".into()),
            candidates_checked,
        };
    }

    for var in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        if let Ok(val) = std::env::var(var)
            && let Some(port) = parse_proxy_port(&val)
        {
            return HostProxyDetection {
                detected_port: Some(port),
                source: Some(format!("env:{var}")),
                candidates_checked,
            };
        }
    }

    for &port in COMMON_PROXY_PORTS {
        if is_localhost_port_listening(port) {
            return HostProxyDetection {
                detected_port: Some(port),
                source: Some("localhost_probe".into()),
                candidates_checked,
            };
        }
    }

    HostProxyDetection {
        detected_port: None,
        source: None,
        candidates_checked,
    }
}

#[cfg(windows)]
fn read_windows_proxy_setting() -> Option<(bool, String)> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey,
        RegGetValueW, RegOpenKeyExW,
    };

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let subkey = wide(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
    let mut hkey: HKEY = 0;
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) } != 0 {
        return None;
    }

    let mut enable: u32 = 0;
    let mut enable_len: u32 = std::mem::size_of::<u32>() as u32;
    let enable_name = wide("ProxyEnable");
    let rc_enable = unsafe {
        RegGetValueW(
            hkey,
            ptr::null(),
            enable_name.as_ptr(),
            RRF_RT_REG_DWORD,
            ptr::null_mut(),
            std::ptr::addr_of_mut!(enable).cast(),
            &mut enable_len,
        )
    };
    if rc_enable != 0 || enable == 0 {
        unsafe {
            RegCloseKey(hkey);
        }
        return Some((false, String::new()));
    }

    let server_name = wide("ProxyServer");
    let mut size_bytes: u32 = 0;
    let rc_sz = unsafe {
        RegGetValueW(
            hkey,
            ptr::null(),
            server_name.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut size_bytes,
        )
    };
    if rc_sz != 0 || size_bytes < 2 {
        unsafe {
            RegCloseKey(hkey);
        }
        return Some((false, String::new()));
    }

    let mut buf = vec![0u16; (size_bytes as usize).div_ceil(2)];
    let mut buf_bytes = (buf.len() * 2) as u32;
    let rc_val = unsafe {
        RegGetValueW(
            hkey,
            ptr::null(),
            server_name.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut buf_bytes,
        )
    };
    unsafe {
        RegCloseKey(hkey);
    }
    if rc_val != 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some((true, String::from_utf16_lossy(&buf[..end])))
}

fn is_download_temp_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".part") || lower.ends_with(".tmp") || lower.ends_with(".checksum")
}

fn is_image_temp_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    name.to_ascii_lowercase().ends_with(".tmp")
}

/// Remove only partial/temporary files (`*.part`, `*.tmp`, `*.checksum`) from `downloads/`
/// and `*.tmp` from `images/`, never touching verified `.qcow2` images or VM disks.
pub fn clear_download_cache(paths: &AppPaths) -> CoreResult<CacheCleanResult> {
    let mut removed_files = 0usize;
    let mut freed_bytes = 0u64;

    for (dir, matcher) in [
        (
            paths.downloads_dir(),
            is_download_temp_file as fn(&Path) -> bool,
        ),
        (paths.images_dir(), is_image_temp_file as fn(&Path) -> bool),
    ] {
        if !dir.is_dir() {
            continue;
        }
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if !path.is_file() || !matcher(&path) {
                continue;
            }
            let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
            fs::remove_file(&path)?;
            removed_files += 1;
            freed_bytes = freed_bytes.saturating_add(len);
        }
    }

    Ok(CacheCleanResult {
        removed_files,
        freed_bytes,
    })
}

/// Trigger an elevated Windows UAC prompt running DISM to enable Windows Hypervisor Platform.
pub fn launch_elevated_whpx_enable() -> CoreResult<String> {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::{SHELLEXECUTEINFOW, ShellExecuteExW};

        fn wide(s: &str) -> Vec<u16> {
            OsStr::new(s)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        }

        let verb = wide("runas");
        let file = wide("dism.exe");
        let params =
            wide("/online /enable-feature /featurename:HypervisorPlatform /all /norestart");
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = 1;
        let ok = unsafe { ShellExecuteExW(&mut info) };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            return Err(CoreError::Other(format!(
                "failed to launch elevated DISM for WHPX: {err}"
            )));
        }
        Ok(DISM_ENABLE_WHPX_CMD.to_string())
    }

    #[cfg(not(windows))]
    {
        Err(CoreError::Other(
            "WHPX enablement is Windows-only; Linux uses KVM (/dev/kvm).".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_ansi_resolves_cr_and_redacts_secrets() {
        let raw = "\x1b[32m[ OK ]\x1b[0m Started service\r\nprogress 10%\rprogress 100%\r\n\x1b]0;title\x07Authorization: Bearer secret1234567890\n";
        let cleaned = strip_ansi_and_control(raw);
        assert!(cleaned.contains("[ OK ] Started service"));
        assert!(cleaned.contains("progress 100%"));
        assert!(!cleaned.contains("progress 10%"));
        assert!(!cleaned.contains("\x1b"));
        assert!(!cleaned.contains("secret1234567890"));
        assert!(cleaned.contains("Bearer [REDACTED]"));
    }

    #[test]
    fn classify_failure_covers_all_six_codes() {
        let whpx = classify_failure("WHPX unavailable, HypervisorPlatform missing", None, None);
        assert_eq!(whpx.code, "whpx_disabled");
        assert_eq!(whpx.actions[0].kind, RemediationActionKind::EnableWhpx);
        assert_eq!(
            whpx.actions[0].command.as_deref(),
            Some(DISM_ENABLE_WHPX_CMD)
        );

        let disk = classify_failure(
            "disk_space: no space left on device (os error 112)",
            None,
            None,
        );
        assert_eq!(disk.code, "disk_space_low");
        assert_eq!(
            disk.actions[0].kind,
            RemediationActionKind::ClearDownloadCache
        );

        let qemu = classify_failure(
            "Smart App Control blocked qemu-system-x86_64.exe (OS Error 4551)",
            None,
            None,
        );
        assert_eq!(qemu.code, "qemu_blocked");
        assert_eq!(qemu.actions[0].kind, RemediationActionKind::OpenInstallDir);

        let prov = classify_failure(
            "NoCloud provisioning timed out after 20 minutes",
            Some("cloud-init failed\n"),
            None,
        );
        assert_eq!(prov.code, "provision_timeout");
        assert_eq!(prov.actions[0].kind, RemediationActionKind::DetectHostProxy);

        let mirror = classify_failure(
            "error sending request: mirror download timed out",
            None,
            None,
        );
        assert_eq!(mirror.code, "mirror_timeout");
        assert!(
            mirror
                .actions
                .iter()
                .any(|a| a.kind == RemediationActionKind::ProbeMirrors)
        );

        let unknown = classify_failure("unexpected widget malfunction", None, None);
        assert_eq!(unknown.code, "unknown_error");
        assert_eq!(
            unknown.actions[0].kind,
            RemediationActionKind::ExportDiagnostics
        );
    }

    #[test]
    fn parse_proxy_port_handles_common_formats() {
        assert_eq!(parse_proxy_port("http://127.0.0.1:7897"), Some(7897));
        assert_eq!(parse_proxy_port("127.0.0.1:7890"), Some(7890));
        assert_eq!(
            parse_proxy_port("http=127.0.0.1:10809;https=127.0.0.1:10808"),
            Some(10808)
        );
        assert_eq!(
            parse_proxy_port("socks5://user:pass@127.0.0.1:1080/"),
            Some(1080)
        );
        assert_eq!(parse_proxy_port(""), None);
        assert_eq!(parse_proxy_port("invalid"), None);
    }

    #[test]
    fn clear_download_cache_preserves_verified_images_and_vm_disks() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        paths.ensure_dirs().unwrap();

        fs::write(paths.downloads_dir().join("ubuntu.qcow2.part"), b"123456").unwrap();
        fs::write(paths.downloads_dir().join("ubuntu.tmp"), b"1234").unwrap();
        fs::write(paths.downloads_dir().join("SHA256SUMS.checksum"), b"abc").unwrap();
        fs::write(paths.downloads_dir().join("keep.qcow2"), b"keep-me").unwrap();
        fs::write(paths.images_dir().join("partial.tmp"), b"tmp-bytes").unwrap();
        fs::write(paths.images_dir().join("debian13-base.qcow2"), b"verified").unwrap();
        fs::create_dir_all(paths.instance_vm_dir("default")).unwrap();
        fs::write(paths.instance_system_disk("default"), b"vm-disk").unwrap();

        let res = clear_download_cache(&paths).unwrap();
        assert_eq!(res.removed_files, 4);
        assert_eq!(res.freed_bytes, 6 + 4 + 3 + 9);
        assert!(paths.downloads_dir().join("keep.qcow2").is_file());
        assert!(paths.images_dir().join("debian13-base.qcow2").is_file());
        assert!(paths.instance_system_disk("default").is_file());
    }
}
