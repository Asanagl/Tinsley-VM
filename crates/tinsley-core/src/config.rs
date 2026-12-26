use std::fs::{self, OpenOptions};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use rand::RngCore;

use crate::arch::{
    CoreError, CoreResult, DistroId, ImageTier, PortForwardRule, ToolkitId, VmConfig, VmInstance,
    VmNetworkConfig, normalize_and_validate_guest_username, validate_vm_network_config,
};
use crate::paths::AppPaths;

/// Ensure `config.instances` and `active_instance_id` are populated cleanly for both new installs
/// and legacy `v0.1.0`/`v0.1.1` configs.
pub fn normalize_config_instances(cfg: &mut VmConfig, paths: &AppPaths) {
    if cfg.instances.is_empty() {
        let legacy_disks_exist = paths.vm_dir().join("system.qcow2").is_file()
            || paths.vm_dir().join("home.qcow2").is_file();
        let default_toolkits = if cfg.tier == ImageTier::Desktop {
            vec![ToolkitId::NetCore, ToolkitId::PacketSec, ToolkitId::Desktop]
        } else {
            vec![ToolkitId::NetCore, ToolkitId::PacketSec]
        };
        if cfg.setup_completed || legacy_disks_exist {
            cfg.instances.push(VmInstance {
                id: "default".to_string(),
                name: DistroId::Debian13.display_name().to_string(),
                distro: DistroId::Debian13,
                tier: cfg.tier,
                toolkits: default_toolkits,
                custom_packages: vec![],
                vcpus: cfg.vcpus,
                memory_mb: cfg.memory_mb,
                provisioned: true,
                legacy_prebuilt: true,
                created_at: String::new(),
                guest_username: "tinsley".to_string(),
                network: VmNetworkConfig::default(),
            });
            cfg.active_instance_id = "default".to_string();
        }
    }
    if !cfg.instances.is_empty()
        && !cfg
            .instances
            .iter()
            .any(|inst| inst.id == cfg.active_instance_id)
    {
        cfg.active_instance_id = cfg.instances[0].id.clone();
    }
    if let Some(active) = cfg.active_instance().cloned() {
        cfg.tier = active.tier;
        cfg.vcpus = active.vcpus;
        cfg.memory_mb = active.memory_mb;
    }
}

/// Execute a closure while holding an exclusive cross-process file lock on `<data_dir>/.config.lock`.
///
/// Prevents concurrent CLI and GUI writers from clobbering `config.json` or racing on atomic rename.
pub fn with_config_lock<T>(paths: &AppPaths, f: impl FnOnce() -> CoreResult<T>) -> CoreResult<T> {
    fs::create_dir_all(paths.data_dir())?;
    let lock_path = paths.data_dir().join(".config.lock");
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)?;

    #[cfg(windows)]
    let _guard = acquire_windows_exclusive_lock(&file)?;

    f()
}

#[cfg(windows)]
struct WindowsFileLockGuard<'a>(&'a std::fs::File);

#[cfg(windows)]
impl Drop for WindowsFileLockGuard<'_> {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::UnlockFile;
        unsafe {
            let _ = UnlockFile(self.0.as_raw_handle() as _, 0, 0, u32::MAX, u32::MAX);
        }
    }
}

#[cfg(windows)]
fn acquire_windows_exclusive_lock(file: &std::fs::File) -> CoreResult<WindowsFileLockGuard<'_>> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
    use windows_sys::Win32::Storage::FileSystem::LockFile;
    let handle = file.as_raw_handle() as _;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let ok = unsafe { LockFile(handle, 0, 0, u32::MAX, u32::MAX) };
        if ok != 0 {
            return Ok(WindowsFileLockGuard(file));
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32)
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
            continue;
        }
        return Err(err.into());
    }
}

/// Atomically load, mutate, validate, and save `config.json` under the cross-process lock.
pub fn mutate_config<F>(paths: &AppPaths, f: F) -> CoreResult<VmConfig>
where
    F: FnOnce(&mut VmConfig) -> CoreResult<()>,
{
    with_config_lock(paths, || {
        let mut cfg = load_config_unlocked(paths)?;
        f(&mut cfg)?;
        normalize_config_instances(&mut cfg, paths);
        validate_config(&cfg)?;
        save_config_unlocked(paths, &cfg)?;
        Ok(cfg)
    })
}

fn load_config_unlocked(paths: &AppPaths) -> CoreResult<VmConfig> {
    let path = paths.config_file();
    if !path.exists() {
        let mut cfg = VmConfig::default();
        normalize_config_instances(&mut cfg, paths);
        return Ok(cfg);
    }
    let raw = fs::read_to_string(&path)?;
    let mut cfg: VmConfig = serde_json::from_str(&raw)
        .map_err(|e| CoreError::ConfigError(format!("failed to parse {}: {e}", path.display())))?;
    normalize_config_instances(&mut cfg, paths);
    Ok(cfg)
}

fn save_config_unlocked(paths: &AppPaths, config: &VmConfig) -> CoreResult<()> {
    paths.ensure_dirs()?;
    let target = paths.config_file();
    atomic_write_json(&target, config)
}

/// Load `config.json` if it exists, or return `VmConfig::default()`.
pub fn load_config(paths: &AppPaths) -> CoreResult<VmConfig> {
    with_config_lock(paths, || load_config_unlocked(paths))
}

/// Atomically persist `VmConfig` to `config.json`.
pub fn save_config(paths: &AppPaths, config: &VmConfig) -> CoreResult<()> {
    with_config_lock(paths, || save_config_unlocked(paths, config))
}

/// Validate a `VmConfig` before persisting or launching QEMU.
pub fn validate_config(config: &VmConfig) -> CoreResult<()> {
    if config.vcpus == 0 || config.vcpus > 64 {
        return Err(CoreError::ConfigError(format!(
            "vcpus must be between 1 and 64, got {}",
            config.vcpus
        )));
    }
    if config.memory_mb < 512 || config.memory_mb > 131_072 {
        return Err(CoreError::ConfigError(format!(
            "memory_mb must be between 512 and 131072, got {}",
            config.memory_mb
        )));
    }
    if config.system_disk_gb < 8 || config.home_disk_gb < 4 {
        return Err(CoreError::ConfigError(
            "system_disk_gb must be >= 8 and home_disk_gb must be >= 4".to_string(),
        ));
    }
    for inst in &config.instances {
        if inst.vcpus == 0 || inst.vcpus > 64 || inst.memory_mb < 512 || inst.memory_mb > 131_072 {
            return Err(CoreError::ConfigError(format!(
                "instance `{}` has out-of-range vcpus/memory_mb",
                inst.id
            )));
        }
        if !inst.guest_username.trim().is_empty() {
            normalize_and_validate_guest_username(&inst.guest_username)?;
        }
        validate_vm_network_config(&inst.network)?;
    }
    for rule in &config.port_forwards {
        validate_bind_addr(&rule.bind_addr)?;
        if rule.host_port == 0 || rule.guest_port == 0 {
            return Err(CoreError::ConfigError(format!(
                "port forward `{}` must use ports in 1..=65535",
                rule.id
            )));
        }
    }
    if config.skipped_update_version.len() > 64
        || config
            .skipped_update_version
            .chars()
            .any(|c| c.is_control())
    {
        return Err(CoreError::ConfigError(
            "skipped_update_version must be <= 64 chars with no control characters".to_string(),
        ));
    }
    Ok(())
}

/// Parse and validate a `PortForwardRule::bind_addr` strictly as an `Ipv4Addr`
/// to prevent QEMU `-netdev` / HMP option injection and SLIRP IPv6 framing errors.
pub fn validate_bind_addr(bind_addr: &str) -> CoreResult<Ipv4Addr> {
    let trimmed = bind_addr.trim();
    if trimmed.is_empty() {
        return Err(CoreError::ConfigError(
            "bind_addr must be a valid IPv4 address (e.g. 127.0.0.1 or 0.0.0.0)".to_string(),
        ));
    }
    Ipv4Addr::from_str(trimmed).map_err(|_| {
        CoreError::ConfigError(format!(
            "invalid bind_addr `{trimmed}`: must be a valid IPv4 address"
        ))
    })
}

/// Add or replace a `PortForwardRule` in `config.port_forwards`, enforcing strict IP validation
/// and the LAN-exposure safety guardrail (any non-loopback IP requires `confirm_lan_exposure == true`).
pub fn upsert_port_forward(
    config: &mut VmConfig,
    mut rule: PortForwardRule,
    confirm_lan_exposure: bool,
) -> CoreResult<()> {
    let ip = validate_bind_addr(&rule.bind_addr)?;
    rule.bind_addr = ip.to_string();

    if (!ip.is_loopback() || rule.is_lan_exposed()) && !confirm_lan_exposure {
        return Err(CoreError::LanExposureUnconfirmed {
            port: rule.host_port,
        });
    }
    if rule.host_port == 0 || rule.guest_port == 0 {
        return Err(CoreError::ConfigError(
            "host_port and guest_port must be in 1..=65535".to_string(),
        ));
    }
    config.port_forwards.retain(|r| {
        !(r.id == rule.id
            || (r.protocol == rule.protocol
                && r.bind_addr == rule.bind_addr
                && r.host_port == rule.host_port))
    });
    config.port_forwards.push(rule);
    Ok(())
}

/// Remove a `PortForwardRule` by ID, returning the removed rule if found.
pub fn remove_port_forward(config: &mut VmConfig, id: &str) -> Option<PortForwardRule> {
    if let Some(idx) = config.port_forwards.iter().position(|r| r.id == id) {
        Some(config.port_forwards.remove(idx))
    } else {
        None
    }
}

/// Resolve `AppPaths` using `config.storage_dir` if non-empty.
pub fn resolve_paths_with_config(base_paths: &AppPaths, config: &VmConfig) -> AppPaths {
    let custom = if config.storage_dir.trim().is_empty() {
        None
    } else {
        Some(PathBuf::from(config.storage_dir.trim()))
    };
    AppPaths::with_data_dir(base_paths.data_dir(), custom)
}

/// Write pretty JSON via a unique sibling temporary file and atomic replacement.
///
/// On Windows, uses `MoveFileExW(..., MOVEFILE_REPLACE_EXISTING)` so the target file is
/// never unlinked before replacement completes.
pub fn atomic_write_json<T: serde::Serialize>(target: &Path, value: &T) -> CoreResult<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let nonce = rand::rngs::OsRng.next_u64();
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("data.json");
    let tmp = target.with_file_name(format!(".{file_name}.{nonce:016x}.tmp"));

    let serialized = serde_json::to_string_pretty(value)?;
    fs::write(&tmp, serialized)?;

    let mut last_err = None;
    for attempt in 0..8 {
        match replace_file_atomic(&tmp, target) {
            Ok(()) => return Ok(()),
            Err(err) => {
                let raw = err.raw_os_error();
                if matches!(raw, Some(5 | 32)) && attempt < 7 {
                    last_err = Some(err);
                    std::thread::sleep(std::time::Duration::from_millis(12 * (attempt as u64 + 1)));
                    continue;
                }
                let _ = fs::remove_file(&tmp);
                return Err(err.into());
            }
        }
    }
    let _ = fs::remove_file(&tmp);
    Err(last_err
        .unwrap_or_else(|| std::io::Error::other("atomic replace retry exhausted"))
        .into())
}

#[cfg(windows)]
fn replace_file_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };

    let src_w: Vec<u16> = src
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dst_w: Vec<u16> = dst
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let ok = unsafe {
        MoveFileExW(
            src_w.as_ptr(),
            dst_w.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn replace_file_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::rename(src, dst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch::Protocol;

    #[test]
    fn config_roundtrip_and_lan_guard() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);

        let mut cfg = load_config(&paths).unwrap();
        assert_eq!(cfg.vcpus, 2);
        assert_eq!(cfg.memory_mb, 1536);

        // Empty or injected bind_addr must be rejected
        let bad_rule = PortForwardRule {
            id: "pf-bad".into(),
            name: "Bad".into(),
            protocol: Protocol::Tcp,
            bind_addr: "127.0.0.1,restrict=off".into(),
            host_port: 8080,
            guest_port: 80,
            auto_detected: false,
            enabled: true,
        };
        assert!(matches!(
            upsert_port_forward(&mut cfg, bad_rule, true),
            Err(CoreError::ConfigError(_))
        ));

        let empty_rule = PortForwardRule {
            id: "pf-empty".into(),
            name: "Empty".into(),
            protocol: Protocol::Tcp,
            bind_addr: "".into(),
            host_port: 8080,
            guest_port: 80,
            auto_detected: false,
            enabled: true,
        };
        assert!(matches!(
            upsert_port_forward(&mut cfg, empty_rule, false),
            Err(CoreError::ConfigError(_))
        ));

        // Non-loopback LAN IP must require confirmation
        let lan_ip_rule = PortForwardRule {
            id: "pf-lan-ip".into(),
            name: "LAN IP".into(),
            protocol: Protocol::Tcp,
            bind_addr: "192.168.1.50".into(),
            host_port: 8081,
            guest_port: 80,
            auto_detected: false,
            enabled: true,
        };
        assert!(matches!(
            upsert_port_forward(&mut cfg, lan_ip_rule, false),
            Err(CoreError::LanExposureUnconfirmed { port: 8081 })
        ));

        let lan_rule = PortForwardRule {
            id: "pf-lan".into(),
            name: "LAN Web".into(),
            protocol: Protocol::Tcp,
            bind_addr: "0.0.0.0".into(),
            host_port: 8080,
            guest_port: 80,
            auto_detected: false,
            enabled: true,
        };
        let err = upsert_port_forward(&mut cfg, lan_rule.clone(), false).unwrap_err();
        assert!(matches!(
            err,
            CoreError::LanExposureUnconfirmed { port: 8080 }
        ));

        upsert_port_forward(&mut cfg, lan_rule, true).unwrap();
        save_config(&paths, &cfg).unwrap();

        let reloaded = load_config(&paths).unwrap();
        assert_eq!(reloaded.port_forwards.len(), 1);
        assert_eq!(reloaded.port_forwards[0].id, "pf-lan");
        assert!(reloaded.fast_boot);
        assert!(reloaded.close_to_tray);
        assert!(reloaded.idle_reclaim);

        // Legacy v0.2.0 config without v0.3.0 performance/update fields must use safe defaults
        let legacy: VmConfig = serde_json::from_str(r#"{"vcpus":4,"memory_mb":3072}"#).unwrap();
        assert!(legacy.fast_boot);
        assert!(legacy.close_to_tray);
        assert!(legacy.idle_reclaim);
        assert!(legacy.auto_check_updates);
        assert!(!legacy.update_include_prereleases);
        assert_eq!(legacy.skipped_update_version, "");

        let mut bad_skip = VmConfig {
            skipped_update_version: "0.3.1\n".into(),
            ..VmConfig::default()
        };
        assert!(matches!(
            validate_config(&bad_skip),
            Err(CoreError::ConfigError(_))
        ));
        bad_skip.skipped_update_version = "a".repeat(65);
        assert!(matches!(
            validate_config(&bad_skip),
            Err(CoreError::ConfigError(_))
        ));
    }

    #[test]
    fn validate_config_checks_instance_guest_username() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        let mut cfg = VmConfig::default();
        normalize_config_instances(&mut cfg, &paths);
        if cfg.instances.is_empty() {
            cfg.instances.push(VmInstance {
                id: "inst-1".into(),
                name: "Kali".into(),
                distro: DistroId::Kali,
                tier: ImageTier::Desktop,
                toolkits: vec![ToolkitId::NetCore],
                custom_packages: vec![],
                vcpus: 2,
                memory_mb: 2048,
                provisioned: true,
                legacy_prebuilt: false,
                created_at: String::new(),
                guest_username: String::new(),
                network: VmNetworkConfig::default(),
            });
        }

        // Empty (legacy default), "tinsley", and custom Tinsley-VM username must be allowed
        for valid in ["", "tinsley", "tinsley-vm-kali-1"] {
            cfg.instances[0].guest_username = valid.into();
            assert!(
                validate_config(&cfg).is_ok(),
                "expected `{valid}` to be accepted"
            );
        }

        // Reserved or shell-injection usernames must be rejected
        for invalid in ["root", "tinsley;id"] {
            cfg.instances[0].guest_username = invalid.into();
            assert!(
                matches!(validate_config(&cfg), Err(CoreError::ConfigError(_))),
                "expected `{invalid}` to be rejected"
            );
        }
    }
}
