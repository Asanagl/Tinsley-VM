use std::path::Path;
use std::process::Command;

use crate::arch::{
    AccelMode, CheckStatus, DISM_ENABLE_WHPX_CMD, DoctorCheck, DoctorReport, InstallDriveInfo,
    MIN_WINDOWS_BUILD,
};
use crate::paths::AppPaths;

const GIB: u64 = 1024 * 1024 * 1024;
const MIN_FREE_DISK_BYTES: u64 = 4 * GIB;
const RECOMMENDED_FREE_DISK_BYTES: u64 = 8 * GIB;

/// Execute all host preflight environment checks (`plan.md` §7.3 & `docs/architecture-contracts.md` §2.3).
pub fn run_doctor(paths: &AppPaths) -> DoctorReport {
    let mut checks = Vec::new();

    // 1. Windows version & architecture
    let (os_build, win_check) = check_windows_version();
    checks.push(win_check);

    // 2. Disk free space & host memory
    let (free_disk_bytes, disk_check) = check_disk_space(paths.storage_root());
    checks.push(disk_check);
    let total_memory_mb = query_total_memory_mb();

    // 3. WebView2 Runtime
    checks.push(check_webview2());

    // 4. WHPX hardware acceleration
    let (whpx_available, whpx_check) = check_whpx();
    checks.push(whpx_check);

    // 5. QEMU runtime & SAC / AV execution check
    checks.push(check_qemu_runtime(paths));

    // 6. Runtime drive check (warn when app binary runs off non-C drive)
    let install_drive = inspect_install_drive(paths);
    checks.push(check_install_drive(&install_drive));

    let passed = !checks
        .iter()
        .any(|c| c.blocking && c.status == CheckStatus::Fail);
    let recommended_accel = if whpx_available {
        AccelMode::Whpx
    } else {
        AccelMode::Tcg
    };

    DoctorReport {
        passed,
        whpx_available,
        recommended_accel,
        dism_command: DISM_ENABLE_WHPX_CMD.to_string(),
        os_build,
        free_disk_bytes,
        total_memory_mb,
        install_drive: Some(install_drive),
        checks,
    }
}

fn extract_drive_prefix(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let trimmed = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        format!("{}:", (bytes[0] as char).to_ascii_uppercase())
    } else {
        String::new()
    }
}

/// Inspect whether the current executable resides on the Windows system drive (normally `C:`).
pub fn inspect_install_drive(paths: &AppPaths) -> InstallDriveInfo {
    let exe_path =
        std::env::current_exe().unwrap_or_else(|_| std::env::current_dir().unwrap_or_default());
    let system_drive = std::env::var("SystemDrive")
        .ok()
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "C:".to_string());

    #[cfg(windows)]
    let (exe_drive, on_system_drive) = {
        let drive = extract_drive_prefix(&exe_path);
        let on_sys = if drive.is_empty() {
            true
        } else {
            drive.eq_ignore_ascii_case(&system_drive)
        };
        (drive, on_sys)
    };

    #[cfg(not(windows))]
    let (exe_drive, on_system_drive) = (extract_drive_prefix(&exe_path), true);

    let storage_drive = extract_drive_prefix(paths.storage_root());
    InstallDriveInfo {
        exe_path: exe_path.to_string_lossy().into_owned(),
        exe_drive,
        system_drive,
        on_system_drive,
        storage_drive,
    }
}

fn check_install_drive(info: &InstallDriveInfo) -> DoctorCheck {
    if info.on_system_drive {
        DoctorCheck {
            id: "install_drive".into(),
            name: "程序运行位置".into(),
            status: CheckStatus::Pass,
            message: if info.exe_drive.is_empty() {
                "运行目录正常".into()
            } else {
                format!("程序位于系统盘 {} ({})", info.exe_drive, info.exe_path)
            },
            remediation: None,
            blocking: false,
        }
    } else {
        DoctorCheck {
            id: "install_drive".into(),
            name: "程序运行位置".into(),
            status: CheckStatus::Warn,
            message: format!(
                "当前运行在非系统盘 {}（建议安装到 {}）",
                info.exe_drive, info.system_drive
            ),
            remediation: Some(format!(
                "建议将程序本体迁移或重新安装至 {}；大容量虚拟机镜像可在设置中迁移至其他盘",
                info.system_drive
            )),
            blocking: false,
        }
    }
}

fn check_windows_version() -> (u32, DoctorCheck) {
    #[cfg(windows)]
    {
        let build = read_windows_build_number().unwrap_or(0);
        let is_x64 = cfg!(target_arch = "x86_64");
        let os_label = if build >= 22000 {
            "Windows 11"
        } else {
            "Windows 10"
        };

        if !is_x64 {
            return (
                build,
                DoctorCheck {
                    id: "windows_version".into(),
                    name: "Windows 系统版本与架构".into(),
                    status: CheckStatus::Fail,
                    message: format!(
                        "不支持的 CPU 架构 ({})，需要 x86_64",
                        std::env::consts::ARCH
                    ),
                    remediation: Some(
                        "请在 x64 架构的 Windows 10 22H2+ 或 Windows 11 上运行".into(),
                    ),
                    blocking: true,
                },
            );
        }

        if build >= MIN_WINDOWS_BUILD {
            (
                build,
                DoctorCheck {
                    id: "windows_version".into(),
                    name: "Windows 系统版本与架构".into(),
                    status: CheckStatus::Pass,
                    message: format!("{os_label} x64 (Build {build})"),
                    remediation: None,
                    blocking: true,
                },
            )
        } else {
            (
                build,
                DoctorCheck {
                    id: "windows_version".into(),
                    name: "Windows 系统版本与架构".into(),
                    status: CheckStatus::Fail,
                    message: format!(
                        "当前系统版本过低 (Build {build})，最低要求 Windows 10 22H2 (Build {MIN_WINDOWS_BUILD})"
                    ),
                    remediation: Some(
                        "请通过 Windows Update 升级至 Windows 10 22H2 或 Windows 11".into(),
                    ),
                    blocking: true,
                },
            )
        }
    }

    #[cfg(not(windows))]
    {
        (
            0,
            DoctorCheck {
                id: "windows_version".into(),
                name: "Operating System".into(),
                status: CheckStatus::Warn,
                message: format!("Non-Windows host ({})", std::env::consts::OS),
                remediation: None,
                blocking: false,
            },
        )
    }
}

fn check_disk_space(storage_root: &Path) -> (u64, DoctorCheck) {
    let free = query_free_disk_bytes(storage_root).unwrap_or(0);
    let free_gib = free as f64 / GIB as f64;

    if free < MIN_FREE_DISK_BYTES {
        (
            free,
            DoctorCheck {
                id: "disk_space".into(),
                name: "可用磁盘空间".into(),
                status: CheckStatus::Fail,
                message: format!(
                    "目标磁盘可用空间不足 ({free_gib:.1} GiB)，仅终端模式至少需要 4 GiB"
                ),
                remediation: Some("请释放磁盘空间或在设置中将镜像存储目录迁移至 D/E 盘".into()),
                blocking: true,
            },
        )
    } else if free < RECOMMENDED_FREE_DISK_BYTES {
        (
            free,
            DoctorCheck {
                id: "disk_space".into(),
                name: "可用磁盘空间".into(),
                status: CheckStatus::Warn,
                message: format!(
                    "可用空间 {free_gib:.1} GiB（满足仅终端模式，图形桌面版建议 8 GiB 以上）"
                ),
                remediation: Some(
                    "如需使用图形桌面与抓包录制，建议迁移数据目录至更大空间分区".into(),
                ),
                blocking: false,
            },
        )
    } else {
        (
            free,
            DoctorCheck {
                id: "disk_space".into(),
                name: "可用磁盘空间".into(),
                status: CheckStatus::Pass,
                message: format!("可用空间 {free_gib:.1} GiB"),
                remediation: None,
                blocking: true,
            },
        )
    }
}

fn check_webview2() -> DoctorCheck {
    #[cfg(windows)]
    {
        if let Some(version) = detect_webview2_version() {
            return DoctorCheck {
                id: "webview2".into(),
                name: "Microsoft Edge WebView2 运行时".into(),
                status: CheckStatus::Pass,
                message: format!("已安装 WebView2 Runtime ({version})"),
                remediation: None,
                blocking: false,
            };
        }
        DoctorCheck {
            id: "webview2".into(),
            name: "Microsoft Edge WebView2 运行时".into(),
            status: CheckStatus::Warn,
            message: "未检测到 WebView2 Evergreen Runtime（桌面 UI 需要此组件，CLI 不受影响）"
                .into(),
            remediation: Some("请安装 Microsoft Edge WebView2 Evergreen Runtime".into()),
            blocking: false,
        }
    }

    #[cfg(not(windows))]
    {
        DoctorCheck {
            id: "webview2".into(),
            name: "WebView2 Runtime".into(),
            status: CheckStatus::Pass,
            message: "Not required on non-Windows host".into(),
            remediation: None,
            blocking: false,
        }
    }
}

fn check_whpx() -> (bool, DoctorCheck) {
    #[cfg(windows)]
    {
        if detect_whpx_available() {
            return (
                true,
                DoctorCheck {
                    id: "whpx".into(),
                    name: "WHPX 硬件虚拟化加速".into(),
                    status: CheckStatus::Pass,
                    message: "Windows Hypervisor Platform (WHPX) 已就绪".into(),
                    remediation: None,
                    blocking: false,
                },
            );
        }
        (
            false,
            DoctorCheck {
                id: "whpx".into(),
                name: "WHPX 硬件虚拟化加速".into(),
                status: CheckStatus::Warn,
                message: "未启用 Windows Hypervisor Platform，将自动降级为 TCG 软件模拟（推荐仅终端模式）".into(),
                remediation: Some(DISM_ENABLE_WHPX_CMD.to_string()),
                blocking: false,
            },
        )
    }

    #[cfg(target_os = "linux")]
    {
        let kvm_ok = Path::new("/dev/kvm").exists()
            && std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/kvm")
                .is_ok();
        if kvm_ok {
            return (
                true,
                DoctorCheck {
                    id: "whpx".into(),
                    name: "KVM Hardware Acceleration".into(),
                    status: CheckStatus::Pass,
                    message: "/dev/kvm is accessible".into(),
                    remediation: None,
                    blocking: false,
                },
            );
        }
        return (
            false,
            DoctorCheck {
                id: "whpx".into(),
                name: "KVM Hardware Acceleration".into(),
                status: CheckStatus::Warn,
                message: "/dev/kvm is unavailable; falling back to TCG".into(),
                remediation: None,
                blocking: false,
            },
        );
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    {
        (
            false,
            DoctorCheck {
                id: "whpx".into(),
                name: "WHPX Hardware Acceleration".into(),
                status: CheckStatus::Warn,
                message: "WHPX is Windows-only; falling back to TCG".into(),
                remediation: None,
                blocking: false,
            },
        )
    }
}

fn check_qemu_runtime(paths: &AppPaths) -> DoctorCheck {
    let Some(qemu_bin) = paths.qemu_system_binary() else {
        return DoctorCheck {
            id: "qemu_runtime".into(),
            name: "内置 QEMU 运行时与安全策略 (SAC/AV)".into(),
            status: CheckStatus::Fail,
            message:
                "未找到内置 qemu-system-x86_64.exe，请先运行 `cargo xtask fetch-runtime` 或重新安装"
                    .into(),
            remediation: Some("cargo xtask fetch-runtime".into()),
            blocking: true,
        };
    };

    let qemu_img = paths.qemu_img_binary();
    if qemu_img.as_ref().is_none_or(|p| !p.is_file()) {
        return DoctorCheck {
            id: "qemu_runtime".into(),
            name: "内置 QEMU 运行时与安全策略 (SAC/AV)".into(),
            status: CheckStatus::Fail,
            message: format!("缺少 qemu-img 工具（与 {} 同目录）", qemu_bin.display()),
            remediation: Some("请重新获取完整的 QEMU 运行时文件".into()),
            blocking: true,
        };
    }

    let mut cmd = Command::new(&qemu_bin);
    cmd.arg("--version");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    match cmd.output() {
        Ok(out) if out.status.success() => {
            let first_line = String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()
                .unwrap_or("QEMU ready")
                .trim()
                .to_string();
            DoctorCheck {
                id: "qemu_runtime".into(),
                name: "内置 QEMU 运行时与安全策略 (SAC/AV)".into(),
                status: CheckStatus::Pass,
                message: format!("{first_line} ({})", qemu_bin.display()),
                remediation: None,
                blocking: true,
            }
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            DoctorCheck {
                id: "qemu_runtime".into(),
                name: "内置 QEMU 运行时与安全策略 (SAC/AV)".into(),
                status: CheckStatus::Fail,
                message: format!("QEMU 试运行失败 ({:?}): {stderr}", out.status.code()),
                remediation: Some(
                    "请检查 Windows Defender / 智能应用控制 (SAC) 是否拦截了 QEMU 运行时 DLL"
                        .into(),
                ),
                blocking: true,
            }
        }
        Err(err) => {
            let os_code = err.raw_os_error();
            let detail = match os_code {
                Some(4551) => {
                    "被 Windows 11 智能应用控制 (SAC) 策略拦截 (OS Error 4551)".to_string()
                }
                Some(5) | Some(740) => {
                    format!("被系统权限或杀毒软件拦截 (OS Error {os_code:?}): {err}")
                }
                _ => format!("无法启动 {}: {err}", qemu_bin.display()),
            };
            DoctorCheck {
                id: "qemu_runtime".into(),
                name: "内置 QEMU 运行时与安全策略 (SAC/AV)".into(),
                status: CheckStatus::Fail,
                message: detail,
                remediation: Some(
                    "请将 Tinsley-VM 安装目录加入安全软件白名单，或检查 Windows 智能应用控制设置"
                        .into(),
                ),
                blocking: true,
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Windows-specific native probes
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn to_wide(s: &str) -> Vec<u16> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
fn read_registry_string(
    root: windows_sys::Win32::System::Registry::HKEY,
    subkey: &str,
    value_name: &str,
) -> Option<String> {
    use std::ptr;
    use windows_sys::Win32::System::Registry::{
        HKEY, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW, RegOpenKeyExW,
    };

    let subkey_w = to_wide(subkey);
    let value_w = to_wide(value_name);
    let mut hkey: HKEY = 0;
    let status = unsafe { RegOpenKeyExW(root, subkey_w.as_ptr(), 0, KEY_READ, &mut hkey) };
    if status != 0 {
        return None;
    }

    let mut size_bytes: u32 = 0;
    let status = unsafe {
        RegGetValueW(
            hkey,
            ptr::null(),
            value_w.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut size_bytes,
        )
    };
    if status != 0 || size_bytes < 2 {
        unsafe {
            RegCloseKey(hkey);
        }
        return None;
    }

    let mut buf = vec![0u16; (size_bytes as usize).div_ceil(2)];
    let mut buf_bytes = (buf.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            hkey,
            ptr::null(),
            value_w.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut buf_bytes,
        )
    };
    unsafe {
        RegCloseKey(hkey);
    }
    if status != 0 {
        return None;
    }

    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

#[cfg(windows)]
fn read_windows_build_number() -> Option<u32> {
    use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    read_registry_string(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "CurrentBuildNumber",
    )?
    .trim()
    .parse::<u32>()
    .ok()
}

#[cfg(windows)]
fn detect_webview2_version() -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    let paths = [
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        ),
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        ),
        (
            HKEY_CURRENT_USER,
            r"Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        ),
    ];
    for (root, key) in paths {
        if let Some(ver) = read_registry_string(root, key, "pv") {
            let trimmed = ver.trim();
            if !trimmed.is_empty() && trimmed != "0.0.0.0" {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

#[cfg(windows)]
fn detect_whpx_available() -> bool {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };

    type WhvGetCapabilityFn = unsafe extern "system" fn(
        capability_code: u32,
        capability_buffer: *mut c_void,
        capability_buffer_size_in_bytes: u32,
        written_size_in_bytes: *mut u32,
    ) -> i32;

    let dll_name = to_wide("WinHvPlatform.dll");
    let module = unsafe { LoadLibraryExW(dll_name.as_ptr(), 0, LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if module == 0 {
        return false;
    }

    let proc = unsafe { GetProcAddress(module, c"WHvGetCapability".as_ptr().cast::<u8>()) };
    let available = if let Some(func_ptr) = proc {
        let get_cap: WhvGetCapabilityFn = unsafe { std::mem::transmute(func_ptr) };
        // WHV_CAPABILITY is an 8-byte union; pass a full u64 buffer.
        let mut capability: u64 = 0;
        let mut written: u32 = 0;
        // WHvCapabilityCodeHypervisorPresent = 0x00000000
        let hr = unsafe {
            get_cap(
                0,
                std::ptr::addr_of_mut!(capability).cast::<c_void>(),
                std::mem::size_of::<u64>() as u32,
                &mut written,
            )
        };
        hr == 0 && (capability & 0xFFFF_FFFF) != 0
    } else {
        false
    };

    unsafe {
        FreeLibrary(module);
    }
    available
}

#[cfg(windows)]
fn query_free_disk_bytes(path: &Path) -> Option<u64> {
    use std::ptr;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let mut probe = path.to_path_buf();
    while !probe.exists() {
        if !probe.pop() {
            break;
        }
    }
    let dir_str = if probe.as_os_str().is_empty() {
        "C:\\".to_string()
    } else {
        probe.to_string_lossy().into_owned()
    };
    let wide = to_wide(&dir_str);
    let mut free_bytes_available: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_bytes_available,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    if ok != 0 {
        Some(free_bytes_available)
    } else {
        None
    }
}

#[cfg(not(windows))]
fn query_free_disk_bytes(_path: &Path) -> Option<u64> {
    Some(32 * GIB)
}

#[cfg(windows)]
fn query_total_memory_mb() -> u64 {
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let mut status: MEMORYSTATUSEX = unsafe { zeroed() };
    status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    if ok != 0 {
        status.ullTotalPhys / (1024 * 1024)
    } else {
        0
    }
}

#[cfg(not(windows))]
fn query_total_memory_mb() -> u64 {
    16384
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_returns_all_mandatory_check_ids() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        let report = run_doctor(&paths);
        let ids: Vec<&str> = report.checks.iter().map(|c| c.id.as_str()).collect();
        assert!(ids.contains(&"windows_version"));
        assert!(ids.contains(&"disk_space"));
        assert!(ids.contains(&"webview2"));
        assert!(ids.contains(&"whpx"));
        assert!(ids.contains(&"qemu_runtime"));
        assert!(ids.contains(&"install_drive"));
        assert_eq!(report.dism_command, DISM_ENABLE_WHPX_CMD);
        assert!(report.install_drive.is_some());
        assert_eq!(
            extract_drive_prefix(Path::new(r"D:\Apps\Tinsley-VM.exe")),
            "D:"
        );
        assert_eq!(
            extract_drive_prefix(Path::new(r"\\?\c:\Program Files\Tinsley-VM.exe")),
            "C:"
        );
    }
}
