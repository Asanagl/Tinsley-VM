use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::arch::{
    AccelMode, CoreError, CoreResult, FwCfgPayload, GUEST_AGENT_PORT, PortForwardRule, ResetMode,
    SLIRP_DNS_IP, SLIRP_GUEST_IP, SLIRP_HOST_GATEWAY_IP, SLIRP_SUBNET_CIDR,
};
use crate::config::atomic_write_json;
use crate::paths::AppPaths;

/// Direct kernel boot assets and kernel command line for bypassing BIOS/GRUB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectBoot {
    pub kernel: PathBuf,
    pub initrd: PathBuf,
    pub append: String,
}

/// Secondary NIC attached to the in-process localhost UDP L2 virtual switch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QemuLanNic {
    pub hub_port: u16,
    pub local_port: u16,
    pub mac_address: String,
}

/// Strongly-typed QEMU x86_64 launch specification matching `plan.md` Section 7.1.
#[derive(Debug, Clone)]
pub struct QemuLaunchSpec {
    pub accel: AccelMode,
    pub vcpus: u32,
    pub memory_mb: u32,
    pub system_disk: PathBuf,
    pub home_disk: PathBuf,
    pub fw_cfg_path: PathBuf,
    pub serial_log: PathBuf,
    pub pid_file: PathBuf,
    pub qmp_port: u16,
    pub agent_port: u16,
    pub agent_channel_port: u16,
    pub initial_forwards: Vec<PortForwardRule>,
    pub mac_address: String,
    pub direct_boot: Option<DirectBoot>,
    pub subnet_cidr: String,
    pub gateway_ip: String,
    pub dns_ip: String,
    pub guest_ip: String,
    pub restrict_outbound: bool,
    pub lan_nic: Option<QemuLanNic>,
}

impl QemuLaunchSpec {
    pub const DEFAULT_MAC: &'static str = "52:54:00:12:34:56";
}

/// Escape commas as `,,` for QEMU key=value CLI options (`-drive`, `-fw_cfg`).
fn escape_qemu_opt_value(path: &Path) -> String {
    path.display().to_string().replace(',', ",,")
}

/// Apply `CREATE_NO_WINDOW` on Windows to prevent console window flashes in GUI builds.
fn configure_no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn select_linux_qemu_cpu_model(accel: AccelMode, kvm_available: bool) -> &'static str {
    if kvm_available && matches!(accel, AccelMode::Whpx | AccelMode::Auto) {
        "host"
    } else {
        "max"
    }
}

fn select_qemu_cpu_model(accel: AccelMode) -> &'static str {
    #[cfg(target_os = "linux")]
    {
        let kvm_available = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm")
            .is_ok();
        select_linux_qemu_cpu_model(accel, kvm_available)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = accel;
        "max"
    }
}

fn select_qemu_vga_model() -> &'static str {
    #[cfg(target_os = "linux")]
    {
        "std"
    }
    #[cfg(not(target_os = "linux"))]
    {
        "none"
    }
}

/// Build the deterministic QEMU CLI argument vector strictly matching `plan.md` §7.1.
pub fn build_qemu_args(spec: &QemuLaunchSpec) -> Vec<String> {
    let mut args = vec![
        "-name".to_string(),
        "tinsley-vm".to_string(),
        "-machine".to_string(),
        "q35".to_string(),
    ];

    match spec.accel {
        AccelMode::Whpx | AccelMode::Auto => {
            #[cfg(windows)]
            {
                args.push("-accel".to_string());
                args.push("whpx,kernel-irqchip=off".to_string());
                args.push("-accel".to_string());
                args.push("tcg".to_string());
            }
            #[cfg(target_os = "linux")]
            {
                args.push("-accel".to_string());
                args.push("kvm".to_string());
                args.push("-accel".to_string());
                args.push("tcg".to_string());
            }
            #[cfg(not(any(windows, target_os = "linux")))]
            {
                args.push("-accel".to_string());
                args.push("tcg".to_string());
            }
        }
        AccelMode::Tcg => {
            args.push("-accel".to_string());
            args.push("tcg".to_string());
        }
    }

    args.extend([
        "-cpu".to_string(),
        select_qemu_cpu_model(spec.accel).to_string(),
        "-smp".to_string(),
        spec.vcpus.to_string(),
        "-m".to_string(),
        spec.memory_mb.to_string(),
        "-vga".to_string(),
        select_qemu_vga_model().to_string(),
        "-display".to_string(),
        "none".to_string(),
        "-boot".to_string(),
        "menu=off,strict=on".to_string(),
        "-device".to_string(),
        "virtio-rng-pci".to_string(),
        "-device".to_string(),
        "virtio-balloon-pci,id=balloon0,free-page-reporting=on,deflate-on-oom=on".to_string(),
        "-chardev".to_string(),
        format!(
            "socket,id=agent0,host=127.0.0.1,port={},server=on,wait=off",
            spec.agent_channel_port
        ),
        "-device".to_string(),
        "virtio-serial-pci,id=vser0".to_string(),
        "-device".to_string(),
        "virtserialport,chardev=agent0,name=org.tinsley.agent".to_string(),
        "-drive".to_string(),
        format!(
            "if=virtio,file={},format=qcow2,discard=unmap",
            escape_qemu_opt_value(&spec.system_disk)
        ),
        "-drive".to_string(),
        format!(
            "if=virtio,file={},format=qcow2,discard=unmap",
            escape_qemu_opt_value(&spec.home_disk)
        ),
    ]);

    let subnet = if spec.subnet_cidr.trim().is_empty() {
        SLIRP_SUBNET_CIDR
    } else {
        spec.subnet_cidr.trim()
    };
    let gw = if spec.gateway_ip.trim().is_empty() {
        SLIRP_HOST_GATEWAY_IP
    } else {
        spec.gateway_ip.trim()
    };
    let dns = if spec.dns_ip.trim().is_empty() {
        SLIRP_DNS_IP
    } else {
        spec.dns_ip.trim()
    };
    let guest_ip = if spec.guest_ip.trim().is_empty() {
        SLIRP_GUEST_IP
    } else {
        spec.guest_ip.trim()
    };
    let use_explicit_guest_ip = guest_ip != SLIRP_GUEST_IP;
    let restrict_part = if spec.restrict_outbound {
        ",restrict=on"
    } else {
        ""
    };
    let agent_fwd_target = if use_explicit_guest_ip { guest_ip } else { "" };
    let mut netdev = format!(
        "user,id=net0{restrict_part},net={subnet},host={gw},dns={dns},dhcpstart={guest_ip},hostfwd=tcp:127.0.0.1:{}-{agent_fwd_target}:{GUEST_AGENT_PORT}",
        spec.agent_port
    );
    for rule in &spec.initial_forwards {
        if rule.enabled {
            netdev.push(',');
            netdev.push_str(&rule.to_qemu_hostfwd_arg_for(agent_fwd_target));
        }
    }

    let mac = if spec.mac_address.is_empty() {
        QemuLaunchSpec::DEFAULT_MAC
    } else {
        spec.mac_address.as_str()
    };

    args.extend([
        "-netdev".to_string(),
        netdev,
        "-device".to_string(),
        format!("virtio-net-pci,netdev=net0,mac={mac}"),
    ]);

    if let Some(ref lan) = spec.lan_nic {
        args.extend([
            "-netdev".to_string(),
            format!(
                "socket,id=net1,udp=127.0.0.1:{},localaddr=127.0.0.1:{}",
                lan.hub_port, lan.local_port
            ),
            "-device".to_string(),
            format!("virtio-net-pci,netdev=net1,mac={}", lan.mac_address),
        ]);
    }

    args.extend([
        "-fw_cfg".to_string(),
        format!(
            "name=opt/tinsley/runtime,file={}",
            escape_qemu_opt_value(&spec.fw_cfg_path)
        ),
        "-qmp".to_string(),
        format!("tcp:127.0.0.1:{},server=on,wait=off", spec.qmp_port),
        "-serial".to_string(),
        format!("file:{}", spec.serial_log.display()),
        "-pidfile".to_string(),
        spec.pid_file.display().to_string(),
    ]);

    if let Some(ref db) = spec.direct_boot {
        args.extend([
            "-kernel".to_string(),
            db.kernel.display().to_string(),
            "-initrd".to_string(),
            db.initrd.display().to_string(),
            "-append".to_string(),
            db.append.clone(),
        ]);
    }

    args
}

/// Parameters for booting QEMU in first-boot NoCloud provisioning mode.
pub struct NoCloudBootConfig<'a> {
    pub accel: AccelMode,
    pub vcpus: u32,
    pub memory_mb: u32,
    pub system_disk: &'a Path,
    pub home_disk: &'a Path,
    pub serial_log: &'a Path,
    pub pid_file: &'a Path,
    pub seed_port: u16,
    pub seed_token: &'a str,
}

/// Build QEMU arguments for first-boot NoCloud cloud-init provisioning (no `-fw_cfg`).
pub fn build_nocloud_qemu_args(cfg: &NoCloudBootConfig<'_>) -> Vec<String> {
    let mut args = vec![
        "-name".to_string(),
        "tinsley-provision".to_string(),
        "-machine".to_string(),
        "q35".to_string(),
    ];

    match cfg.accel {
        AccelMode::Whpx | AccelMode::Auto => {
            #[cfg(windows)]
            {
                args.push("-accel".to_string());
                args.push("whpx,kernel-irqchip=off".to_string());
                args.push("-accel".to_string());
                args.push("tcg".to_string());
            }
            #[cfg(target_os = "linux")]
            {
                args.push("-accel".to_string());
                args.push("kvm".to_string());
                args.push("-accel".to_string());
                args.push("tcg".to_string());
            }
            #[cfg(not(any(windows, target_os = "linux")))]
            {
                args.push("-accel".to_string());
                args.push("tcg".to_string());
            }
        }
        AccelMode::Tcg => {
            args.push("-accel".to_string());
            args.push("tcg".to_string());
        }
    }

    let token_seg = cfg.seed_token.trim_matches('/');
    let seed_url = if token_seg.is_empty() {
        format!("http://{SLIRP_HOST_GATEWAY_IP}:{}/", cfg.seed_port)
    } else {
        format!(
            "http://{SLIRP_HOST_GATEWAY_IP}:{}/{token_seg}/",
            cfg.seed_port
        )
    };

    args.extend([
        "-cpu".to_string(),
        select_qemu_cpu_model(cfg.accel).to_string(),
        "-smp".to_string(),
        cfg.vcpus.to_string(),
        "-m".to_string(),
        cfg.memory_mb.to_string(),
        "-vga".to_string(),
        select_qemu_vga_model().to_string(),
        "-display".to_string(),
        "none".to_string(),
        "-boot".to_string(),
        "menu=off,strict=on".to_string(),
        "-device".to_string(),
        "virtio-rng-pci".to_string(),
        "-drive".to_string(),
        format!(
            "if=virtio,file={},format=qcow2,discard=unmap,cache=unsafe",
            escape_qemu_opt_value(cfg.system_disk)
        ),
        "-drive".to_string(),
        format!(
            "if=virtio,file={},format=qcow2,discard=unmap,cache=unsafe",
            escape_qemu_opt_value(cfg.home_disk)
        ),
        "-netdev".to_string(),
        format!(
            "user,id=net0,net={SLIRP_SUBNET_CIDR},host={SLIRP_HOST_GATEWAY_IP},dns={SLIRP_DNS_IP},dhcpstart={SLIRP_GUEST_IP}"
        ),
        "-device".to_string(),
        format!("virtio-net-pci,netdev=net0,mac={}", QemuLaunchSpec::DEFAULT_MAC),
        "-smbios".to_string(),
        format!("type=1,serial=ds=nocloud-net;s={seed_url}"),
        "-no-reboot".to_string(),
        "-serial".to_string(),
        format!("file:{}", cfg.serial_log.display()),
        "-pidfile".to_string(),
        cfg.pid_file.display().to_string(),
    ]);

    args
}

/// Write `vm/fw_cfg.json` for read-only guest injection (`plan.md` §7.1).
pub fn write_fw_cfg(paths: &AppPaths, payload: &FwCfgPayload) -> CoreResult<PathBuf> {
    paths.ensure_dirs()?;
    let target = paths.fw_cfg_file();
    atomic_write_json(&target, payload)?;
    crate::secrets::restrict_file_to_current_user(&target);
    Ok(target)
}

/// Create `vm/system.qcow2` as a sparse qcow2 overlay backed by `backing_image` (default 32G).
///
/// Uses a temporary sibling file so an existing disk is not destroyed if `qemu-img` fails.
pub fn create_system_overlay(
    qemu_img: &Path,
    backing_image: &Path,
    system_disk: &Path,
    size_gb: u32,
) -> CoreResult<()> {
    if !backing_image.is_file() {
        return Err(CoreError::DiskImageError(format!(
            "backing image does not exist: {}",
            backing_image.display()
        )));
    }
    let system_parent = system_disk.parent().ok_or_else(|| {
        CoreError::DiskImageError(format!(
            "invalid system disk path: {}",
            system_disk.display()
        ))
    })?;
    fs::create_dir_all(system_parent)?;

    let backing_arg = relative_sibling_images_backing(backing_image, system_parent)
        .unwrap_or_else(|| backing_image.to_path_buf());
    let file_name = system_disk
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("system.qcow2");
    let tmp_disk = system_parent.join(format!(".{file_name}.{}.tmp", std::process::id()));
    let _ = fs::remove_file(&tmp_disk);

    let mut cmd = Command::new(qemu_img);
    configure_no_window(&mut cmd);
    cmd.current_dir(system_parent)
        .args(["create", "-f", "qcow2", "-F", "qcow2", "-b"])
        .arg(&backing_arg)
        .arg(&tmp_disk)
        .arg(format!("{size_gb}G"));
    let output = cmd.output()?;

    if !output.status.success() {
        let _ = fs::remove_file(&tmp_disk);
        return Err(CoreError::DiskImageError(format!(
            "qemu-img create system.qcow2 failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    if let Err(err) = replace_qcow2_atomic(&tmp_disk, system_disk) {
        let _ = fs::remove_file(&tmp_disk);
        return Err(err.into());
    }
    Ok(())
}

/// Query `qemu-img info --output=json` for a qcow2 overlay's existing `backing-filename`.
pub fn inspect_qcow2_backing_filename(qemu_img: &Path, disk: &Path) -> Option<String> {
    if !disk.is_file() {
        return None;
    }
    let mut cmd = Command::new(qemu_img);
    configure_no_window(&mut cmd);
    let out = cmd
        .args(["info", "--output=json"])
        .arg(disk)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    v.get("backing-filename")
        .and_then(|b| b.as_str())
        .map(|s| s.to_string())
}

/// Unsafe-rebase `system.qcow2` to a relative `../images/<backing_filename>` or
/// `../../images/<backing_filename>` backing reference using an explicit `is_nested` depth flag.
pub fn rebase_system_overlay_relative(
    qemu_img: &Path,
    system_disk: &Path,
    backing_filename: &str,
    is_nested: bool,
) -> CoreResult<()> {
    if !system_disk.is_file() {
        return Ok(());
    }
    let system_parent = system_disk.parent().ok_or_else(|| {
        CoreError::DiskImageError(format!(
            "invalid system disk path: {}",
            system_disk.display()
        ))
    })?;
    let rel_backing = if is_nested {
        format!("../../images/{backing_filename}")
    } else {
        format!("../images/{backing_filename}")
    };
    let mut cmd = Command::new(qemu_img);
    configure_no_window(&mut cmd);
    cmd.current_dir(system_parent)
        .args(["rebase", "-u", "-b", &rel_backing, "-F", "qcow2"])
        .arg(system_disk);
    let output = cmd.output()?;
    if !output.status.success() {
        return Err(CoreError::DiskImageError(format!(
            "qemu-img rebase failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

/// Same-directory sibling relative rebase (for `system.qcow2` backed by `provisioned-base.qcow2`).
pub fn create_local_qcow2_overlay(
    qemu_img: &Path,
    backing_filename: &str,
    target_disk: &Path,
    size_gb: u32,
) -> CoreResult<()> {
    let parent = target_disk.parent().ok_or_else(|| {
        CoreError::DiskImageError(format!("invalid disk path: {}", target_disk.display()))
    })?;
    fs::create_dir_all(parent)?;
    let tmp_disk = parent.join(format!(
        ".{}.{}.tmp",
        target_disk
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("overlay"),
        std::process::id()
    ));
    let _ = fs::remove_file(&tmp_disk);
    let mut cmd = Command::new(qemu_img);
    configure_no_window(&mut cmd);
    cmd.current_dir(parent)
        .args([
            "create",
            "-f",
            "qcow2",
            "-F",
            "qcow2",
            "-b",
            backing_filename,
        ])
        .arg(&tmp_disk)
        .arg(format!("{size_gb}G"));
    let output = cmd.output()?;
    if !output.status.success() {
        let _ = fs::remove_file(&tmp_disk);
        return Err(CoreError::DiskImageError(format!(
            "qemu-img create overlay failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    if let Err(err) = replace_qcow2_atomic(&tmp_disk, target_disk) {
        let _ = fs::remove_file(&tmp_disk);
        return Err(err.into());
    }
    Ok(())
}

#[cfg(windows)]
fn replace_qcow2_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MoveFileExW};
    let s: Vec<u16> = src
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let d: Vec<u16> = dst
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let ok = unsafe { MoveFileExW(s.as_ptr(), d.as_ptr(), MOVEFILE_REPLACE_EXISTING) };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn replace_qcow2_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::rename(src, dst)
}

fn relative_sibling_images_backing(backing_image: &Path, system_parent: &Path) -> Option<PathBuf> {
    let backing_parent = fs::canonicalize(backing_image.parent()?).ok()?;
    let fname = backing_image.file_name()?.to_str()?;

    // Level 1: <storage_root>/vm/system.qcow2 -> ../images/<fname>
    if let Some(storage_root) = system_parent.parent()
        && let Ok(expected_images_dir) = fs::canonicalize(storage_root.join("images"))
        && backing_parent == expected_images_dir
    {
        return Some(PathBuf::from(format!("../images/{fname}")));
    }

    // Level 2: <storage_root>/vm/<instance_id>/system.qcow2 -> ../../images/<fname>
    if let Some(vm_dir) = system_parent.parent()
        && let Some(storage_root) = vm_dir.parent()
        && let Ok(expected_images_dir) = fs::canonicalize(storage_root.join("images"))
        && backing_parent == expected_images_dir
    {
        return Some(PathBuf::from(format!("../../images/{fname}")));
    }

    None
}

/// Create standalone sparse `vm/home.qcow2` (default 32G) if it does not already exist.
pub fn create_home_disk(
    qemu_img: &Path,
    home_disk: &Path,
    size_gb: u32,
    force_recreate: bool,
) -> CoreResult<()> {
    if home_disk.is_file() && !force_recreate {
        return Ok(());
    }
    let parent = home_disk.parent().ok_or_else(|| {
        CoreError::DiskImageError(format!("invalid home disk path: {}", home_disk.display()))
    })?;
    fs::create_dir_all(parent)?;
    let tmp_disk = parent.join(format!(".home.qcow2.{}.tmp", std::process::id()));
    let _ = fs::remove_file(&tmp_disk);

    let mut cmd = Command::new(qemu_img);
    configure_no_window(&mut cmd);
    cmd.args(["create", "-f", "qcow2"])
        .arg(&tmp_disk)
        .arg(format!("{size_gb}G"));
    let output = cmd.output()?;

    if !output.status.success() {
        let _ = fs::remove_file(&tmp_disk);
        return Err(CoreError::DiskImageError(format!(
            "qemu-img create home.qcow2 failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    if let Err(err) = replace_qcow2_atomic(&tmp_disk, home_disk) {
        let _ = fs::remove_file(&tmp_disk);
        return Err(err.into());
    }
    Ok(())
}

/// Run `qemu-img check -r leaks <disk>` to repair dirty images after an unclean shutdown.
pub fn check_disk_image(qemu_img: &Path, disk: &Path) -> CoreResult<String> {
    if !disk.is_file() {
        return Ok(String::new());
    }
    let mut cmd = Command::new(qemu_img);
    configure_no_window(&mut cmd);
    cmd.args(["check", "-r", "leaks"]).arg(disk);
    let output = cmd.output()?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    // qemu-img check exit codes: 0 = clean, 3 = leaks repaired.
    match output.status.code() {
        Some(0) | Some(3) => Ok(stdout),
        code => Err(CoreError::DiskImageError(format!(
            "qemu-img check failed (exit {code:?}) for {}: {stderr} {stdout}",
            disk.display()
        ))),
    }
}

/// Execute dual-granularity reset or seamless Base -> Desktop upgrade (`docs/architecture-contracts.md` §5.2).
///
/// - `ResetMode::SystemOnly`: recreates `system.qcow2` only; NEVER touches `home.qcow2`.
/// - `ResetMode::Factory`: recreates both `system.qcow2` and `home.qcow2`.
/// - `ResetMode::UpgradeDesktop`: recreates `system.qcow2` pointing to `backing_image` (desktop layer); NEVER touches `home.qcow2`.
pub fn reset_disks(
    paths: &AppPaths,
    qemu_img: &Path,
    backing_image: &Path,
    system_disk_gb: u32,
    home_disk_gb: u32,
    mode: ResetMode,
) -> CoreResult<()> {
    paths.ensure_dirs()?;
    match mode {
        ResetMode::SystemOnly | ResetMode::UpgradeDesktop => {
            create_system_overlay(
                qemu_img,
                backing_image,
                &paths.system_disk(),
                system_disk_gb,
            )?;
            // Ensure home.qcow2 exists if missing, but NEVER overwrite an existing home.qcow2!
            create_home_disk(qemu_img, &paths.home_disk(), home_disk_gb, false)?;
        }
        ResetMode::Factory => {
            create_system_overlay(
                qemu_img,
                backing_image,
                &paths.system_disk(),
                system_disk_gb,
            )?;
            create_home_disk(qemu_img, &paths.home_disk(), home_disk_gb, true)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch::{DesktopMode, Protocol};

    #[test]
    fn qemu_args_match_plan_section_7_1_deterministically() {
        let spec = QemuLaunchSpec {
            accel: AccelMode::Whpx,
            vcpus: 4,
            memory_mb: 3072,
            system_disk: PathBuf::from(r"C:\data\vm\system.qcow2"),
            home_disk: PathBuf::from(r"C:\data\vm\home.qcow2"),
            fw_cfg_path: PathBuf::from(r"C:\data\vm\fw_cfg.json"),
            serial_log: PathBuf::from(r"C:\data\vm\serial.log"),
            pid_file: PathBuf::from(r"C:\data\vm\qemu.pid"),
            qmp_port: 54120,
            agent_port: 54121,
            agent_channel_port: 54123,
            initial_forwards: vec![PortForwardRule {
                id: "pf-ssh".into(),
                name: "SSH".into(),
                protocol: Protocol::Tcp,
                bind_addr: "127.0.0.1".into(),
                host_port: 54122,
                guest_port: 22,
                auto_detected: false,
                enabled: true,
            }],
            mac_address: QemuLaunchSpec::DEFAULT_MAC.to_string(),
            direct_boot: None,
            subnet_cidr: String::new(),
            gateway_ip: String::new(),
            dns_ip: String::new(),
            guest_ip: String::new(),
            restrict_outbound: false,
            lan_nic: None,
        };

        let args = build_qemu_args(&spec);
        assert_eq!(
            args,
            vec![
                "-name",
                "tinsley-vm",
                "-machine",
                "q35",
                "-accel",
                "whpx,kernel-irqchip=off",
                "-accel",
                "tcg",
                "-cpu",
                "max",
                "-smp",
                "4",
                "-m",
                "3072",
                "-vga",
                "none",
                "-display",
                "none",
                "-boot",
                "menu=off,strict=on",
                "-device",
                "virtio-rng-pci",
                "-device",
                "virtio-balloon-pci,id=balloon0,free-page-reporting=on,deflate-on-oom=on",
                "-chardev",
                "socket,id=agent0,host=127.0.0.1,port=54123,server=on,wait=off",
                "-device",
                "virtio-serial-pci,id=vser0",
                "-device",
                "virtserialport,chardev=agent0,name=org.tinsley.agent",
                "-drive",
                r"if=virtio,file=C:\data\vm\system.qcow2,format=qcow2,discard=unmap",
                "-drive",
                r"if=virtio,file=C:\data\vm\home.qcow2,format=qcow2,discard=unmap",
                "-netdev",
                "user,id=net0,net=10.0.2.0/24,host=10.0.2.2,dns=10.0.2.3,dhcpstart=10.0.2.15,hostfwd=tcp:127.0.0.1:54121-:7700,hostfwd=tcp:127.0.0.1:54122-:22",
                "-device",
                "virtio-net-pci,netdev=net0,mac=52:54:00:12:34:56",
                "-fw_cfg",
                r"name=opt/tinsley/runtime,file=C:\data\vm\fw_cfg.json",
                "-qmp",
                "tcp:127.0.0.1:54120,server=on,wait=off",
                "-serial",
                r"file:C:\data\vm\serial.log",
                "-pidfile",
                r"C:\data\vm\qemu.pid",
            ]
        );
    }

    #[test]
    fn qemu_args_direct_boot_appends_kernel_initrd_and_cmdline() {
        let spec = QemuLaunchSpec {
            accel: AccelMode::Whpx,
            vcpus: 4,
            memory_mb: 3072,
            system_disk: PathBuf::from(r"C:\data\vm\system.qcow2"),
            home_disk: PathBuf::from(r"C:\data\vm\home.qcow2"),
            fw_cfg_path: PathBuf::from(r"C:\data\vm\fw_cfg.json"),
            serial_log: PathBuf::from(r"C:\data\vm\serial.log"),
            pid_file: PathBuf::from(r"C:\data\vm\qemu.pid"),
            qmp_port: 54120,
            agent_port: 54121,
            agent_channel_port: 54123,
            initial_forwards: vec![],
            mac_address: QemuLaunchSpec::DEFAULT_MAC.to_string(),
            direct_boot: Some(DirectBoot {
                kernel: PathBuf::from(r"C:\data\vm\boot\vmlinuz"),
                initrd: PathBuf::from(r"C:\data\vm\boot\initrd.img"),
                append: "root=PARTUUID=fa6159d0 ro console=ttyS0,115200 quiet".to_string(),
            }),
            subnet_cidr: String::new(),
            gateway_ip: String::new(),
            dns_ip: String::new(),
            guest_ip: String::new(),
            restrict_outbound: false,
            lan_nic: None,
        };

        let args = build_qemu_args(&spec);
        let tail = &args[args.len() - 6..];
        assert_eq!(
            tail,
            &[
                "-kernel",
                r"C:\data\vm\boot\vmlinuz",
                "-initrd",
                r"C:\data\vm\boot\initrd.img",
                "-append",
                "root=PARTUUID=fa6159d0 ro console=ttyS0,115200 quiet",
            ]
        );
        assert!(args.iter().any(
            |a| a == "virtio-balloon-pci,id=balloon0,free-page-reporting=on,deflate-on-oom=on"
        ));
        assert!(
            args.iter()
                .any(|a| a == "socket,id=agent0,host=127.0.0.1,port=54123,server=on,wait=off")
        );
    }

    #[test]
    fn qemu_args_tcg_mode_omits_whpx() {
        let spec = QemuLaunchSpec {
            accel: AccelMode::Tcg,
            vcpus: 2,
            memory_mb: 1536,
            system_disk: PathBuf::from("system.qcow2"),
            home_disk: PathBuf::from("home.qcow2"),
            fw_cfg_path: PathBuf::from("fw_cfg.json"),
            serial_log: PathBuf::from("serial.log"),
            pid_file: PathBuf::from("qemu.pid"),
            qmp_port: 50000,
            agent_port: 50001,
            agent_channel_port: 50002,
            initial_forwards: vec![],
            mac_address: QemuLaunchSpec::DEFAULT_MAC.to_string(),
            direct_boot: None,
            subnet_cidr: String::new(),
            gateway_ip: String::new(),
            dns_ip: String::new(),
            guest_ip: String::new(),
            restrict_outbound: false,
            lan_nic: None,
        };
        let args = build_qemu_args(&spec);
        assert!(!args.iter().any(|a| a.contains("whpx")));
        assert!(args.iter().any(|a| a == "tcg"));
        assert!(args.iter().any(
            |a| a == "virtio-balloon-pci,id=balloon0,free-page-reporting=on,deflate-on-oom=on"
        ));
        assert!(
            args.iter()
                .any(|a| a == "virtserialport,chardev=agent0,name=org.tinsley.agent")
        );
    }

    #[test]
    fn qemu_args_escapes_commas_in_paths() {
        let spec = QemuLaunchSpec {
            accel: AccelMode::Tcg,
            vcpus: 2,
            memory_mb: 1536,
            system_disk: PathBuf::from(r"C:\Users\A,B\vm\system.qcow2"),
            home_disk: PathBuf::from(r"C:\Users\A,B\vm\home.qcow2"),
            fw_cfg_path: PathBuf::from(r"C:\Users\A,B\vm\fw_cfg.json"),
            serial_log: PathBuf::from("serial.log"),
            pid_file: PathBuf::from("qemu.pid"),
            qmp_port: 50000,
            agent_port: 50001,
            agent_channel_port: 50002,
            initial_forwards: vec![],
            mac_address: QemuLaunchSpec::DEFAULT_MAC.to_string(),
            direct_boot: None,
            subnet_cidr: String::new(),
            gateway_ip: String::new(),
            dns_ip: String::new(),
            guest_ip: String::new(),
            restrict_outbound: false,
            lan_nic: None,
        };
        let args = build_qemu_args(&spec);
        assert!(args.iter().any(
            |a| a == r"if=virtio,file=C:\Users\A,,B\vm\system.qcow2,format=qcow2,discard=unmap"
        ));
        assert!(
            args.iter()
                .any(|a| a == r"name=opt/tinsley/runtime,file=C:\Users\A,,B\vm\fw_cfg.json")
        );
    }

    #[test]
    fn fw_cfg_writer_persists_valid_json() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        let payload = FwCfgPayload {
            schema_version: 1,
            agent_token: "test-token".into(),
            ssh_public_keys: vec!["ssh-ed25519 AAAA tinsley-host".into()],
            hostname: "tinsley".into(),
            desktop_mode: DesktopMode::None,
            host_proxy_port: Some(7890),
            auto_apt_mirror: true,
            vnc_password: None,
            rdp_password: None,
            guest_username: "tinsley".into(),
            root_password: None,
            distro: crate::arch::DistroId::Debian13,
            network: None,
        };
        let written = write_fw_cfg(&paths, &payload).unwrap();
        let parsed: FwCfgPayload =
            serde_json::from_str(&fs::read_to_string(written).unwrap()).unwrap();
        assert_eq!(parsed, payload);
    }

    #[test]
    fn qemu_args_supports_custom_subnet_sandbox_and_lan_nic() {
        let mut spec = QemuLaunchSpec {
            accel: AccelMode::Whpx,
            vcpus: 2,
            memory_mb: 1536,
            system_disk: PathBuf::from("system.qcow2"),
            home_disk: PathBuf::from("home.qcow2"),
            fw_cfg_path: PathBuf::from("fw_cfg.json"),
            serial_log: PathBuf::from("serial.log"),
            pid_file: PathBuf::from("qemu.pid"),
            qmp_port: 50000,
            agent_port: 50001,
            agent_channel_port: 50002,
            initial_forwards: vec![PortForwardRule {
                id: "pf-web".into(),
                name: "Web".into(),
                protocol: Protocol::Tcp,
                bind_addr: "127.0.0.1".into(),
                host_port: 8080,
                guest_port: 80,
                auto_detected: false,
                enabled: true,
            }],
            mac_address: "52:54:00:aa:bb:cc".into(),
            direct_boot: None,
            subnet_cidr: "192.168.50.0/24".into(),
            gateway_ip: "192.168.50.2".into(),
            dns_ip: "192.168.50.3".into(),
            guest_ip: "192.168.50.20".into(),
            restrict_outbound: false,
            lan_nic: None,
        };
        let nat_args = build_qemu_args(&spec);
        assert!(nat_args.iter().any(|a| {
            a == "user,id=net0,net=192.168.50.0/24,host=192.168.50.2,dns=192.168.50.3,dhcpstart=192.168.50.20,hostfwd=tcp:127.0.0.1:50001-192.168.50.20:7700,hostfwd=tcp:127.0.0.1:8080-192.168.50.20:80"
        }));

        spec.restrict_outbound = true;
        spec.lan_nic = Some(QemuLanNic {
            hub_port: 24000,
            local_port: 24001,
            mac_address: "52:54:01:de:ad:be".into(),
        });
        let lan_args = build_qemu_args(&spec);
        assert!(
            lan_args
                .iter()
                .any(|a| a.starts_with("user,id=net0,restrict=on,net=192.168.50.0/24"))
        );
        assert!(
            lan_args
                .iter()
                .any(|a| a == "socket,id=net1,udp=127.0.0.1:24000,localaddr=127.0.0.1:24001")
        );
        assert!(
            lan_args
                .iter()
                .any(|a| a == "virtio-net-pci,netdev=net1,mac=52:54:01:de:ad:be")
        );
    }

    #[test]
    fn linux_qemu_cpu_model_prefers_host_when_kvm_is_available() {
        assert_eq!(select_linux_qemu_cpu_model(AccelMode::Whpx, true), "host");
        assert_eq!(select_linux_qemu_cpu_model(AccelMode::Auto, true), "host");
        assert_eq!(select_linux_qemu_cpu_model(AccelMode::Whpx, false), "max");
        assert_eq!(select_linux_qemu_cpu_model(AccelMode::Tcg, true), "max");
    }
}
