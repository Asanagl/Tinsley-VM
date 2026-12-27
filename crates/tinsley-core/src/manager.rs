use std::collections::HashMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime};

use chrono::Utc;
use rand::RngCore;
use sha2::{Digest, Sha256};
use tokio::process::{Child, Command as TokioCommand};
use tokio::sync::{Mutex, RwLock, broadcast};
use tokio::time::sleep;

use crate::agent_channel::{AgentChannel, DEFAULT_HEALTH_INTERVAL_MS, GuestFrame};
use crate::agent_client::AgentClient;
use crate::arch::{
    AgentTransport, BalloonState, BootMode, CoreError, CoreResult, DistroId, DownloadPhase,
    DownloadProgress, ExecRequest, FwCfgNetwork, FwCfgPayload, GUEST_NOVNC_WS_PORT, GUEST_SSH_PORT,
    GUEST_XRDP_PORT, HealthSnapshot, ImageTier, NetworkMode, PackageSearchResponse,
    PortForwardRule, Protocol, ResetMode, RuntimeState, SLIRP_DNS_IP, SLIRP_GUEST_IP,
    SLIRP_HOST_GATEWAY_IP, SLIRP_SUBNET_CIDR, ShellSetupResponse, ToolkitId, VmConfig, VmEventKind,
    VmInstance, VmLifecycle, VmNetworkConfig, VmState, async_trait, check_instance_ip_conflict,
    default_guest_username, default_instance_name, derive_guest_hostname,
    derive_subnet_gateway_dns, effective_lan_mac, effective_primary_mac, is_custom_desktop_package,
    normalize_and_validate_guest_username, normalize_and_validate_packages,
    suggest_available_guest_ip, validate_password_secret, validate_vm_network_config,
};
use crate::config::{
    atomic_write_json, load_config, mutate_config, remove_port_forward as remove_config_pf,
    resolve_paths_with_config, save_config, upsert_port_forward, validate_bind_addr,
    validate_config,
};
use crate::diagnose::{
    CacheCleanResult, FailureDiagnosis, HostProxyDetection, ProvisionLogChunk, classify_failure,
    clear_download_cache, detect_local_host_proxy, strip_ansi_and_control,
};
use crate::doctor::run_doctor;
use crate::downloader::{
    ImageManifest, ImageStatusSnapshot, download_image_with_proxy, find_images_manifest_for_paths,
    find_local_tier_image, get_image_status, import_local_image, is_real_sha256,
};
use crate::events::{append_event, export_diagnostic_bundle, read_tail_sanitized};
use crate::job_object::{JobObject, guard_tokio_child};
use crate::lan_hub::LanHubManager;
use crate::lock::InstanceLock;
use crate::paths::{AppPaths, sanitize_instance_id};
use crate::provisioner::{
    EMBEDDED_AGENT_FILES, EMBEDDED_AGENT_REV, EMBEDDED_AGENT_SERVICE, FASTBOOT_TRIM_MARKER,
    FASTBOOT_TRIM_SCRIPT, NoCloudSeedSpec, spawn_nocloud_seed_server,
};
use crate::qemu::{
    DirectBoot, NoCloudBootConfig, QemuLanNic, QemuLaunchSpec, build_nocloud_qemu_args,
    build_qemu_args, check_disk_image, create_home_disk, create_local_qcow2_overlay,
    create_system_overlay, inspect_qcow2_backing_filename, rebase_system_overlay_relative,
};
use crate::qmp::{
    DEFAULT_QMP_COMMAND_TIMEOUT, QmpClient, QmpSessionState, allocate_distinct_ephemeral_ports,
    check_host_port_available,
};
use crate::secrets::{
    collect_ssh_public_keys, generate_agent_token, generate_random_hex,
    get_or_create_instance_root_password, load_or_create_secrets, remove_instance_root_password,
    restrict_file_to_current_user, set_instance_root_password, write_ssh_config,
};

const GRACEFUL_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(15);
const AGENT_BOOT_READY_TIMEOUT: Duration = Duration::from_secs(60);
const DKB_BOOT_READY_TIMEOUT: Duration = Duration::from_secs(25);
const NOCLOUD_PROVISION_TIMEOUT: Duration = Duration::from_secs(1200);
const BALLOON_CACHE_MAX_AGE: Duration = Duration::from_secs(5);
const CHANNEL_HEALTH_MAX_AGE: Duration = Duration::from_secs(6);
const BALLOON_MIN_MB: u64 = 512;
const BALLOON_HEADROOM_MB: u64 = 256;
const BYTES_PER_MIB: u64 = 1024 * 1024;
const EVENT_CHANNEL_CAPACITY: usize = 64;

/// Schema version for `<instance_dir>/boot/boot.json`.
pub const BOOT_METADATA_SCHEMA: u32 = 1;

/// Metadata written atomically to `<instance_dir>/boot/boot.json` (last file written).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BootMetadata {
    pub schema: u32,
    pub kernel_release: String,
    pub cmdline: String,
    pub vmlinuz_sha256: String,
    pub initrd_sha256: String,
}

/// Decision for maintaining the per-instance Direct Kernel Boot cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KernelCacheAction {
    Keep,
    Extract,
    InvalidateForUpgrade,
}

/// Sanitize a guest `/proc/cmdline` for QEMU `-append`:
/// - Strips `BOOT_IMAGE=...`
/// - Ensures `console=ttyS0,115200` appears exactly once (preserving root/subvol/LVM args).
pub fn sanitize_kernel_cmdline(raw: &str) -> String {
    let mut parts: Vec<&str> = raw
        .split_ascii_whitespace()
        .filter(|tok| {
            !tok.starts_with("BOOT_IMAGE=")
                && *tok != "console=ttyS0"
                && !tok.starts_with("console=ttyS0,")
        })
        .collect();
    parts.push("console=ttyS0,115200");
    parts.join(" ")
}

/// Validate raw JSON contents of `boot.json`.
pub fn parse_and_validate_boot_metadata(raw: &str) -> Option<BootMetadata> {
    let meta: BootMetadata = serde_json::from_str(raw).ok()?;
    if meta.schema != BOOT_METADATA_SCHEMA {
        return None;
    }
    if meta.kernel_release.trim().is_empty() || meta.cmdline.trim().is_empty() {
        return None;
    }
    if !is_real_sha256(&meta.vmlinuz_sha256) || !is_real_sha256(&meta.initrd_sha256) {
        return None;
    }
    Some(meta)
}

/// Decide whether to keep, re-extract, or invalidate the DKB cache for a running guest.
pub fn decide_kernel_cache_action(
    cached: Option<&BootMetadata>,
    running_release: &str,
    newest_installed_release: Option<&str>,
    guest_vmlinuz_sha256: Option<&str>,
    guest_initrd_sha256: Option<&str>,
) -> KernelCacheAction {
    let running = running_release.trim();
    if running.is_empty() {
        return KernelCacheAction::Keep;
    }
    if let Some(newest) = newest_installed_release
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && newest != running
    {
        return KernelCacheAction::InvalidateForUpgrade;
    }
    let Some(meta) = cached else {
        return KernelCacheAction::Extract;
    };
    if meta.schema != BOOT_METADATA_SCHEMA || meta.kernel_release.trim() != running {
        return KernelCacheAction::Extract;
    }
    if let Some(sha) = guest_vmlinuz_sha256
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !sha.eq_ignore_ascii_case(&meta.vmlinuz_sha256)
    {
        return KernelCacheAction::Extract;
    }
    if let Some(sha) = guest_initrd_sha256.map(str::trim).filter(|s| !s.is_empty())
        && !sha.eq_ignore_ascii_case(&meta.initrd_sha256)
    {
        return KernelCacheAction::Extract;
    }
    KernelCacheAction::Keep
}

/// Decide whether a failed boot attempt should automatically fall back to firmware boot.
pub fn decide_boot_fallback(attempted_mode: BootMode, failed: bool) -> Option<BootMode> {
    if failed && attempted_mode == BootMode::Direct {
        Some(BootMode::Firmware)
    } else {
        None
    }
}

/// Compute safe idle balloon target in MiB:
/// clamped to `min(configured_mb, max(512, guest_used_mb + 256))`.
pub fn compute_idle_balloon_target_mb(configured_mb: u64, guest_used_mb: u64) -> u64 {
    let desired = guest_used_mb
        .saturating_add(BALLOON_HEADROOM_MB)
        .max(BALLOON_MIN_MB);
    desired.min(configured_mb)
}

/// Compute reclaimed memory in MiB from configured vs QMP `actual` memory.
pub fn compute_reclaimed_mb(configured_mb: u64, actual_mb: u64) -> u64 {
    configured_mb.saturating_sub(actual_mb)
}

/// Subtract balloon-reclaimed memory from reported guest `ram_used_mb` because with
/// `deflate-on-oom=on`, Linux `/proc/meminfo` `MemTotal` does not shrink when inflated.
pub fn apply_balloon_memory_correction(health: &mut HealthSnapshot, balloon: Option<BalloonState>) {
    if let Some(b) = balloon
        && b.reclaimed_mb > 0
    {
        health.ram_used_mb = health.ram_used_mb.saturating_sub(b.reclaimed_mb);
    }
}

fn sha256_bytes_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn sha256_file_hex(path: &Path) -> CoreResult<String> {
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn atomic_write_bytes(target: &Path, data: &[u8]) -> CoreResult<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let nonce = rand::rngs::OsRng.next_u64();
    let tmp = target.with_file_name(format!(
        ".{}.{nonce:016x}.tmp",
        target
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("blob"),
    ));
    fs::write(&tmp, data)?;
    if let Err(err) = replace_boot_file_atomic(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    Ok(())
}

#[cfg(windows)]
fn replace_boot_file_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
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
    let ok = unsafe {
        MoveFileExW(
            s.as_ptr(),
            d.as_ptr(),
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
fn replace_boot_file_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::rename(src, dst)
}

fn invalidate_boot_cache_as_bad(paths: &AppPaths, instance_id: &str) {
    let meta = paths.instance_boot_metadata(instance_id);
    if meta.is_file() {
        let bad = paths.instance_boot_metadata_bad(instance_id);
        let _ = replace_boot_file_atomic(&meta, &bad);
    }
}

fn clear_boot_cache(paths: &AppPaths, instance_id: &str) {
    let boot_dir = paths.instance_boot_dir(instance_id);
    if boot_dir.is_dir() {
        let _ = fs::remove_dir_all(&boot_dir);
    }
}

fn load_valid_direct_boot(
    paths: &AppPaths,
    instance_id: &str,
) -> Option<(DirectBoot, BootMetadata)> {
    let meta_path = paths.instance_boot_metadata(instance_id);
    if !meta_path.is_file() {
        return None;
    }
    let raw = fs::read_to_string(&meta_path).ok()?;
    let Some(meta) = parse_and_validate_boot_metadata(&raw) else {
        invalidate_boot_cache_as_bad(paths, instance_id);
        return None;
    };
    let kernel = paths.instance_boot_kernel(instance_id);
    let initrd = paths.instance_boot_initrd(instance_id);
    if !kernel.is_file() || !initrd.is_file() {
        invalidate_boot_cache_as_bad(paths, instance_id);
        return None;
    }
    let k_sha = sha256_file_hex(&kernel).ok()?;
    let i_sha = sha256_file_hex(&initrd).ok()?;
    if !k_sha.eq_ignore_ascii_case(&meta.vmlinuz_sha256)
        || !i_sha.eq_ignore_ascii_case(&meta.initrd_sha256)
    {
        invalidate_boot_cache_as_bad(paths, instance_id);
        return None;
    }
    let sanitized = sanitize_kernel_cmdline(&meta.cmdline);
    Some((
        DirectBoot {
            kernel,
            initrd,
            append: sanitized,
        },
        meta,
    ))
}

#[derive(Debug, serde::Deserialize)]
struct GuestBootProbe {
    running: String,
    newest: String,
    vmlinuz_path: String,
    initrd_path: String,
    vmlinuz_sha256: String,
    initrd_sha256: String,
    cmdline: String,
}

fn build_dkb_stage_command(
    guest_username: &str,
    vmlinuz_path: &str,
    initrd_path: &str,
) -> CoreResult<String> {
    let user = normalize_and_validate_guest_username(guest_username)?;
    if !vmlinuz_path.starts_with("/boot/")
        || !initrd_path.starts_with("/boot/")
        || vmlinuz_path.contains("..")
        || initrd_path.contains("..")
    {
        return Err(CoreError::ConfigError(
            "invalid boot artifact path outside /boot/".into(),
        ));
    }
    Ok(format!(
        "sudo rm -rf /home/{user}/.tinsley-boot && sudo install -d -m0755 -o {user} -g {user} /home/{user}/.tinsley-boot && sudo install -m0644 -o {user} -g {user} '{}' /home/{user}/.tinsley-boot/vmlinuz && sudo install -m0644 -o {user} -g {user} '{}' /home/{user}/.tinsley-boot/initrd.img",
        vmlinuz_path.replace('\'', "'\\''"),
        initrd_path.replace('\'', "'\\''"),
    ))
}

fn build_dkb_cleanup_command(guest_username: &str) -> CoreResult<String> {
    let user = normalize_and_validate_guest_username(guest_username)?;
    Ok(format!("sudo rm -rf /home/{user}/.tinsley-boot"))
}

async fn run_post_boot_maintenance(
    base_paths: AppPaths,
    paths: AppPaths,
    instance_id: String,
    agent: AgentClient,
    fast_boot: bool,
    guest_username: String,
) {
    if !fast_boot {
        return;
    }
    let Ok(guest_username) = normalize_and_validate_guest_username(&guest_username) else {
        return;
    };

    // 1. One-shot safe boot-trim migration for existing instances (idempotent marker).
    let check_cmd = format!("test -f {FASTBOOT_TRIM_MARKER} && echo ok || echo missing");
    if let Ok(resp) = agent
        .exec(&ExecRequest {
            command: check_cmd,
            cwd: None,
            timeout_sec: Some(10),
        })
        .await
        && resp.stdout.trim() == "missing"
    {
        let script_bytes = FASTBOOT_TRIM_SCRIPT.as_bytes().to_vec();
        if agent
            .upload_file(".tinsley-fastboot-v1.sh", script_bytes)
            .await
            .is_ok()
        {
            let run_cmd = format!(
                "sudo bash /home/{guest_username}/.tinsley-fastboot-v1.sh && rm -f /home/{guest_username}/.tinsley-fastboot-v1.sh"
            );
            let run_res = agent
                .exec(&ExecRequest {
                    command: run_cmd,
                    cwd: None,
                    timeout_sec: Some(30),
                })
                .await;
            if let Ok(r) = run_res
                && r.exit_code == 0
            {
                let _ = append_event(
                    &base_paths,
                    "info",
                    "vm",
                    "Applied fastboot-v1 safe systemd trims",
                    serde_json::json!({ "instance_id": instance_id }),
                );
            }
        }
    }

    // 2. Direct Kernel Boot metadata check, upgrade invalidation, and lazy extraction.
    let probe_cmd = r#"sudo python3 - <<'PY'
import glob, hashlib, json, os, platform, re
rel = platform.release()
def sha(p):
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""):
            h.update(b)
    return h.hexdigest()
def ver_key(s):
    return tuple((0, int(x)) if x.isdigit() else (1, x) for x in re.split(r"(\d+)", s))
cands = [os.path.basename(p)[len("vmlinuz-"):] for p in glob.glob("/boot/vmlinuz-*") if os.path.isfile(p)]
cands = [c for c in cands if not c.endswith((".old", ".bak", ".dpkg-old")) and not c.startswith("0-rescue")]
newest = max(cands, key=ver_key) if cands else rel
vmlinuz = f"/boot/vmlinuz-{rel}"
if not os.path.isfile(vmlinuz):
    vmlinuz = "/boot/vmlinuz"
initrd = next((p for p in (f"/boot/initrd.img-{rel}", f"/boot/initramfs-{rel}.img", "/boot/initrd.img") if os.path.isfile(p)), "")
cmdline = open("/proc/cmdline", "r", encoding="utf-8").read().strip()
print(json.dumps({
    "running": rel,
    "newest": newest,
    "vmlinuz_path": vmlinuz if os.path.isfile(vmlinuz) else "",
    "initrd_path": initrd,
    "vmlinuz_sha256": sha(vmlinuz) if os.path.isfile(vmlinuz) else "",
    "initrd_sha256": sha(initrd) if initrd else "",
    "cmdline": cmdline,
}))
PY"#;

    let Ok(probe_resp) = agent
        .exec(&ExecRequest {
            command: probe_cmd.into(),
            cwd: None,
            timeout_sec: Some(30),
        })
        .await
    else {
        return;
    };
    if probe_resp.exit_code != 0 {
        return;
    }
    let Ok(probe) = serde_json::from_str::<GuestBootProbe>(probe_resp.stdout.trim()) else {
        return;
    };

    let cached_meta = fs::read_to_string(paths.instance_boot_metadata(&instance_id))
        .ok()
        .and_then(|raw| parse_and_validate_boot_metadata(&raw));

    let action = decide_kernel_cache_action(
        cached_meta.as_ref(),
        &probe.running,
        Some(&probe.newest),
        Some(&probe.vmlinuz_sha256),
        Some(&probe.initrd_sha256),
    );

    match action {
        KernelCacheAction::Keep => {}
        KernelCacheAction::InvalidateForUpgrade => {
            clear_boot_cache(&paths, &instance_id);
            let _ = append_event(
                &base_paths,
                "info",
                "vm",
                "Kernel upgrade pending; invalidated direct boot cache",
                serde_json::json!({
                    "instance_id": instance_id,
                    "running": probe.running,
                    "newest": probe.newest,
                }),
            );
        }
        KernelCacheAction::Extract => {
            let Ok(stage_cmd) =
                build_dkb_stage_command(&guest_username, &probe.vmlinuz_path, &probe.initrd_path)
            else {
                return;
            };
            let Ok(cleanup_cmd) = build_dkb_cleanup_command(&guest_username) else {
                return;
            };
            let staged = agent
                .exec(&ExecRequest {
                    command: stage_cmd,
                    cwd: None,
                    timeout_sec: Some(30),
                })
                .await;
            let ok_stage = staged.is_ok_and(|r| r.exit_code == 0);
            let extracted = if ok_stage {
                let k_res = agent.download_file(".tinsley-boot/vmlinuz").await;
                let i_res = agent.download_file(".tinsley-boot/initrd.img").await;
                match (k_res, i_res) {
                    (Ok(k_bytes), Ok(i_bytes)) => {
                        let k_sha = sha256_bytes_hex(&k_bytes);
                        let i_sha = sha256_bytes_hex(&i_bytes);
                        if k_sha.eq_ignore_ascii_case(&probe.vmlinuz_sha256)
                            && i_sha.eq_ignore_ascii_case(&probe.initrd_sha256)
                        {
                            let boot_dir = paths.instance_boot_dir(&instance_id);
                            let _ = fs::create_dir_all(&boot_dir);
                            let k_dst = paths.instance_boot_kernel(&instance_id);
                            let i_dst = paths.instance_boot_initrd(&instance_id);
                            let m_dst = paths.instance_boot_metadata(&instance_id);
                            let meta = BootMetadata {
                                schema: BOOT_METADATA_SCHEMA,
                                kernel_release: probe.running.clone(),
                                cmdline: sanitize_kernel_cmdline(&probe.cmdline),
                                vmlinuz_sha256: k_sha,
                                initrd_sha256: i_sha,
                            };
                            atomic_write_bytes(&k_dst, &k_bytes).is_ok()
                                && atomic_write_bytes(&i_dst, &i_bytes).is_ok()
                                && atomic_write_json(&m_dst, &meta).is_ok()
                        } else {
                            false
                        }
                    }
                    _ => false,
                }
            } else {
                false
            };

            let _ = agent
                .exec(&ExecRequest {
                    command: cleanup_cmd,
                    cwd: None,
                    timeout_sec: Some(10),
                })
                .await;

            if extracted {
                let _ = append_event(
                    &base_paths,
                    "info",
                    "vm",
                    "Extracted direct kernel boot cache",
                    serde_json::json!({
                        "instance_id": instance_id,
                        "kernel_release": probe.running,
                    }),
                );
            }
        }
    }
}

/// Input parameters for creating and NoCloud-provisioning a new distro instance.
#[derive(Debug, Clone)]
pub struct CreateInstanceRequest<'a> {
    pub name: String,
    pub distro: DistroId,
    pub toolkits: Vec<ToolkitId>,
    pub vcpus: u32,
    pub memory_mb: u32,
    pub manifest_path: Option<&'a Path>,
    /// Explicit per-request override for using host proxy during image download & provisioning.
    /// `None` inherits `VmConfig::download_use_proxy`.
    pub use_download_proxy: Option<bool>,
    /// Optional explicit localhost proxy port when `use_download_proxy` is enabled.
    pub download_proxy_port: Option<u16>,
    /// Optional custom POSIX Linux username (defaults to lowercase `tinsley-vm-<model>-<n>`).
    pub guest_username: Option<&'a str>,
    /// Optional custom Linux root password (randomly generated when omitted or empty).
    pub root_password: Option<&'a str>,
    /// Optional additional apt/dnf package names to install during provisioning.
    pub custom_packages: Vec<String>,
}

#[derive(Default)]
struct LiveSession {
    child: Option<Child>,
    job: Option<JobObject>,
    qmp: Option<Arc<QmpClient>>,
    last_net_sample: Option<(Instant, u64, u64)>,
    cached_agent: Option<(u16, String, AgentClient)>,
    balloon_cache: Option<(Instant, BalloonState)>,
    last_balloon: Option<BalloonState>,
    configured_memory_mb: u64,
    push_visible: bool,
    idle_reclaim_active: bool,
    channel_health: Option<(Instant, HealthSnapshot)>,
    agent_channel: Option<Arc<AgentChannel>>,
    channel_task: Option<tokio::task::JoinHandle<()>>,
    maintenance_task: Option<tokio::task::JoinHandle<()>>,
}

fn abort_background_tasks(session: &mut LiveSession) {
    if let Some(task) = session.channel_task.take() {
        task.abort();
    }
    if let Some(task) = session.maintenance_task.take() {
        task.abort();
    }
    session.agent_channel = None;
}

type CachedConfig = (Option<SystemTime>, u64, Instant, Arc<VmConfig>);
const CONFIG_CACHE_MAX_AGE: Duration = Duration::from_secs(5);

fn config_fingerprint(path: &Path) -> Option<(Option<SystemTime>, u64)> {
    fs::metadata(path)
        .ok()
        .map(|meta| (meta.modified().ok(), meta.len()))
}

struct TransientLockGuard<'a> {
    state: &'a StdMutex<(usize, Option<InstanceLock>)>,
}

impl Drop for TransientLockGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.lock() {
            if guard.0 > 0 {
                guard.0 -= 1;
            }
            if guard.0 == 0 {
                guard.1 = None;
            }
        }
    }
}

/// High-level multi-VM lifecycle, networking, and port-forwarding orchestrator shared by
/// `tinsley-cli` and Tauri v2.
pub struct VmManager {
    base_paths: AppPaths,
    storage_lock: RwLock<()>,
    provision_lock: Mutex<()>,
    instance_locks: StdMutex<HashMap<String, Arc<Mutex<()>>>>,
    config_write_lock: StdMutex<()>,
    held_instance_lock: StdMutex<Option<InstanceLock>>,
    transient_lock: StdMutex<(usize, Option<InstanceLock>)>,
    sessions: Arc<Mutex<HashMap<String, LiveSession>>>,
    push_visible: Arc<AtomicBool>,
    config_cache: StdMutex<Option<CachedConfig>>,
    events_tx: broadcast::Sender<VmEventKind>,
    active_channels: StdMutex<HashMap<String, Arc<AgentChannel>>>,
    lan_hub: Arc<LanHubManager>,
}

impl VmManager {
    pub fn discover() -> CoreResult<Self> {
        let base_paths = AppPaths::discover(None)?;
        Ok(Self::new(base_paths))
    }

    pub fn new(base_paths: AppPaths) -> Self {
        let (events_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Self {
            base_paths,
            storage_lock: RwLock::new(()),
            provision_lock: Mutex::new(()),
            instance_locks: StdMutex::new(HashMap::new()),
            config_write_lock: StdMutex::new(()),
            held_instance_lock: StdMutex::new(None),
            transient_lock: StdMutex::new((0, None)),
            sessions: Arc::new(Mutex::new(HashMap::new())),
            push_visible: Arc::new(AtomicBool::new(true)),
            config_cache: StdMutex::new(None),
            events_tx,
            active_channels: StdMutex::new(HashMap::new()),
            lan_hub: Arc::new(LanHubManager::new()),
        }
    }

    fn instance_lock(&self, instance_id: &str) -> Arc<Mutex<()>> {
        let mut guard = self
            .instance_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard
            .entry(instance_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn set_instance_channel(&self, instance_id: &str, channel: Option<Arc<AgentChannel>>) {
        if let Ok(mut guard) = self.active_channels.lock() {
            match channel {
                Some(ch) => {
                    guard.insert(instance_id.to_string(), ch);
                }
                None => {
                    guard.remove(instance_id);
                }
            }
        }
    }

    fn active_instance_id_or_default(&self) -> String {
        self.load_config()
            .map(|cfg| self.resolve_active_instance(&cfg).id)
            .unwrap_or_else(|_| "default".to_string())
    }

    /// Subscribe to coalesced runtime, health, and balloon state change notifications.
    pub fn subscribe(&self) -> broadcast::Receiver<VmEventKind> {
        self.events_tx.subscribe()
    }

    /// Returns `true` when the active instance's virtio-serial channel is connected AND
    /// has received an authenticated valid guest frame on the current connection.
    pub fn push_active(&self) -> bool {
        let active_id = self.active_instance_id_or_default();
        if let Ok(guard) = self.active_channels.lock()
            && let Some(ch) = guard.get(&active_id)
        {
            return ch.is_authenticated();
        }
        false
    }

    /// Await the currently running post-boot maintenance task (if any) on the active instance.
    pub async fn wait_for_maintenance(&self) {
        let active_id = self.active_instance_id_or_default();
        let handle = {
            let mut sessions = self.sessions.lock().await;
            sessions
                .get_mut(&active_id)
                .and_then(|s| s.maintenance_task.take())
        };
        if let Some(h) = handle {
            let _ = h.await;
        }
    }

    /// Notify the manager whether the host UI window is currently visible so the active VM push
    /// channel switches between 2s periodic telemetry (`true`) and event-only (`false`).
    pub async fn set_push_visible(&self, visible: bool) {
        self.push_visible.store(visible, Ordering::SeqCst);
        let active_id = self.active_instance_id_or_default();
        let mut sessions = self.sessions.lock().await;
        for (id, session) in sessions.iter_mut() {
            session.push_visible = visible;
            if let Some(ref channel) = session.agent_channel {
                let rate = if visible && *id == active_id {
                    DEFAULT_HEALTH_INTERVAL_MS
                } else {
                    0
                };
                channel.set_rate(rate);
            }
        }
    }

    fn emit_event(&self, kind: VmEventKind) {
        let _ = self.events_tx.send(kind);
    }

    /// Acquire and retain the per-`data_dir` `InstanceLock` for the lifetime of this `VmManager`
    /// (intended for long-lived hosts such as Tauri GUI startup).
    pub fn acquire_instance_lock(&self) -> CoreResult<()> {
        let mut guard = self
            .held_instance_lock
            .lock()
            .map_err(|_| CoreError::Other("instance lock mutex poisoned".into()))?;
        if guard.is_some() {
            return Ok(());
        }
        let lock = InstanceLock::acquire(&self.base_paths)?;
        *guard = Some(lock);
        Ok(())
    }

    /// Acquire a ref-counted transient `InstanceLock` for one-shot mutating CLI operations unless
    /// this `VmManager` already owns the process-wide `InstanceLock`. Concurrent in-process ops
    /// share the single OS lock so `stop`/`switch` never stall behind provisioning.
    fn acquire_transient_lock(&self) -> CoreResult<Option<TransientLockGuard<'_>>> {
        let held = self
            .held_instance_lock
            .lock()
            .map_err(|_| CoreError::Other("instance lock mutex poisoned".into()))?;
        if held.is_some() {
            return Ok(None);
        }
        drop(held);

        let mut transient = self
            .transient_lock
            .lock()
            .map_err(|_| CoreError::Other("transient lock mutex poisoned".into()))?;
        if transient.0 == 0 {
            let lock = InstanceLock::acquire(&self.base_paths)?;
            transient.1 = Some(lock);
        }
        transient.0 += 1;
        Ok(Some(TransientLockGuard {
            state: &self.transient_lock,
        }))
    }

    fn refresh_config_cache(&self, cfg: &VmConfig) {
        if let Some((mtime, len)) = config_fingerprint(&self.base_paths.config_file())
            && let Ok(mut guard) = self.config_cache.lock()
        {
            *guard = Some((mtime, len, Instant::now(), Arc::new(cfg.clone())));
        }
    }

    pub fn load_config(&self) -> CoreResult<VmConfig> {
        let cfg_path = self.base_paths.config_file();
        if let Some((mtime, len)) = config_fingerprint(&cfg_path)
            && let Ok(guard) = self.config_cache.lock()
            && let Some((c_mtime, c_len, c_at, ref c_cfg)) = *guard
            && c_mtime == mtime
            && c_len == len
            && c_at.elapsed() < CONFIG_CACHE_MAX_AGE
        {
            return Ok(c_cfg.as_ref().clone());
        }

        let cfg = load_config(&self.base_paths)?;
        self.refresh_config_cache(&cfg);
        Ok(cfg)
    }

    pub fn save_config(&self, config: &VmConfig) -> CoreResult<VmConfig> {
        validate_config(config)?;
        save_config(&self.base_paths, config)?;
        self.refresh_config_cache(config);
        Ok(config.clone())
    }

    pub fn mutate_config<F>(&self, f: F) -> CoreResult<VmConfig>
    where
        F: FnOnce(&mut VmConfig) -> CoreResult<()>,
    {
        let _cfg_guard = self
            .config_write_lock
            .lock()
            .map_err(|_| CoreError::Other("config write lock mutex poisoned".into()))?;
        let cfg = mutate_config(&self.base_paths, f)?;
        self.refresh_config_cache(&cfg);
        Ok(cfg)
    }

    /// Resolve effective `AppPaths` for an already-loaded `VmConfig`.
    pub fn base_paths(&self) -> &AppPaths {
        &self.base_paths
    }

    pub fn effective_paths_for(&self, cfg: &VmConfig) -> AppPaths {
        resolve_paths_with_config(&self.base_paths, cfg)
    }

    /// Resolve effective `AppPaths` taking `config.storage_dir` into account.
    pub fn effective_paths(&self) -> CoreResult<AppPaths> {
        let cfg = self.load_config()?;
        Ok(self.effective_paths_for(&cfg))
    }

    pub fn doctor(&self) -> CoreResult<crate::arch::DoctorReport> {
        let paths = self.effective_paths()?;
        Ok(run_doctor(&paths))
    }

    pub fn image_status(&self) -> CoreResult<ImageStatusSnapshot> {
        let cfg = self.load_config()?;
        let paths = resolve_paths_with_config(&self.base_paths, &cfg);
        Ok(get_image_status(&paths, cfg.tier))
    }

    fn resolve_active_instance(&self, cfg: &VmConfig) -> VmInstance {
        cfg.active_instance()
            .cloned()
            .unwrap_or_else(|| VmInstance {
                id: if cfg.active_instance_id.is_empty() {
                    "default".to_string()
                } else {
                    cfg.active_instance_id.clone()
                },
                name: DistroId::Debian13.display_name().to_string(),
                distro: DistroId::Debian13,
                tier: cfg.tier,
                toolkits: if cfg.tier == ImageTier::Desktop {
                    vec![ToolkitId::NetCore, ToolkitId::PacketSec, ToolkitId::Desktop]
                } else {
                    vec![ToolkitId::NetCore, ToolkitId::PacketSec]
                },
                custom_packages: vec![],
                vcpus: cfg.vcpus,
                memory_mb: cfg.memory_mb,
                provisioned: cfg.setup_completed,
                legacy_prebuilt: true,
                created_at: String::new(),
                guest_username: "tinsley".to_string(),
                network: VmNetworkConfig::default(),
            })
    }

    /// Resolve a specific instance by ID, falling back to the legacy synthetic `"default"` entry.
    pub fn resolve_instance(&self, cfg: &VmConfig, instance_id: &str) -> Option<VmInstance> {
        if let Some(found) = cfg.instances.iter().find(|i| i.id == instance_id) {
            return Some(found.clone());
        }
        let active = self.resolve_active_instance(cfg);
        if active.id == instance_id {
            Some(active)
        } else {
            None
        }
    }

    pub fn list_instances(&self) -> CoreResult<Vec<VmInstance>> {
        Ok(self.load_config()?.instances)
    }

    /// Suggest an unoccupied private IPv4 address inside `subnet_cidr`.
    pub fn suggest_guest_ip(
        &self,
        subnet_cidr: &str,
        exclude_instance_id: Option<&str>,
    ) -> CoreResult<String> {
        let cfg = self.load_config()?;
        suggest_available_guest_ip(subnet_cidr, &cfg.instances, exclude_instance_id)
    }

    /// Validate and persist a VM instance's network configuration, rejecting cross-VM IP collisions.
    pub async fn update_instance_network(
        &self,
        instance_id: &str,
        net: VmNetworkConfig,
    ) -> CoreResult<VmConfig> {
        let normalized = validate_vm_network_config(&net)?;
        let saved = self.mutate_config(|cfg| {
            if !cfg.instances.iter().any(|i| i.id == instance_id) {
                return Err(CoreError::ConfigError(format!(
                    "instance `{instance_id}` not found"
                )));
            }
            if let Some(other) =
                check_instance_ip_conflict(&cfg.instances, instance_id, &normalized)
            {
                return Err(CoreError::ConfigError(format!(
                    "IP {} is already assigned to VM `{}`",
                    normalized.guest_ip, other.name
                )));
            }
            if let Some(inst) = cfg.instances.iter_mut().find(|i| i.id == instance_id) {
                inst.network = normalized.clone();
            }
            Ok(())
        })?;
        let is_live_session = {
            let sessions = self.sessions.lock().await;
            sessions.contains_key(instance_id)
        };
        let mut persisted_rt = false;
        if !is_live_session {
            let paths = self.effective_paths_for(&saved);
            let rt_file = paths.instance_runtime_state_file(instance_id);
            if rt_file.is_file()
                && let Ok(raw) = fs::read_to_string(&rt_file)
                && let Ok(mut rt) = serde_json::from_str::<RuntimeState>(&raw)
                && !rt.state.is_active()
            {
                rt.network_mode = Some(normalized.mode);
                rt.guest_ip = Some(if normalized.mode == NetworkMode::CustomLan {
                    SLIRP_GUEST_IP.to_string()
                } else {
                    normalized.guest_ip.clone()
                });
                rt.lan_ip = if normalized.mode == NetworkMode::CustomLan {
                    Some(normalized.guest_ip)
                } else {
                    None
                };
                self.persist_runtime_state(&paths, &rt)?;
                persisted_rt = true;
            }
        }
        if !persisted_rt {
            self.emit_event(VmEventKind::Runtime);
        }
        Ok(saved)
    }

    /// Switch UI focus to another VM instance **without** stopping already-running VMs.
    pub async fn switch_instance(&self, instance_id: &str) -> CoreResult<VmConfig> {
        let _storage_guard = self.storage_lock.read().await;
        let _inst_guard = self.acquire_transient_lock()?;

        let saved = self.mutate_config(|cfg| {
            let Some(target) = cfg.instances.iter().find(|i| i.id == instance_id).cloned() else {
                return Err(CoreError::ConfigError(format!(
                    "instance `{instance_id}` not found"
                )));
            };
            cfg.active_instance_id = target.id.clone();
            cfg.tier = target.tier;
            cfg.vcpus = target.vcpus;
            cfg.memory_mb = target.memory_mb;
            Ok(())
        })?;

        let visible = self.push_visible.load(Ordering::SeqCst);
        {
            let sessions = self.sessions.lock().await;
            for (id, session) in sessions.iter() {
                if let Some(ref ch) = session.agent_channel {
                    let rate = if visible && *id == instance_id {
                        DEFAULT_HEALTH_INTERVAL_MS
                    } else {
                        0
                    };
                    ch.set_rate(rate);
                }
            }
        }

        let paths = self.effective_paths_for(&saved);
        if let Ok(rt) = self.read_runtime_state_for(&saved, &paths, instance_id)
            && rt.state == VmState::Running
            && let Some(ssh_port) = rt.ssh_port
            && let Some(target) = self.resolve_instance(&saved, instance_id)
        {
            let _ = write_ssh_config(&paths, ssh_port, target.effective_guest_username());
        }

        self.emit_event(VmEventKind::Runtime);
        Ok(saved)
    }

    /// Delete an instance and its isolated disk directory (`vm/<id>`), stopping only that VM if active.
    pub async fn delete_instance(&self, instance_id: &str) -> CoreResult<VmConfig> {
        let cfg_pre = self.load_config()?;
        let paths_pre = self.effective_paths_for(&cfg_pre);
        let pre_rt = self
            .status_for_instance(&cfg_pre, &paths_pre, instance_id)
            .await?;
        if pre_rt.state.is_active() {
            self.stop_instance(instance_id).await?;
        }

        let _storage_guard = self.storage_lock.read().await;
        let inst_mutex = self.instance_lock(instance_id);
        let _vm_guard = inst_mutex.lock().await;
        let _inst_guard = self.acquire_transient_lock()?;

        let cfg_snapshot = self.load_config()?;
        let paths = resolve_paths_with_config(&self.base_paths, &cfg_snapshot);
        let rt_now = self
            .status_for_instance(&cfg_snapshot, &paths, instance_id)
            .await?;
        if rt_now.state.is_active() {
            return Err(CoreError::InvalidStateTransition {
                from: rt_now.state,
                to: VmState::Stopped,
                action: "delete_instance: instance is still active".into(),
            });
        }

        {
            let mut sessions = self.sessions.lock().await;
            if let Some(mut session) = sessions.remove(instance_id) {
                abort_background_tasks(&mut session);
            }
        }
        self.set_instance_channel(instance_id, None);
        self.lan_hub.leave_all_for(instance_id).await;

        if !cfg_snapshot.instances.iter().any(|i| i.id == instance_id) {
            return Err(CoreError::ConfigError(format!(
                "instance `{instance_id}` not found"
            )));
        }

        let inst_dir = paths.instance_vm_dir(instance_id);
        if inst_dir == paths.vm_dir() {
            for f in [
                "system.qcow2",
                "provisioned-base.qcow2",
                "home.qcow2",
                "fw_cfg.json",
                "runtime.json",
                "serial.log",
                "qemu.pid",
            ] {
                let p = inst_dir.join(f);
                if p.is_file() {
                    fs::remove_file(&p)?;
                }
            }
            clear_boot_cache(&paths, instance_id);
        } else if inst_dir.is_dir() {
            fs::remove_dir_all(&inst_dir)?;
        }
        let _ = remove_instance_root_password(&paths, instance_id);

        let updated = self.mutate_config(|cfg| {
            cfg.instances.retain(|i| i.id != instance_id);
            if cfg.active_instance_id == instance_id
                || !cfg.instances.iter().any(|i| i.id == cfg.active_instance_id)
            {
                if let Some(first) = cfg.instances.first().cloned() {
                    cfg.active_instance_id = first.id;
                    cfg.tier = first.tier;
                    cfg.vcpus = first.vcpus;
                    cfg.memory_mb = first.memory_mb;
                } else {
                    cfg.active_instance_id = "default".to_string();
                    cfg.setup_completed = false;
                }
            }
            Ok(())
        })?;
        self.emit_event(VmEventKind::Runtime);
        Ok(updated)
    }

    /// Create and provision a new multi-distro instance using official cloud images + NoCloud.
    pub async fn create_and_provision_instance<F>(
        &self,
        req: CreateInstanceRequest<'_>,
        on_progress: F,
    ) -> CoreResult<VmInstance>
    where
        F: FnMut(DownloadProgress) + Send,
    {
        self.create_and_provision_instance_with_logs(req, on_progress, |_| {})
            .await
    }

    /// Create and provision a new multi-distro instance while streaming live ANSI-stripped and
    /// secret-redacted host/guest provisioning logs.
    pub async fn create_and_provision_instance_with_logs<F, L>(
        &self,
        req: CreateInstanceRequest<'_>,
        mut on_progress: F,
        mut on_log: L,
    ) -> CoreResult<VmInstance>
    where
        F: FnMut(DownloadProgress) + Send,
        L: FnMut(ProvisionLogChunk) + Send,
    {
        if req.vcpus == 0 || req.vcpus > 64 || req.memory_mb < 512 || req.memory_mb > 131_072 {
            return Err(CoreError::ConfigError(format!(
                "invalid compute resources: vcpus={} (1..=64), memory_mb={} (512..=131072)",
                req.vcpus, req.memory_mb
            )));
        }

        let _storage_guard = self.storage_lock.read().await;
        let _prov_guard = self.provision_lock.lock().await;
        let _inst_guard = self.acquire_transient_lock()?;

        let cfg = self.load_config()?;
        let paths = resolve_paths_with_config(&self.base_paths, &cfg);
        paths.ensure_dirs()?;

        let doctor = run_doctor(&paths);
        if !doctor.passed {
            let blockers: Vec<String> = doctor
                .checks
                .iter()
                .filter(|c| c.blocking && c.status == crate::arch::CheckStatus::Fail)
                .map(|c| format!("{}: {}", c.id, c.message))
                .collect();
            return Err(CoreError::DoctorBlocked(blockers.join("; ")));
        }

        let manifest_file = req
            .manifest_path
            .map(PathBuf::from)
            .or_else(|| find_images_manifest_for_paths(&paths))
            .ok_or_else(|| CoreError::DownloadError("images-manifest.json not found".into()))?;
        let manifest = ImageManifest::load_from_file(&manifest_file)?;
        let distro = req.distro;
        let cloud_entry = manifest.find_cloud_distro(distro).ok_or_else(|| {
            CoreError::DownloadError(format!("cloud image for `{distro}` not found in manifest"))
        })?;

        let valid_custom_packages = normalize_and_validate_packages(&req.custom_packages)?;
        let tier = if req.toolkits.contains(&ToolkitId::Desktop)
            || valid_custom_packages
                .iter()
                .any(|p| is_custom_desktop_package(p))
        {
            ImageTier::Desktop
        } else {
            ImageTier::Base
        };
        let base_prefix = sanitize_instance_id(&format!(
            "{}-{}",
            distro.as_str(),
            Utc::now().timestamp_millis()
        ));
        let mut instance_id = base_prefix.clone();
        let mut suffix = 1usize;
        while cfg.instances.iter().any(|i| i.id == instance_id) {
            instance_id = format!("{base_prefix}-{suffix}");
            suffix += 1;
        }
        let display_name = if req.name.trim().is_empty() {
            default_instance_name(distro, &cfg.instances)
        } else {
            req.name.trim().to_string()
        };
        let guest_username = match req.guest_username.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => normalize_and_validate_guest_username(raw)?,
            None => default_guest_username(distro, &cfg.instances),
        };
        let guest_hostname = derive_guest_hostname(&display_name, &guest_username);
        let root_password = match req.root_password.filter(|s| !s.is_empty()) {
            Some(pw) => {
                validate_password_secret(pw)?;
                pw.to_string()
            }
            None => generate_random_hex(8),
        };

        let effective_use_proxy = req.use_download_proxy.unwrap_or(cfg.download_use_proxy);
        let effective_proxy_port = if effective_use_proxy {
            req.download_proxy_port
                .or(cfg.host_proxy_port)
                .filter(|&p| p > 0)
        } else {
            None
        };
        if effective_use_proxy && effective_proxy_port.is_none() {
            return Err(CoreError::ConfigError(
                "proxy download mode is enabled, but no valid host proxy port (1..=65535) is configured"
                    .into(),
            ));
        }

        if req.use_download_proxy.is_some() || req.download_proxy_port.is_some() {
            let _ = self.mutate_config(|cfg_mut| {
                cfg_mut.download_use_proxy = effective_use_proxy;
                if let Some(p) = effective_proxy_port {
                    cfg_mut.host_proxy_port = Some(p);
                }
                Ok(())
            });
        }

        let net_desc = match effective_proxy_port {
            Some(p) => format!("proxy http://127.0.0.1:{p}"),
            None => "direct (no proxy)".to_string(),
        };
        on_log(ProvisionLogChunk {
            instance_id: instance_id.clone(),
            source: "host".into(),
            lines: vec![format!(
                "Starting image fetch for {} ({}) via {net_desc}",
                distro.display_name(),
                display_name
            )],
        });
        let cloud_backing =
            download_image_with_proxy(&paths, cloud_entry, effective_proxy_port, &mut on_progress)
                .await?;
        on_log(ProvisionLogChunk {
            instance_id: instance_id.clone(),
            source: "host".into(),
            lines: vec![format!("Verified cloud image: {}", cloud_backing.display())],
        });

        let qemu_bin = paths.qemu_system_binary().ok_or_else(|| {
            CoreError::QemuProcessError("qemu-system-x86_64 binary not found".into())
        })?;
        let qemu_img = paths
            .qemu_img_binary()
            .ok_or_else(|| CoreError::DiskImageError("qemu-img binary not found".into()))?;

        let inst_dir = paths.instance_vm_dir(&instance_id);
        let sys_disk = paths.instance_system_disk(&instance_id);
        let prov_base_disk = paths.instance_provisioned_base_disk(&instance_id);
        let home_disk = paths.instance_home_disk(&instance_id);
        let serial_log = paths.instance_serial_log_file(&instance_id);
        let qemu_stderr_log = inst_dir.join("qemu-provision-stderr.log");
        let pid_file = paths.instance_qemu_pid_file(&instance_id);

        struct FailedProvisionDirCleanup<'a> {
            dir: &'a Path,
            serial_log: &'a Path,
            stderr_log: &'a Path,
            last_log_dest: PathBuf,
            active: bool,
        }
        impl Drop for FailedProvisionDirCleanup<'_> {
            fn drop(&mut self) {
                if self.active {
                    let mut combined = String::new();
                    if self.serial_log.is_file()
                        && let Ok(tail) = read_tail_sanitized(self.serial_log, 256 * 1024)
                    {
                        let cleaned = strip_ansi_and_control(&tail);
                        if !cleaned.is_empty() {
                            combined.push_str(&cleaned);
                        }
                    }
                    if self.stderr_log.is_file()
                        && let Ok(tail) = read_tail_sanitized(self.stderr_log, 64 * 1024)
                    {
                        let cleaned = strip_ansi_and_control(&tail).trim().to_string();
                        if !cleaned.is_empty() {
                            if !combined.is_empty() {
                                combined.push('\n');
                            }
                            combined.push_str("--- qemu stderr ---\n");
                            combined.push_str(&cleaned);
                        }
                    }
                    if !combined.is_empty() {
                        if let Some(parent) = self.last_log_dest.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        let _ = fs::write(&self.last_log_dest, combined);
                    }
                    let _ = fs::remove_dir_all(self.dir);
                }
            }
        }
        let mut cleanup_guard = FailedProvisionDirCleanup {
            dir: &inst_dir,
            serial_log: &serial_log,
            stderr_log: &qemu_stderr_log,
            last_log_dest: paths.last_provision_log_file(),
            active: true,
        };

        create_system_overlay(
            &qemu_img,
            &cloud_backing,
            &prov_base_disk,
            cfg.system_disk_gb,
        )?;
        create_home_disk(&qemu_img, &home_disk, cfg.home_disk_gb, true)?;

        on_progress(DownloadProgress {
            tier,
            distro: Some(distro),
            mirror_name: distro.display_name().into(),
            downloaded_bytes: 0,
            total_bytes: 6,
            speed_bps: 0,
            phase: DownloadPhase::Provisioning,
            step_index: Some(0),
            step_total: Some(6),
            stage_message: Some("Booting cloud image with NoCloud seed".into()),
            sha256: None,
            error: None,
        });

        let secrets = load_or_create_secrets(&paths)?;
        set_instance_root_password(&paths, &instance_id, &root_password)?;
        struct FailedSecretCleanup<'a> {
            paths: &'a AppPaths,
            instance_id: &'a str,
            active: bool,
        }
        impl Drop for FailedSecretCleanup<'_> {
            fn drop(&mut self) {
                if self.active {
                    let _ = remove_instance_root_password(self.paths, self.instance_id);
                }
            }
        }
        let mut secret_cleanup = FailedSecretCleanup {
            paths: &paths,
            instance_id: &instance_id,
            active: true,
        };
        let ssh_keys = collect_ssh_public_keys(
            &paths,
            cfg.import_host_ssh_keys,
            &cfg.custom_ssh_public_keys,
        )?;
        let seed_spec = NoCloudSeedSpec {
            instance_id: instance_id.clone(),
            hostname: guest_hostname,
            guest_username: guest_username.clone(),
            root_password,
            distro,
            toolkits: req.toolkits.clone(),
            custom_packages: valid_custom_packages.clone(),
            ssh_public_keys: ssh_keys,
            rdp_password: secrets.rdp_password,
            host_proxy_port: effective_proxy_port,
        };
        let (seed_port, seed_token, mut progress_rx, shutdown_tx) =
            spawn_nocloud_seed_server(seed_spec).await?;

        let active_accel = cfg.accel.resolve(doctor.whpx_available);
        let nocloud_cfg = NoCloudBootConfig {
            accel: active_accel,
            vcpus: req.vcpus,
            memory_mb: req.memory_mb,
            system_disk: &prov_base_disk,
            home_disk: &home_disk,
            serial_log: &serial_log,
            pid_file: &pid_file,
            seed_port,
            seed_token: &seed_token,
        };
        let args = build_nocloud_qemu_args(&nocloud_cfg);

        let stderr_stdio = fs::File::create(&qemu_stderr_log)
            .map(Stdio::from)
            .unwrap_or_else(|_| Stdio::null());
        let mut cmd = TokioCommand::new(&qemu_bin);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr_stdio);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| CoreError::QemuProcessError(format!("failed to spawn QEMU: {e}")))?;
        let job = match guard_tokio_child(&child) {
            Ok(j) => j,
            Err(err) => {
                let _ = shutdown_tx.send(());
                let _ = child.kill().await;
                let _ = fs::remove_file(&pid_file);
                return Err(err);
            }
        };

        let mut saw_done = false;
        let mut serial_offset: u64 = 0;
        let mut cur_step: u8 = 0;
        let mut cur_total: u8 = 6;
        let mut last_activity_emit = Instant::now() - Duration::from_secs(5);
        let deadline = Instant::now() + NOCLOUD_PROVISION_TIMEOUT;
        on_log(ProvisionLogChunk {
            instance_id: instance_id.clone(),
            source: "host".into(),
            lines: vec![format!(
                "QEMU NoCloud boot started (accel={}, vcpus={}, mem={}MB)",
                active_accel.resolve(doctor.whpx_available).as_log_str(),
                req.vcpus,
                req.memory_mb
            )],
        });
        loop {
            while let Ok(evt) = progress_rx.try_recv() {
                if evt.stage == "done" {
                    saw_done = true;
                }
                cur_step = evt.step;
                cur_total = evt.total;
                on_log(ProvisionLogChunk {
                    instance_id: instance_id.clone(),
                    source: "guest".into(),
                    lines: vec![format!(
                        "[step {}/{}] {}: {}",
                        evt.step, evt.total, evt.stage, evt.message
                    )],
                });
                on_progress(DownloadProgress {
                    tier,
                    distro: Some(distro),
                    mirror_name: distro.display_name().into(),
                    downloaded_bytes: evt.step as u64,
                    total_bytes: evt.total as u64,
                    speed_bps: 0,
                    phase: DownloadPhase::Provisioning,
                    step_index: Some(evt.step),
                    step_total: Some(evt.total),
                    stage_message: Some(evt.message),
                    sha256: None,
                    error: None,
                });
            }

            let new_serial_lines = read_new_serial_lines(&serial_log, &mut serial_offset, false);
            if !new_serial_lines.is_empty() {
                if last_activity_emit.elapsed() >= Duration::from_millis(800)
                    && let Some(activity) = extract_live_provision_activity(&new_serial_lines)
                {
                    last_activity_emit = Instant::now();
                    on_progress(DownloadProgress {
                        tier,
                        distro: Some(distro),
                        mirror_name: distro.display_name().into(),
                        downloaded_bytes: cur_step as u64,
                        total_bytes: cur_total as u64,
                        speed_bps: 0,
                        phase: DownloadPhase::Provisioning,
                        step_index: Some(cur_step),
                        step_total: Some(cur_total),
                        stage_message: Some(activity),
                        sha256: None,
                        error: None,
                    });
                }
                on_log(ProvisionLogChunk {
                    instance_id: instance_id.clone(),
                    source: "serial".into(),
                    lines: new_serial_lines,
                });
            }

            if let Ok(Some(status)) = child.try_wait() {
                while let Ok(evt) = progress_rx.try_recv() {
                    if evt.stage == "done" {
                        saw_done = true;
                    }
                    on_log(ProvisionLogChunk {
                        instance_id: instance_id.clone(),
                        source: "guest".into(),
                        lines: vec![format!(
                            "[step {}/{}] {}: {}",
                            evt.step, evt.total, evt.stage, evt.message
                        )],
                    });
                }
                let final_serial_lines =
                    read_new_serial_lines(&serial_log, &mut serial_offset, true);
                if !final_serial_lines.is_empty() {
                    on_log(ProvisionLogChunk {
                        instance_id: instance_id.clone(),
                        source: "serial".into(),
                        lines: final_serial_lines,
                    });
                }
                let qemu_stderr_snippet = if qemu_stderr_log.is_file()
                    && let Ok(tail) = read_tail_sanitized(&qemu_stderr_log, 64 * 1024)
                {
                    let cleaned = strip_ansi_and_control(&tail);
                    let lines: Vec<String> = cleaned
                        .lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .map(ToOwned::to_owned)
                        .collect();
                    if lines.is_empty() {
                        String::new()
                    } else {
                        let joined = lines.join(" | ");
                        on_log(ProvisionLogChunk {
                            instance_id: instance_id.clone(),
                            source: "qemu".into(),
                            lines,
                        });
                        let char_count = joined.chars().count();
                        let clipped: String = if char_count > 400 {
                            joined.chars().skip(char_count - 400).collect()
                        } else {
                            joined
                        };
                        format!("; qemu stderr: {clipped}")
                    }
                } else {
                    String::new()
                };
                let _ = shutdown_tx.send(());
                let _ = fs::remove_file(&pid_file);
                if !status.success() {
                    return Err(CoreError::QemuProcessError(format!(
                        "cloud provisioning QEMU exited with status {status}{qemu_stderr_snippet}"
                    )));
                }
                if !saw_done {
                    return Err(CoreError::QemuProcessError(format!(
                        "cloud provisioning did not complete (`done` event not received; check {}){qemu_stderr_snippet}",
                        paths.last_provision_log_file().display()
                    )));
                }
                break;
            }

            if Instant::now() >= deadline {
                let _ = shutdown_tx.send(());
                let _ = job.terminate(1);
                let _ = child.kill().await;
                let _ = fs::remove_file(&pid_file);
                return Err(CoreError::QemuProcessError(
                    "NoCloud provisioning timed out after 20 minutes".into(),
                ));
            }
            sleep(Duration::from_millis(400)).await;
        }
        drop(job);

        create_local_qcow2_overlay(
            &qemu_img,
            "provisioned-base.qcow2",
            &sys_disk,
            cfg.system_disk_gb,
        )?;

        let auto_ip = suggest_available_guest_ip(SLIRP_SUBNET_CIDR, &cfg.instances, None)
            .unwrap_or_else(|_| SLIRP_GUEST_IP.to_string());
        let instance = VmInstance {
            id: instance_id.clone(),
            name: display_name,
            distro,
            tier,
            toolkits: req.toolkits,
            custom_packages: valid_custom_packages,
            vcpus: req.vcpus,
            memory_mb: req.memory_mb,
            provisioned: true,
            legacy_prebuilt: false,
            created_at: Utc::now().to_rfc3339(),
            guest_username,
            network: VmNetworkConfig {
                guest_ip: auto_ip,
                ..VmNetworkConfig::default()
            },
        };

        let inst_clone = instance.clone();
        self.mutate_config(|cfg_mut| {
            cfg_mut.instances.push(inst_clone);
            cfg_mut.active_instance_id = instance_id.clone();
            cfg_mut.tier = tier;
            cfg_mut.vcpus = req.vcpus;
            cfg_mut.memory_mb = req.memory_mb;
            cfg_mut.setup_completed = true;
            Ok(())
        })?;
        secret_cleanup.active = false;

        let rt = RuntimeState {
            state: VmState::Stopped,
            instance_id: instance_id.clone(),
            distro,
            tier,
            accel: active_accel,
            ..Default::default()
        };
        let rt_path = paths.instance_runtime_state_file(&instance_id);
        atomic_write_json(&rt_path, &rt)?;
        restrict_file_to_current_user(&rt_path);
        let _ = fs::remove_file(&qemu_stderr_log);
        cleanup_guard.active = false;
        let _ = fs::remove_file(paths.last_provision_log_file());
        on_log(ProvisionLogChunk {
            instance_id: instance_id.clone(),
            source: "host".into(),
            lines: vec![format!("Instance `{instance_id}` provisioned and ready")],
        });

        on_progress(DownloadProgress {
            tier,
            distro: Some(distro),
            mirror_name: distro.display_name().into(),
            downloaded_bytes: 6,
            total_bytes: 6,
            speed_bps: 0,
            phase: DownloadPhase::Done,
            step_index: Some(6),
            step_total: Some(6),
            stage_message: Some("Ready".into()),
            sha256: None,
            error: None,
        });

        Ok(instance)
    }

    /// Read the sanitized tail lines of the active instance's `serial.log`, preferring
    /// `logs/last-provision-failure.log` when a recent provisioning attempt failed.
    pub fn tail_instance_serial_log(&self, max_lines: usize) -> CoreResult<Vec<String>> {
        let cfg = self.load_config()?;
        let paths = self.effective_paths_for(&cfg);
        let inst = self.resolve_active_instance(&cfg);
        let inst_serial = paths.instance_serial_log_file(&inst.id);
        let last_fail = paths.last_provision_log_file();
        let target = if last_fail.is_file() {
            let prefer_fail = if inst_serial.is_file() {
                let fail_mtime = fs::metadata(&last_fail).and_then(|m| m.modified()).ok();
                let serial_mtime = fs::metadata(&inst_serial).and_then(|m| m.modified()).ok();
                fail_mtime >= serial_mtime
            } else {
                true
            };
            if prefer_fail { last_fail } else { inst_serial }
        } else if inst_serial.is_file() {
            inst_serial
        } else if paths.serial_log_file().is_file() {
            paths.serial_log_file()
        } else {
            return Ok(Vec::new());
        };
        let raw = read_tail_sanitized(&target, 256 * 1024)?;
        let cleaned = strip_ansi_and_control(&raw);
        let lines: Vec<String> = cleaned.lines().map(ToOwned::to_owned).collect();
        let cap = max_lines.clamp(1, 2000);
        let start = lines.len().saturating_sub(cap);
        Ok(lines[start..].to_vec())
    }

    /// Classify a failure message together with recent sanitized serial/provisioning logs and
    /// host doctor checks into an actionable structured diagnosis.
    pub fn diagnose_failure(&self, error_msg: &str) -> FailureDiagnosis {
        let tail_lines = self.tail_instance_serial_log(80).unwrap_or_default();
        let tail_text = if tail_lines.is_empty() {
            None
        } else {
            Some(tail_lines.join("\n"))
        };
        let doctor = self.doctor().ok();
        classify_failure(error_msg, tail_text.as_deref(), doctor.as_ref())
    }

    /// Clean temporary/partial download artifacts while preserving verified images and VM disks.
    pub fn clear_download_cache(&self) -> CoreResult<CacheCleanResult> {
        let paths = self.effective_paths()?;
        clear_download_cache(&paths)
    }

    /// Probe Windows system proxy, environment variables, and common localhost proxy ports.
    pub fn detect_host_proxy(&self) -> HostProxyDetection {
        detect_local_host_proxy()
    }

    pub fn read_runtime_state_for(
        &self,
        cfg: &VmConfig,
        paths: &AppPaths,
        instance_id: &str,
    ) -> CoreResult<RuntimeState> {
        let inst = self
            .resolve_instance(cfg, instance_id)
            .ok_or_else(|| CoreError::ConfigError(format!("instance `{instance_id}` not found")))?;
        let uninitialized_default = inst.legacy_prebuilt
            && cfg.instances.is_empty()
            && !cfg.setup_completed
            && find_local_tier_image(paths, inst.tier).is_none();

        let file = paths.instance_runtime_state_file(&inst.id);
        let legacy_file = paths.runtime_state_file();
        let target_file = if file.is_file() {
            file
        } else if inst.id == "default" && legacy_file.is_file() {
            legacy_file
        } else {
            let bootable = if uninitialized_default {
                false
            } else if inst.legacy_prebuilt {
                find_local_tier_image(paths, inst.tier).is_some()
            } else {
                inst.provisioned
                    && (paths.instance_system_disk(&inst.id).is_file()
                        || paths.instance_provisioned_base_disk(&inst.id).is_file())
            };
            let initial_state = if bootable {
                VmState::Stopped
            } else {
                VmState::Uninitialized
            };
            return Ok(RuntimeState {
                state: initial_state,
                instance_id: inst.id,
                distro: inst.distro,
                tier: inst.tier,
                accel: cfg.accel,
                network_mode: Some(inst.network.mode),
                guest_ip: Some(if inst.network.mode == NetworkMode::CustomLan {
                    SLIRP_GUEST_IP.to_string()
                } else {
                    inst.network.guest_ip.clone()
                }),
                lan_ip: if inst.network.mode == NetworkMode::CustomLan {
                    Some(inst.network.guest_ip.clone())
                } else {
                    None
                },
                ..Default::default()
            });
        };
        let raw = fs::read_to_string(&target_file)?;
        let mut rt: RuntimeState = serde_json::from_str(&raw)?;
        if rt.instance_id.is_empty() {
            rt.instance_id = inst.id.clone();
        }
        if uninitialized_default && !rt.state.is_active() {
            return Ok(RuntimeState {
                state: VmState::Uninitialized,
                instance_id: inst.id,
                distro: inst.distro,
                tier: inst.tier,
                accel: cfg.accel,
                ..Default::default()
            });
        }
        if !rt.state.is_active() {
            rt.network_mode = Some(inst.network.mode);
            rt.guest_ip = Some(if inst.network.mode == NetworkMode::CustomLan {
                SLIRP_GUEST_IP.to_string()
            } else {
                inst.network.guest_ip.clone()
            });
            rt.lan_ip = if inst.network.mode == NetworkMode::CustomLan {
                Some(inst.network.guest_ip.clone())
            } else {
                None
            };
        } else {
            if rt.network_mode.is_none() {
                rt.network_mode = Some(inst.network.mode);
            }
            if rt.guest_ip.is_none() {
                rt.guest_ip = Some(if inst.network.mode == NetworkMode::CustomLan {
                    SLIRP_GUEST_IP.to_string()
                } else {
                    inst.network.guest_ip.clone()
                });
            }
            if rt.lan_ip.is_none() && inst.network.mode == NetworkMode::CustomLan {
                rt.lan_ip = Some(inst.network.guest_ip.clone());
            }
        }
        Ok(rt)
    }

    pub fn read_runtime_state_with(
        &self,
        cfg: &VmConfig,
        paths: &AppPaths,
    ) -> CoreResult<RuntimeState> {
        let inst = self.resolve_active_instance(cfg);
        self.read_runtime_state_for(cfg, paths, &inst.id)
    }

    pub fn read_runtime_state(&self) -> CoreResult<RuntimeState> {
        let cfg = self.load_config()?;
        let paths = self.effective_paths_for(&cfg);
        self.read_runtime_state_with(&cfg, &paths)
    }

    fn persist_runtime_state(&self, paths: &AppPaths, state: &RuntimeState) -> CoreResult<()> {
        let id = if state.instance_id.is_empty() {
            "default"
        } else {
            state.instance_id.as_str()
        };
        let target = paths.instance_runtime_state_file(id);
        atomic_write_json(&target, state)?;
        restrict_file_to_current_user(&target);
        self.emit_event(VmEventKind::Runtime);
        Ok(())
    }

    /// Create an authenticated `AgentClient` for the currently active VM.
    pub fn agent_client(&self) -> CoreResult<AgentClient> {
        let rt = self.read_runtime_state()?;
        if !matches!(rt.state, VmState::Running | VmState::Starting) {
            return Err(CoreError::AgentError {
                status: None,
                message: format!("VM is not running (state: {})", rt.state),
            });
        }
        let port = rt.agent_port.ok_or_else(|| CoreError::AgentError {
            status: None,
            message: "VM is not running (no agent_port in runtime.json)".into(),
        })?;
        let token = rt.agent_token.ok_or_else(|| CoreError::AgentError {
            status: None,
            message: "VM is not running (no agent_token in runtime.json)".into(),
        })?;
        AgentClient::new(port, token)
    }

    /// Return a pooled `AgentClient` reusing HTTP keep-alive connections for unchanged `(instance, port, token)`.
    pub async fn cached_agent_client_for(&self, port: u16, token: &str) -> CoreResult<AgentClient> {
        let active_id = self.active_instance_id_or_default();
        self.cached_agent_client_for_instance(&active_id, port, token)
            .await
    }

    async fn cached_agent_client_for_instance(
        &self,
        instance_id: &str,
        port: u16,
        token: &str,
    ) -> CoreResult<AgentClient> {
        {
            let sessions = self.sessions.lock().await;
            if let Some(session) = sessions.get(instance_id)
                && let Some((c_port, ref c_token, ref client)) = session.cached_agent
                && c_port == port
                && c_token == token
            {
                return Ok(client.clone());
            }
        }
        let client = AgentClient::new(port, token)?;
        let mut sessions = self.sessions.lock().await;
        sessions
            .entry(instance_id.to_string())
            .or_default()
            .cached_agent = Some((port, token.to_string(), client.clone()));
        Ok(client)
    }

    /// Fetch live `HealthSnapshot` using channel-cached health (age < 6s) when available,
    /// falling back to HTTP `/v1/healthz`, and subtracting balloon-reclaimed memory.
    pub async fn guest_health_for_runtime(&self, rt: &RuntimeState) -> CoreResult<HealthSnapshot> {
        if !matches!(rt.state, VmState::Running | VmState::Starting) {
            return Err(CoreError::AgentError {
                status: None,
                message: format!("VM is not running (state: {})", rt.state),
            });
        }
        let inst_id = if rt.instance_id.is_empty() {
            "default"
        } else {
            rt.instance_id.as_str()
        };
        let balloon_for_correction = match self.cached_balloon_state_for(inst_id).await {
            Some(b) => Some(b),
            None if rt.state == VmState::Running && rt.qmp_port.is_some() => {
                match self.balloon_state().await {
                    Ok(Some(b)) => Some(b),
                    _ => {
                        let sessions = self.sessions.lock().await;
                        sessions.get(inst_id).and_then(|s| s.last_balloon)
                    }
                }
            }
            None => {
                let sessions = self.sessions.lock().await;
                sessions.get(inst_id).and_then(|s| s.last_balloon)
            }
        };
        {
            let sessions = self.sessions.lock().await;
            if let Some(session) = sessions.get(inst_id)
                && let Some((at, ref snap)) = session.channel_health
                && at.elapsed() < CHANNEL_HEALTH_MAX_AGE
            {
                let mut out = snap.clone();
                apply_balloon_memory_correction(&mut out, balloon_for_correction);
                return Ok(out);
            }
        }
        let port = rt.agent_port.ok_or_else(|| CoreError::AgentError {
            status: None,
            message: "VM is not running (no agent_port in runtime.json)".into(),
        })?;
        let token = rt
            .agent_token
            .as_deref()
            .ok_or_else(|| CoreError::AgentError {
                status: None,
                message: "VM is not running (no agent_token in runtime.json)".into(),
            })?;
        let client = self
            .cached_agent_client_for_instance(inst_id, port, token)
            .await?;
        let wire = client.healthz().await?;
        let now = Instant::now();

        let mut sessions = self.sessions.lock().await;
        let session = sessions.entry(inst_id.to_string()).or_default();
        let (rx_bps, tx_bps) = match session.last_net_sample {
            Some((prev_time, prev_rx, prev_tx)) => {
                let dt = now.duration_since(prev_time).as_secs_f64().max(0.1);
                let drx = wire.network.rx_bytes.saturating_sub(prev_rx);
                let dtx = wire.network.tx_bytes.saturating_sub(prev_tx);
                ((drx as f64 / dt) as u64, (dtx as f64 / dt) as u64)
            }
            None => (0, 0),
        };
        session.last_net_sample = Some((now, wire.network.rx_bytes, wire.network.tx_bytes));
        drop(sessions);

        let mut snap = HealthSnapshot::from_agent_wire(&wire, rx_bps, tx_bps);
        apply_balloon_memory_correction(&mut snap, balloon_for_correction);
        Ok(snap)
    }

    async fn cached_balloon_state_for(&self, instance_id: &str) -> Option<BalloonState> {
        let sessions = self.sessions.lock().await;
        sessions
            .get(instance_id)
            .and_then(|s| s.balloon_cache)
            .filter(|(at, _)| at.elapsed() < BALLOON_CACHE_MAX_AGE)
            .map(|(_, b)| b)
    }

    /// Query current `virtio-balloon-pci` state on the active VM (cached for at most 5 seconds).
    pub async fn balloon_state(&self) -> CoreResult<Option<BalloonState>> {
        let rt = self.read_runtime_state()?;
        if rt.state != VmState::Running {
            return Ok(None);
        }
        let inst_id = if rt.instance_id.is_empty() {
            "default"
        } else {
            rt.instance_id.as_str()
        };
        if let Some(cached) = self.cached_balloon_state_for(inst_id).await {
            return Ok(Some(cached));
        }
        let cfg = self.load_config()?;
        let configured_mb = self
            .resolve_instance(&cfg, inst_id)
            .map(|i| i.memory_mb as u64)
            .unwrap_or(cfg.memory_mb as u64);
        let qmp = self.get_ready_qmp(&rt).await?;
        let actual_bytes = qmp.query_balloon().await?;
        let actual_mb = actual_bytes / BYTES_PER_MIB;
        let state = BalloonState {
            configured_mb,
            actual_mb,
            reclaimed_mb: compute_reclaimed_mb(configured_mb, actual_mb),
        };
        let changed = {
            let mut sessions = self.sessions.lock().await;
            let session = sessions.entry(inst_id.to_string()).or_default();
            session.configured_memory_mb = configured_mb;
            let prev = session.last_balloon;
            session.last_balloon = Some(state);
            session.balloon_cache = Some((Instant::now(), state));
            prev != Some(state)
        };
        if changed {
            self.emit_event(VmEventKind::Balloon);
        }
        Ok(Some(state))
    }

    /// Inflate or deflate guest `virtio-balloon-pci` devices across all running VMs for idle reclaim.
    pub async fn set_idle_reclaim(&self, idle: bool) -> CoreResult<Option<BalloonState>> {
        let cfg = self.load_config()?;
        let paths = self.effective_paths_for(&cfg);
        let ids: Vec<String> = if cfg.instances.is_empty() {
            vec![self.resolve_active_instance(&cfg).id]
        } else {
            cfg.instances.iter().map(|i| i.id.clone()).collect()
        };
        let mut last_result = None;
        for id in ids {
            let Ok(rt) = self.read_runtime_state_for(&cfg, &paths, &id) else {
                continue;
            };
            if rt.state != VmState::Running {
                continue;
            }
            if let Ok(res) = self.set_idle_reclaim_for_instance(&cfg, &rt, idle).await {
                last_result = res;
            }
        }
        Ok(last_result)
    }

    async fn set_idle_reclaim_for_instance(
        &self,
        cfg: &VmConfig,
        rt: &RuntimeState,
        idle: bool,
    ) -> CoreResult<Option<BalloonState>> {
        let inst_id = if rt.instance_id.is_empty() {
            "default"
        } else {
            rt.instance_id.as_str()
        };
        let configured_mb = {
            let mut sessions = self.sessions.lock().await;
            let session = sessions.entry(inst_id.to_string()).or_default();
            let fallback = self
                .resolve_instance(cfg, inst_id)
                .map(|i| i.memory_mb as u64)
                .unwrap_or(cfg.memory_mb as u64);
            if session.configured_memory_mb == 0 {
                session.configured_memory_mb = fallback;
            }
            if !idle
                && !session.idle_reclaim_active
                && let Some((_, cached)) = session.balloon_cache
                && cached.reclaimed_mb == 0
            {
                return Ok(Some(cached));
            }
            session.configured_memory_mb
        };

        let target_mb = if idle {
            let _ = self.balloon_state().await;
            let hz = self.guest_health_for_runtime(rt).await?;
            compute_idle_balloon_target_mb(configured_mb, hz.ram_used_mb)
        } else {
            configured_mb
        };

        let qmp = self.get_ready_qmp(rt).await?;
        qmp.balloon(target_mb * BYTES_PER_MIB).await?;
        let requested = BalloonState {
            configured_mb,
            actual_mb: target_mb,
            reclaimed_mb: compute_reclaimed_mb(configured_mb, target_mb),
        };
        {
            let mut sessions = self.sessions.lock().await;
            let session = sessions.entry(inst_id.to_string()).or_default();
            session.configured_memory_mb = configured_mb;
            session.idle_reclaim_active = idle;
            session.balloon_cache = None;
            session.last_balloon = Some(requested);
        }
        self.emit_event(VmEventKind::Balloon);
        Ok(Some(requested))
    }

    /// Fetch live `HealthSnapshot` from Guest Agent, computing RX/TX bytes-per-second deltas.
    pub async fn guest_health(&self) -> CoreResult<HealthSnapshot> {
        let rt = self.read_runtime_state()?;
        self.guest_health_for_runtime(&rt).await
    }

    /// Reconcile runtime status for a specific VM instance.
    pub async fn status_for_instance(
        &self,
        cfg: &VmConfig,
        paths: &AppPaths,
        instance_id: &str,
    ) -> CoreResult<RuntimeState> {
        let mut rt = self.read_runtime_state_for(cfg, paths, instance_id)?;
        let mut died = false;

        {
            let mut sessions = self.sessions.lock().await;
            if let Some(session) = sessions.get_mut(instance_id) {
                if let Some(ref mut child) = session.child {
                    if let Ok(Some(_exit_status)) = child.try_wait() {
                        session.child = None;
                        session.job = None;
                        session.qmp = None;
                        session.cached_agent = None;
                        session.last_net_sample = None;
                        session.balloon_cache = None;
                        session.last_balloon = None;
                        session.channel_health = None;
                        session.idle_reclaim_active = false;
                        abort_background_tasks(session);
                        died = true;
                    }
                } else if rt.state.is_active() {
                    match rt.qemu_pid {
                        Some(pid) if is_pid_alive(pid) => {}
                        _ => {
                            session.cached_agent = None;
                            session.last_net_sample = None;
                            session.balloon_cache = None;
                            session.last_balloon = None;
                            session.channel_health = None;
                            session.idle_reclaim_active = false;
                            abort_background_tasks(session);
                            died = true;
                        }
                    }
                }
            } else if rt.state.is_active() {
                match rt.qemu_pid {
                    Some(pid) if is_pid_alive(pid) => {}
                    _ => {
                        died = true;
                    }
                }
            }
        }

        if died {
            self.set_instance_channel(instance_id, None);
            self.lan_hub.leave_all_for(instance_id).await;
            rt.state = VmState::Stopped;
            rt.qemu_pid = None;
            rt.agent_token = None;
            rt.qmp_port = None;
            rt.agent_port = None;
            rt.ssh_port = None;
            rt.novnc_port = None;
            rt.rdp_port = None;
            rt.agent_channel_port = None;
            rt.boot_ms = None;
            let _ = fs::remove_file(paths.instance_fw_cfg_file(instance_id));
            let _ = fs::remove_file(paths.instance_qemu_pid_file(instance_id));
            let _ = self.persist_runtime_state(paths, &rt);
        }

        Ok(rt)
    }

    /// Reconcile runtime status using an already-loaded `VmConfig` and `AppPaths` to avoid extra disk I/O.
    pub async fn status_with(&self, cfg: &VmConfig, paths: &AppPaths) -> CoreResult<RuntimeState> {
        let inst = self.resolve_active_instance(cfg);
        self.status_for_instance(cfg, paths, &inst.id).await
    }

    /// Reconcile all configured VM instances, returning `(instance_id -> VmState, live_qemu_pids)`.
    pub async fn all_instance_states(
        &self,
        cfg: &VmConfig,
        paths: &AppPaths,
    ) -> (HashMap<String, VmState>, Vec<u32>) {
        let mut states = HashMap::new();
        let mut pids = Vec::new();
        let ids: Vec<String> = if cfg.instances.is_empty() {
            vec![self.resolve_active_instance(cfg).id]
        } else {
            cfg.instances.iter().map(|i| i.id.clone()).collect()
        };
        for id in ids {
            if let Ok(rt) = self.status_for_instance(cfg, paths, &id).await {
                if rt.state.is_active()
                    && let Some(pid) = rt.qemu_pid
                {
                    pids.push(pid);
                }
                states.insert(id, rt.state);
            }
        }
        (states, pids)
    }

    /// Migrate heavy storage (`images/`, `vm/`, `downloads/`) to a new directory while all VMs are stopped,
    /// and rebase `system.qcow2` to a relative `../images/<backing_filename>` reference.
    pub async fn migrate_storage_dir(&self, new_dir: &Path) -> CoreResult<VmConfig> {
        let _storage_guard = self.storage_lock.write().await;
        let _inst_guard = self.acquire_transient_lock()?;

        let cfg = self.load_config()?;
        let old_paths = resolve_paths_with_config(&self.base_paths, &cfg);
        let (states, _) = self.all_instance_states(&cfg, &old_paths).await;
        if let Some((_, active_state)) = states.iter().find(|(_, st)| st.is_active()) {
            return Err(CoreError::InvalidStateTransition {
                from: *active_state,
                to: VmState::Resetting,
                action: "migrate_storage_dir requires all VMs to be stopped".into(),
            });
        }
        let new_dir_owned = new_dir.to_path_buf();
        let old_paths_clone = old_paths.clone();
        let migrated = tokio::task::spawn_blocking(move || {
            old_paths_clone.stage_migrate_storage_dir(&new_dir_owned)
        })
        .await
        .map_err(|e| CoreError::Other(format!("migration task failed: {e}")))??;

        // Inspect existing backing-filename via qemu-img info before rebasing (and skip same-dir overlays).
        if let Some(qemu_img) = migrated.qemu_img_binary() {
            for vm_dir in migrated.all_instance_vm_dirs() {
                let sys_disk = vm_dir.join("system.qcow2");
                if !sys_disk.is_file() {
                    continue;
                }
                let is_nested = vm_dir != migrated.vm_dir();
                let qemu_img_clone = qemu_img.clone();
                let disk_for_info = sys_disk.clone();
                let actual_backing = tokio::task::spawn_blocking(move || {
                    inspect_qcow2_backing_filename(&qemu_img_clone, &disk_for_info)
                })
                .await
                .ok()
                .flatten();

                if let Some(ref existing) = actual_backing
                    && !existing.contains("images/")
                    && !existing.contains("images\\")
                {
                    continue;
                }

                let backing_fname = actual_backing
                    .and_then(|b| {
                        Path::new(&b)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .map(ToOwned::to_owned)
                    })
                    .filter(|fname| migrated.images_dir().join(fname).is_file())
                    .or_else(|| {
                        let dir_name = vm_dir
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("default");
                        let matched_inst = if vm_dir == migrated.vm_dir() {
                            cfg.instances.iter().find(|i| i.id == "default")
                        } else {
                            cfg.instances.iter().find(|i| i.id == dir_name)
                        };
                        let prebuilt_tier = match matched_inst {
                            Some(i) if i.legacy_prebuilt => Some(i.tier),
                            Some(_) => None,
                            None => Some(cfg.tier),
                        };
                        prebuilt_tier
                            .and_then(|t| find_local_tier_image(&migrated, t))
                            .and_then(|p| {
                                p.file_name()
                                    .and_then(|s| s.to_str())
                                    .map(ToOwned::to_owned)
                            })
                    });

                if let Some(fname_owned) = backing_fname {
                    let qemu_img_clone = qemu_img.clone();
                    tokio::task::spawn_blocking(move || {
                        rebase_system_overlay_relative(
                            &qemu_img_clone,
                            &sys_disk,
                            &fname_owned,
                            is_nested,
                        )
                    })
                    .await
                    .map_err(|e| CoreError::DiskImageError(format!("rebase task failed: {e}")))??;
                }
            }
        }

        let new_storage_str = migrated
            .custom_storage_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let saved = self.mutate_config(|cfg_mut| {
            cfg_mut.storage_dir = new_storage_str;
            Ok(())
        })?;
        let migrated_cleanup = migrated.clone();
        let _ = tokio::task::spawn_blocking(move || {
            old_paths.cleanup_migrated_storage_source(&migrated_cleanup)
        })
        .await;
        let _ = append_event(
            &self.base_paths,
            "info",
            "storage",
            "migrated storage directory",
            serde_json::json!({ "new_dir": new_dir.display().to_string() }),
        );
        Ok(saved)
    }

    /// Download an image tier from `images-manifest.json` with progress callback.
    ///
    /// Automatically downloads and SHA-256-verifies any required backing layer (`debian13-base`)
    /// first before downloading an incremental `desktop` layer.
    pub async fn fetch_image<F>(
        &self,
        tier: ImageTier,
        manifest_path: Option<&Path>,
        on_progress: F,
    ) -> CoreResult<ImageStatusSnapshot>
    where
        F: FnMut(crate::arch::DownloadProgress) + Send,
    {
        self.fetch_image_with_proxy(tier, manifest_path, None, None, on_progress)
            .await
    }

    /// Download an image tier with explicit direct/proxy selection.
    pub async fn fetch_image_with_proxy<F>(
        &self,
        tier: ImageTier,
        manifest_path: Option<&Path>,
        use_proxy: Option<bool>,
        proxy_port: Option<u16>,
        mut on_progress: F,
    ) -> CoreResult<ImageStatusSnapshot>
    where
        F: FnMut(crate::arch::DownloadProgress) + Send,
    {
        let _storage_guard = self.storage_lock.read().await;
        let _prov_guard = self.provision_lock.lock().await;
        let _inst_guard = self.acquire_transient_lock()?;

        let cfg = self.load_config()?;
        let effective_use_proxy = use_proxy.unwrap_or(cfg.download_use_proxy);
        let effective_proxy_port = if effective_use_proxy {
            proxy_port.or(cfg.host_proxy_port).filter(|&p| p > 0)
        } else {
            None
        };
        if effective_use_proxy && effective_proxy_port.is_none() {
            return Err(CoreError::ConfigError(
                "proxy download mode is enabled, but no valid host proxy port (1..=65535) is configured"
                    .into(),
            ));
        }

        let paths = resolve_paths_with_config(&self.base_paths, &cfg);
        let manifest_file = manifest_path
            .map(PathBuf::from)
            .or_else(|| find_images_manifest_for_paths(&paths))
            .ok_or_else(|| {
                CoreError::DownloadError("images-manifest.json not found".to_string())
            })?;
        let manifest = ImageManifest::load_from_file(&manifest_file)?;
        let entry = manifest.find_tier(tier).ok_or_else(|| {
            CoreError::DownloadError(format!("tier `{tier}` not found in manifest"))
        })?;

        if let Some(ref backing_filename) = entry.backing_file {
            let backing_entry = manifest
                .images
                .iter()
                .find(|img| &img.filename == backing_filename)
                .or_else(|| manifest.find_tier(ImageTier::Base))
                .ok_or_else(|| {
                    CoreError::DownloadError(format!(
                        "backing image `{backing_filename}` not found in manifest"
                    ))
                })?;
            download_image_with_proxy(
                &paths,
                backing_entry,
                effective_proxy_port,
                &mut on_progress,
            )
            .await?;
        } else if tier == ImageTier::Desktop
            && let Some(base_entry) = manifest.find_tier(ImageTier::Base)
        {
            download_image_with_proxy(&paths, base_entry, effective_proxy_port, &mut on_progress)
                .await?;
        }

        let downloaded_path =
            download_image_with_proxy(&paths, entry, effective_proxy_port, &mut on_progress)
                .await?;

        let mut returned_tier = cfg.tier;
        if let Some(qemu_img) = paths.qemu_img_binary()
            && !self
                .read_runtime_state()
                .map(|r| r.state.is_active())
                .unwrap_or(false)
        {
            let inst = self.resolve_active_instance(&cfg);
            if inst.legacy_prebuilt && inst.distro == DistroId::Debian13 {
                let sys_disk = paths.instance_system_disk(&inst.id);
                let home_disk = paths.instance_home_disk(&inst.id);
                create_system_overlay(&qemu_img, &downloaded_path, &sys_disk, cfg.system_disk_gb)?;
                create_home_disk(&qemu_img, &home_disk, cfg.home_disk_gb, false)?;
                let inst_id_owned = inst.id.clone();
                let updated = mutate_config(&self.base_paths, |updated_cfg| {
                    if updated_cfg.instances.is_empty() {
                        updated_cfg.instances.push(VmInstance {
                            id: inst_id_owned.clone(),
                            name: DistroId::Debian13.display_name().to_string(),
                            distro: DistroId::Debian13,
                            tier,
                            toolkits: if tier == ImageTier::Desktop {
                                vec![ToolkitId::NetCore, ToolkitId::PacketSec, ToolkitId::Desktop]
                            } else {
                                vec![ToolkitId::NetCore, ToolkitId::PacketSec]
                            },
                            custom_packages: vec![],
                            vcpus: updated_cfg.vcpus,
                            memory_mb: updated_cfg.memory_mb,
                            provisioned: true,
                            legacy_prebuilt: true,
                            created_at: Utc::now().to_rfc3339(),
                            guest_username: "tinsley".to_string(),
                            network: VmNetworkConfig::default(),
                        });
                        updated_cfg.active_instance_id = inst_id_owned;
                    } else if let Some(active) = updated_cfg.active_instance_mut() {
                        active.tier = tier;
                        active.legacy_prebuilt = true;
                        active.provisioned = true;
                    }
                    updated_cfg.tier = tier;
                    updated_cfg.setup_completed = true;
                    Ok(())
                })?;
                returned_tier = updated.tier;
            }
        }

        Ok(get_image_status(&paths, returned_tier))
    }

    /// Import a local `.qcow2` file offline with mandatory SHA-256 verification against either
    /// `expected_sha256` or `images-manifest.json`, returning `(ImageStatusSnapshot, sha256_hex)`.
    pub fn import_image_verified(
        &self,
        tier: ImageTier,
        source_file: &Path,
        expected_sha256: Option<&str>,
    ) -> CoreResult<(ImageStatusSnapshot, String)> {
        let _inst_guard = self.acquire_transient_lock()?;
        let cfg = self.load_config()?;
        let paths = resolve_paths_with_config(&self.base_paths, &cfg);

        let manifest_entry = find_images_manifest_for_paths(&paths)
            .and_then(|p| ImageManifest::load_from_file(&p).ok())
            .and_then(|m| m.find_tier(tier).cloned());

        let target_name = manifest_entry
            .as_ref()
            .map(|e| e.filename.clone())
            .unwrap_or_else(|| format!("{}-0.1.0.qcow2", tier.artifact_id()));

        let resolved_sha = expected_sha256
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| manifest_entry.as_ref().map(|e| e.sha256.clone()));

        let expected = match resolved_sha {
            Some(ref sha) if is_real_sha256(sha) => sha.as_str(),
            Some(other) => {
                return Err(CoreError::DownloadError(format!(
                    "cannot verify offline import for `{tier}`: invalid SHA-256 digest `{other}`"
                )));
            }
            None => {
                return Err(CoreError::DownloadError(format!(
                    "cannot verify offline import for `{tier}`: no SHA-256 provided and images-manifest.json not found"
                )));
            }
        };

        let (dst, actual_sha) =
            import_local_image(&paths, source_file, &target_name, Some(expected))?;
        let mut returned_tier = cfg.tier;
        if let Some(qemu_img) = paths.qemu_img_binary()
            && !self
                .read_runtime_state()
                .map(|r| r.state.is_active())
                .unwrap_or(false)
        {
            let inst = self.resolve_active_instance(&cfg);
            if inst.legacy_prebuilt && inst.distro == DistroId::Debian13 {
                let sys_disk = paths.instance_system_disk(&inst.id);
                let home_disk = paths.instance_home_disk(&inst.id);
                create_system_overlay(&qemu_img, &dst, &sys_disk, cfg.system_disk_gb)?;
                create_home_disk(&qemu_img, &home_disk, cfg.home_disk_gb, false)?;
                let inst_id_owned = inst.id.clone();
                let updated = mutate_config(&self.base_paths, |cfg_mut| {
                    if cfg_mut.instances.is_empty() {
                        cfg_mut.instances.push(VmInstance {
                            id: inst_id_owned.clone(),
                            name: DistroId::Debian13.display_name().to_string(),
                            distro: DistroId::Debian13,
                            tier,
                            toolkits: if tier == ImageTier::Desktop {
                                vec![ToolkitId::NetCore, ToolkitId::PacketSec, ToolkitId::Desktop]
                            } else {
                                vec![ToolkitId::NetCore, ToolkitId::PacketSec]
                            },
                            custom_packages: vec![],
                            vcpus: cfg_mut.vcpus,
                            memory_mb: cfg_mut.memory_mb,
                            provisioned: true,
                            legacy_prebuilt: true,
                            created_at: Utc::now().to_rfc3339(),
                            guest_username: "tinsley".to_string(),
                            network: VmNetworkConfig::default(),
                        });
                        cfg_mut.active_instance_id = inst_id_owned;
                    } else if let Some(active) = cfg_mut.active_instance_mut() {
                        active.tier = tier;
                        active.legacy_prebuilt = true;
                        active.provisioned = true;
                    }
                    cfg_mut.tier = tier;
                    cfg_mut.setup_completed = true;
                    Ok(())
                })?;
                returned_tier = updated.tier;
            }
        }
        Ok((get_image_status(&paths, returned_tier), actual_sha))
    }

    /// Backwards-compatible offline image import returning `ImageStatusSnapshot`.
    pub fn import_image(
        &self,
        tier: ImageTier,
        source_file: &Path,
        expected_sha256: Option<&str>,
    ) -> CoreResult<ImageStatusSnapshot> {
        let (snap, _) = self.import_image_verified(tier, source_file, expected_sha256)?;
        Ok(snap)
    }

    /// List configured port forwarding rules.
    pub fn list_port_forwards(&self) -> CoreResult<Vec<PortForwardRule>> {
        Ok(self.load_config()?.port_forwards)
    }

    /// Add or replace a dynamic port forwarding rule: validates IP & LAN safety, applies live via QMP
    /// if running, and persists to `config.json` and `runtime.json`.
    pub async fn add_port_forward(
        &self,
        mut rule: PortForwardRule,
        confirm_lan_exposure: bool,
    ) -> CoreResult<Vec<PortForwardRule>> {
        let ip = validate_bind_addr(&rule.bind_addr)?;
        rule.bind_addr = ip.to_string();

        if (!ip.is_loopback() || rule.is_lan_exposed()) && !confirm_lan_exposure {
            return Err(CoreError::LanExposureUnconfirmed {
                port: rule.host_port,
            });
        }

        let mut cfg = self.load_config()?;
        let rt = self.read_runtime_state()?;

        // If replacing an existing active rule on the same ID/host_port while running, remove old QMP rule first.
        let existing_match = cfg
            .port_forwards
            .iter()
            .find(|r| {
                r.id == rule.id
                    || (r.protocol == rule.protocol
                        && r.bind_addr == rule.bind_addr
                        && r.host_port == rule.host_port)
            })
            .cloned();

        if rt.state == VmState::Running {
            if let Some(ref prev) = existing_match
                && prev.enabled
            {
                let _ = self.apply_qmp_hostfwd_remove(&rt, prev).await;
            }
            if rule.enabled {
                self.apply_qmp_hostfwd_add(&rt, &rule).await?;
            }
        } else if rule.enabled {
            check_host_port_available(rule.protocol, &rule.bind_addr, rule.host_port)?;
        }

        upsert_port_forward(&mut cfg, rule.clone(), confirm_lan_exposure)?;
        let rule_clone = rule;
        let saved = self.mutate_config(|cfg_mut| {
            upsert_port_forward(cfg_mut, rule_clone, confirm_lan_exposure)
        })?;

        if rt.state == VmState::Running {
            let paths = resolve_paths_with_config(&self.base_paths, &saved);
            let mut updated_rt = rt;
            updated_rt.active_forwards = saved
                .port_forwards
                .iter()
                .filter(|r| r.enabled)
                .cloned()
                .collect();
            let _ = self.persist_runtime_state(&paths, &updated_rt);
        }
        self.emit_event(VmEventKind::Runtime);

        Ok(saved.port_forwards)
    }

    /// Remove a port forwarding rule by ID: removes live via QMP if running, and updates `config.json`.
    pub async fn remove_port_forward(&self, id: &str) -> CoreResult<Vec<PortForwardRule>> {
        let cfg = self.load_config()?;
        let Some(rule) = cfg.port_forwards.iter().find(|r| r.id == id).cloned() else {
            return Ok(cfg.port_forwards);
        };

        let rt = self.read_runtime_state()?;
        if rt.state == VmState::Running && rule.enabled {
            self.apply_qmp_hostfwd_remove(&rt, &rule).await?;
        }

        let id_owned = id.to_string();
        let saved = self.mutate_config(|cfg_mut| {
            remove_config_pf(cfg_mut, &id_owned);
            Ok(())
        })?;

        if rt.state == VmState::Running {
            let paths = resolve_paths_with_config(&self.base_paths, &saved);
            let mut updated_rt = rt;
            updated_rt.active_forwards = saved
                .port_forwards
                .iter()
                .filter(|r| r.enabled)
                .cloned()
                .collect();
            let _ = self.persist_runtime_state(&paths, &updated_rt);
        }
        self.emit_event(VmEventKind::Runtime);

        Ok(saved.port_forwards)
    }

    /// Toggle a port forwarding rule's enabled flag live via QMP when running.
    pub async fn toggle_port_forward(
        &self,
        id: &str,
        enabled: bool,
    ) -> CoreResult<Vec<PortForwardRule>> {
        let cfg = self.load_config()?;
        let idx = cfg
            .port_forwards
            .iter()
            .position(|r| r.id == id)
            .ok_or_else(|| CoreError::ConfigError(format!("port forward `{id}` not found")))?;

        if cfg.port_forwards[idx].enabled == enabled {
            return Ok(cfg.port_forwards);
        }

        let rule_clone = cfg.port_forwards[idx].clone();
        let rt = self.read_runtime_state()?;
        if rt.state == VmState::Running {
            if enabled {
                self.apply_qmp_hostfwd_add(&rt, &rule_clone).await?;
            } else {
                self.apply_qmp_hostfwd_remove(&rt, &rule_clone).await?;
            }
        }
        let id_owned = id.to_string();
        let saved = self.mutate_config(|cfg_mut| {
            let Some(item) = cfg_mut.port_forwards.iter_mut().find(|r| r.id == id_owned) else {
                return Err(CoreError::ConfigError(format!(
                    "port forward `{id_owned}` not found"
                )));
            };
            item.enabled = enabled;
            Ok(())
        })?;

        if rt.state == VmState::Running {
            let paths = resolve_paths_with_config(&self.base_paths, &saved);
            let mut updated_rt = rt;
            updated_rt.active_forwards = saved
                .port_forwards
                .iter()
                .filter(|r| r.enabled)
                .cloned()
                .collect();
            let _ = self.persist_runtime_state(&paths, &updated_rt);
        }
        self.emit_event(VmEventKind::Runtime);

        Ok(saved.port_forwards)
    }

    /// Export a sanitized diagnostic zip archive.
    pub fn export_diagnostics(&self, dest_zip: &Path) -> CoreResult<String> {
        let paths = self.effective_paths()?;
        let doctor = run_doctor(&paths);
        export_diagnostic_bundle(&paths, dest_zip, Some(&doctor))
    }

    /// Start the active VM detached without binding to a process-scoped JobObject.
    pub async fn start_detached(&self) -> CoreResult<RuntimeState> {
        let active_id = self.active_instance_id_or_default();
        self.start_internal_for(&active_id, false).await
    }

    /// Start a specific VM instance bound to this process's `JobObject`.
    pub async fn start_instance(&self, instance_id: &str) -> CoreResult<RuntimeState> {
        self.start_internal_for(instance_id, true).await
    }

    /// Start a specific VM instance detached (for CLI multi-VM concurrent launches).
    pub async fn start_instance_detached(&self, instance_id: &str) -> CoreResult<RuntimeState> {
        self.start_internal_for(instance_id, false).await
    }

    async fn start_internal_for(
        &self,
        instance_id: &str,
        bind_job_object: bool,
    ) -> CoreResult<RuntimeState> {
        let _storage_guard = self.storage_lock.read().await;
        let inst_mutex = self.instance_lock(instance_id);
        let _vm_guard = inst_mutex.lock().await;
        let _inst_guard = self.acquire_transient_lock()?;

        let cfg = self.load_config()?;
        validate_config(&cfg)?;
        let paths = resolve_paths_with_config(&self.base_paths, &cfg);
        paths.ensure_dirs()?;
        let inst = self
            .resolve_instance(&cfg, instance_id)
            .ok_or_else(|| CoreError::ConfigError(format!("instance `{instance_id}` not found")))?;

        let current = self.status_for_instance(&cfg, &paths, &inst.id).await?;
        if current.state == VmState::Running {
            return Ok(current);
        }

        let doctor = run_doctor(&paths);
        if !doctor.passed {
            let blockers: Vec<String> = doctor
                .checks
                .iter()
                .filter(|c| c.blocking && c.status == crate::arch::CheckStatus::Fail)
                .map(|c| format!("{}: {}", c.id, c.message))
                .collect();
            return Err(CoreError::DoctorBlocked(blockers.join("; ")));
        }

        let qemu_bin = paths.qemu_system_binary().ok_or_else(|| {
            CoreError::QemuProcessError("qemu-system-x86_64 binary not found".into())
        })?;
        let qemu_img = paths
            .qemu_img_binary()
            .ok_or_else(|| CoreError::DiskImageError("qemu-img binary not found".into()))?;

        let sys_disk = paths.instance_system_disk(&inst.id);
        let prov_base = paths.instance_provisioned_base_disk(&inst.id);
        let home_disk = paths.instance_home_disk(&inst.id);
        let pid_file = paths.instance_qemu_pid_file(&inst.id);
        let serial_log = paths.instance_serial_log_file(&inst.id);

        if inst.legacy_prebuilt {
            let backing_image = find_local_tier_image(&paths, inst.tier).ok_or_else(|| {
                CoreError::DiskImageError(format!(
                    "unprovisioned raw cloud image cannot be booted directly; no prebuilt `{}` image found in {} — open Deploy Wizard to create and provision an instance",
                    inst.tier,
                    paths.images_dir().display()
                ))
            })?;
            if !sys_disk.is_file() {
                create_system_overlay(&qemu_img, &backing_image, &sys_disk, cfg.system_disk_gb)?;
            }
        } else {
            if !inst.provisioned {
                return Err(CoreError::DiskImageError(format!(
                    "unprovisioned instance `{}`; recreate it in Deploy Wizard",
                    inst.id
                )));
            }
            if !sys_disk.is_file() {
                if prov_base.is_file() {
                    create_local_qcow2_overlay(
                        &qemu_img,
                        "provisioned-base.qcow2",
                        &sys_disk,
                        cfg.system_disk_gb,
                    )?;
                } else {
                    return Err(CoreError::DiskImageError(format!(
                        "provisioned system disk missing for instance `{}`; recreate it in Deploy Wizard",
                        inst.id
                    )));
                }
            }
        }
        if !home_disk.is_file() {
            create_home_disk(&qemu_img, &home_disk, cfg.home_disk_gb, false)?;
        }
        if pid_file.is_file() {
            let _ = check_disk_image(&qemu_img, &sys_disk);
            let _ = check_disk_image(&qemu_img, &home_disk);
            let _ = fs::remove_file(&pid_file);
        }

        let mut excluded_ports: Vec<u16> = cfg
            .port_forwards
            .iter()
            .filter(|r| r.enabled)
            .map(|r| r.host_port)
            .collect();
        for other in &cfg.instances {
            if other.id == inst.id {
                continue;
            }
            if let Ok(other_rt) = self.read_runtime_state_for(&cfg, &paths, &other.id)
                && other_rt.state.is_active()
            {
                for p in [
                    other_rt.qmp_port,
                    other_rt.agent_port,
                    other_rt.ssh_port,
                    other_rt.novnc_port,
                    other_rt.rdp_port,
                    other_rt.agent_channel_port,
                ]
                .into_iter()
                .flatten()
                {
                    if !excluded_ports.contains(&p) {
                        excluded_ports.push(p);
                    }
                }
            }
        }
        let eph = allocate_distinct_ephemeral_ports("127.0.0.1", 6, &excluded_ports)?;
        let qmp_port = eph[0];
        let agent_port = eph[1];
        let ssh_port = eph[2];
        // Always allocate noVNC + RDP forwards so live post-boot Desktop toolkit installs work without reboot.
        let novnc_port = Some(eph[3]);
        let rdp_port = Some(eph[4]);
        let agent_channel_port = eph[5];

        let net_cfg = validate_vm_network_config(&inst.network).unwrap_or_default();
        let (
            primary_subnet,
            primary_ip,
            primary_gw,
            primary_dns,
            restrict_outbound,
            lan_nic,
            fw_lan,
        ) = match net_cfg.mode {
            NetworkMode::Nat => {
                let (gw, dns) =
                    derive_subnet_gateway_dns(&net_cfg.subnet_cidr).unwrap_or_else(|_| {
                        (SLIRP_HOST_GATEWAY_IP.to_string(), SLIRP_DNS_IP.to_string())
                    });
                (
                    net_cfg.subnet_cidr.clone(),
                    net_cfg.guest_ip.clone(),
                    gw,
                    dns,
                    false,
                    None,
                    (None, None, None),
                )
            }
            NetworkMode::Sandbox => {
                let (gw, dns) =
                    derive_subnet_gateway_dns(&net_cfg.subnet_cidr).unwrap_or_else(|_| {
                        (SLIRP_HOST_GATEWAY_IP.to_string(), SLIRP_DNS_IP.to_string())
                    });
                (
                    net_cfg.subnet_cidr.clone(),
                    net_cfg.guest_ip.clone(),
                    gw,
                    dns,
                    true,
                    None,
                    (None, None, None),
                )
            }
            NetworkMode::CustomLan => {
                let (lan_mac_bytes, lan_mac_str) = effective_lan_mac(&inst.id);
                let probe_udp = std::net::UdpSocket::bind("127.0.0.1:0").map_err(|e| {
                    CoreError::QemuProcessError(format!(
                        "failed to reserve local UDP port for LAN NIC: {e}"
                    ))
                })?;
                let local_port = probe_udp.local_addr()?.port();
                drop(probe_udp);
                let hub_port = self
                    .lan_hub
                    .join_segment(&net_cfg.lan_segment, &inst.id, local_port, lan_mac_bytes)
                    .await?;
                (
                    SLIRP_SUBNET_CIDR.to_string(),
                    SLIRP_GUEST_IP.to_string(),
                    SLIRP_HOST_GATEWAY_IP.to_string(),
                    SLIRP_DNS_IP.to_string(),
                    !net_cfg.allow_internet,
                    Some(QemuLanNic {
                        hub_port,
                        local_port,
                        mac_address: lan_mac_str.clone(),
                    }),
                    (
                        Some(net_cfg.subnet_cidr.clone()),
                        Some(net_cfg.guest_ip.clone()),
                        Some(lan_mac_str),
                    ),
                )
            }
        };
        let primary_mac = effective_primary_mac(&inst.id, &net_cfg);
        let fw_cfg_network = FwCfgNetwork {
            mode: net_cfg.mode,
            primary_subnet_cidr: primary_subnet.clone(),
            primary_ip: primary_ip.clone(),
            primary_gateway: primary_gw.clone(),
            primary_dns: primary_dns.clone(),
            primary_mac: primary_mac.clone(),
            lan_subnet_cidr: fw_lan.0,
            lan_ip: fw_lan.1.clone(),
            lan_mac: fw_lan.2,
        };

        let agent_token = generate_agent_token();
        let secrets = load_or_create_secrets(&paths)?;
        let guest_user = inst.effective_guest_username().to_string();
        let root_password = get_or_create_instance_root_password(&paths, &inst.id)?;
        let guest_hostname = derive_guest_hostname(&inst.name, "tinsley");
        let ssh_pub_keys = collect_ssh_public_keys(
            &paths,
            cfg.import_host_ssh_keys,
            &cfg.custom_ssh_public_keys,
        )?;
        if inst.id == cfg.active_instance_id {
            write_ssh_config(&paths, ssh_port, &guest_user)?;
        }

        let fw_cfg = FwCfgPayload {
            schema_version: 1,
            agent_token: agent_token.clone(),
            ssh_public_keys: ssh_pub_keys,
            hostname: guest_hostname,
            desktop_mode: cfg.default_desktop_mode,
            host_proxy_port: if restrict_outbound {
                None
            } else {
                cfg.host_proxy_port
            },
            auto_apt_mirror: !restrict_outbound && cfg.apt_mirror == "auto",
            vnc_password: Some(secrets.vnc_password),
            rdp_password: Some(secrets.rdp_password),
            guest_username: guest_user.clone(),
            root_password: Some(root_password),
            distro: inst.distro,
            network: Some(fw_cfg_network),
        };
        let fw_cfg_path = paths.instance_fw_cfg_file(&inst.id);
        atomic_write_json(&fw_cfg_path, &fw_cfg)?;
        restrict_file_to_current_user(&fw_cfg_path);

        let mut initial_forwards = vec![PortForwardRule {
            id: "sys-ssh".into(),
            name: "SSH".into(),
            protocol: Protocol::Tcp,
            bind_addr: "127.0.0.1".into(),
            host_port: ssh_port,
            guest_port: GUEST_SSH_PORT,
            auto_detected: false,
            enabled: true,
        }];
        if let Some(p) = novnc_port {
            initial_forwards.push(PortForwardRule {
                id: "sys-novnc".into(),
                name: "noVNC".into(),
                protocol: Protocol::Tcp,
                bind_addr: "127.0.0.1".into(),
                host_port: p,
                guest_port: GUEST_NOVNC_WS_PORT,
                auto_detected: false,
                enabled: true,
            });
        }
        if let Some(p) = rdp_port {
            initial_forwards.push(PortForwardRule {
                id: "sys-rdp".into(),
                name: "xrdp".into(),
                protocol: Protocol::Tcp,
                bind_addr: "127.0.0.1".into(),
                host_port: p,
                guest_port: GUEST_XRDP_PORT,
                auto_detected: false,
                enabled: true,
            });
        }

        let mut applied_user_forwards = Vec::new();
        for rule in &cfg.port_forwards {
            if rule.enabled
                && let Ok(ip) = validate_bind_addr(&rule.bind_addr)
            {
                let mut normalized = rule.clone();
                normalized.bind_addr = ip.to_string();
                if check_host_port_available(
                    normalized.protocol,
                    &normalized.bind_addr,
                    normalized.host_port,
                )
                .is_ok()
                {
                    initial_forwards.push(normalized.clone());
                    applied_user_forwards.push(normalized);
                }
            }
        }

        let active_accel = cfg.accel.resolve(doctor.whpx_available);
        let initial_direct_boot = if cfg.fast_boot {
            load_valid_direct_boot(&paths, &inst.id).map(|(db, _)| db)
        } else {
            None
        };
        let mut attempt_mode = if initial_direct_boot.is_some() {
            BootMode::Direct
        } else {
            BootMode::Firmware
        };
        let mut attempt_direct_boot = initial_direct_boot;

        let mut starting_state = RuntimeState {
            state: VmState::Starting,
            instance_id: inst.id.clone(),
            distro: inst.distro,
            tier: inst.tier,
            accel: active_accel,
            qemu_pid: None,
            agent_port: Some(agent_port),
            agent_token: Some(agent_token.clone()),
            novnc_port,
            rdp_port,
            ssh_port: Some(ssh_port),
            qmp_port: Some(qmp_port),
            started_at: Some(Utc::now().to_rfc3339()),
            error_message: None,
            provisioning_stage: None,
            active_forwards: applied_user_forwards,
            boot_mode: Some(attempt_mode),
            boot_ms: None,
            agent_channel_port: Some(agent_channel_port),
            network_mode: Some(net_cfg.mode),
            guest_ip: Some(primary_ip.clone()),
            lan_ip: fw_lan.1.clone(),
        };

        loop {
            let spec = QemuLaunchSpec {
                accel: active_accel,
                vcpus: inst.vcpus,
                memory_mb: inst.memory_mb,
                system_disk: sys_disk.clone(),
                home_disk: home_disk.clone(),
                fw_cfg_path: fw_cfg_path.clone(),
                serial_log: serial_log.clone(),
                pid_file: pid_file.clone(),
                qmp_port,
                agent_port,
                agent_channel_port,
                initial_forwards: initial_forwards.clone(),
                mac_address: primary_mac.clone(),
                direct_boot: attempt_direct_boot.clone(),
                subnet_cidr: primary_subnet.clone(),
                gateway_ip: primary_gw.clone(),
                dns_ip: primary_dns.clone(),
                guest_ip: primary_ip.clone(),
                restrict_outbound,
                lan_nic: lan_nic.clone(),
            };
            let args = build_qemu_args(&spec);

            starting_state.boot_mode = Some(attempt_mode);
            starting_state.boot_ms = None;
            starting_state.qemu_pid = None;
            self.persist_runtime_state(&paths, &starting_state)?;

            let mut cmd = TokioCommand::new(&qemu_bin);
            cmd.args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            #[cfg(windows)]
            {
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }

            let spawn_started = Instant::now();
            let mut child = cmd
                .spawn()
                .map_err(|e| CoreError::QemuProcessError(format!("failed to spawn QEMU: {e}")))?;

            let job = if bind_job_object {
                match guard_tokio_child(&child) {
                    Ok(j) => Some(j),
                    Err(err) => {
                        let _ = child.kill().await;
                        self.record_boot_failure(&paths, &mut starting_state, err.to_string());
                        return Err(err);
                    }
                }
            } else {
                None
            };

            let pid = child.id();
            starting_state.qemu_pid = pid;
            self.persist_runtime_state(&paths, &starting_state)?;

            let _ = append_event(
                &self.base_paths,
                "info",
                "vm",
                if bind_job_object {
                    "QEMU process spawned and bound to JobObject"
                } else {
                    "QEMU process spawned (detached CLI mode)"
                },
                serde_json::json!({
                    "pid": pid,
                    "qmp_port": qmp_port,
                    "agent_port": agent_port,
                    "agent_channel_port": agent_channel_port,
                    "accel": active_accel,
                    "boot_mode": attempt_mode,
                }),
            );

            let qmp_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), qmp_port);
            let qmp = match QmpClient::connect_with_retry(
                qmp_addr,
                Duration::from_secs(10),
                DEFAULT_QMP_COMMAND_TIMEOUT,
            )
            .await
            {
                Ok(client) => Arc::new(client),
                Err(err) => {
                    if let Some(ref j) = job {
                        let _ = j.terminate(1);
                    }
                    let _ = child.kill().await;
                    let exited = tokio::time::timeout(Duration::from_secs(8), child.wait()).await;
                    if exited.is_err() {
                        self.lan_hub.leave_all_for(&inst.id).await;
                        let msg =
                            format!("QEMU did not exit within 8s after QMP connect failure: {err}");
                        self.record_boot_failure(&paths, &mut starting_state, msg.clone());
                        return Err(CoreError::QemuProcessError(msg));
                    }
                    if decide_boot_fallback(attempt_mode, true) == Some(BootMode::Firmware) {
                        invalidate_boot_cache_as_bad(&paths, &inst.id);
                        let _ = append_event(
                            &self.base_paths,
                            "warn",
                            "vm",
                            "Direct kernel boot QMP connect failed; falling back to firmware boot",
                            serde_json::json!({ "instance_id": inst.id, "error": err.to_string() }),
                        );
                        attempt_mode = BootMode::Firmware;
                        attempt_direct_boot = None;
                        continue;
                    }
                    self.lan_hub.leave_all_for(&inst.id).await;
                    self.record_boot_failure(&paths, &mut starting_state, err.to_string());
                    return Err(err);
                }
            };

            // Poll guest Agent /v1/healthz until ready, failing fast if QEMU exits prematurely.
            let agent = AgentClient::new(agent_port, &agent_token)?;
            let ready_timeout = if attempt_mode == BootMode::Direct {
                DKB_BOOT_READY_TIMEOUT
            } else {
                AGENT_BOOT_READY_TIMEOUT
            };
            let deadline = Instant::now() + ready_timeout;
            let mut attempt_failure: Option<String> = None;

            while Instant::now() < deadline {
                if let Ok(Some(exit_status)) = child.try_wait() {
                    attempt_failure = Some(format!(
                        "QEMU exited prematurely during boot with status {exit_status}"
                    ));
                    break;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                let poll_cap = remaining.min(Duration::from_secs(5));
                if let Ok(Ok(hz)) = tokio::time::timeout(poll_cap, agent.healthz()).await
                    && hz.ready
                {
                    let boot_ms = spawn_started.elapsed().as_millis() as u64;
                    self.sync_embedded_agent_if_outdated(&agent, &guest_user)
                        .await;

                    let (raw_channel, mut rx) =
                        AgentChannel::spawn(agent_channel_port, agent_token.clone());
                    let channel = Arc::new(raw_channel);
                    let push_visible = self.push_visible.load(Ordering::SeqCst);
                    let is_active_focus = self.active_instance_id_or_default() == inst.id;
                    channel.set_rate(if push_visible && is_active_focus {
                        DEFAULT_HEALTH_INTERVAL_MS
                    } else {
                        0
                    });

                    let task_sessions = Arc::clone(&self.sessions);
                    let task_events = self.events_tx.clone();
                    let task_inst_id = inst.id.clone();
                    let channel_task = tokio::spawn(async move {
                        while let Some(frame) = rx.recv().await {
                            match frame {
                                GuestFrame::Health { data } => {
                                    let now = Instant::now();
                                    let mut map = task_sessions.lock().await;
                                    let guard = map.entry(task_inst_id.clone()).or_default();
                                    let (rx_bps, tx_bps) = match guard.last_net_sample {
                                        Some((prev_time, prev_rx, prev_tx)) => {
                                            let dt = now
                                                .duration_since(prev_time)
                                                .as_secs_f64()
                                                .max(0.1);
                                            let drx = data.network.rx_bytes.saturating_sub(prev_rx);
                                            let dtx = data.network.tx_bytes.saturating_sub(prev_tx);
                                            ((drx as f64 / dt) as u64, (dtx as f64 / dt) as u64)
                                        }
                                        None => (0, 0),
                                    };
                                    guard.last_net_sample =
                                        Some((now, data.network.rx_bytes, data.network.tx_bytes));
                                    let snap =
                                        HealthSnapshot::from_agent_wire(&data, rx_bps, tx_bps);
                                    guard.channel_health = Some((now, snap));
                                    drop(map);
                                    let _ = task_events.send(VmEventKind::Health);
                                }
                                GuestFrame::Event { .. } | GuestFrame::Hello { .. } => {
                                    let _ = task_events.send(VmEventKind::Health);
                                }
                                GuestFrame::Pong { .. } => {}
                            }
                        }
                    });

                    // Background post-boot maintenance: fastboot-v1 trim migration + DKB extraction.
                    // Never delays `Running`; JoinHandle is aborted on stop/start/reset/delete.
                    let bg_base_paths = self.base_paths.clone();
                    let bg_paths = paths.clone();
                    let bg_inst_id = inst.id.clone();
                    let bg_agent = agent.clone();
                    let bg_fast_boot = cfg.fast_boot;
                    let bg_guest_user = guest_user.clone();
                    let maintenance_task = tokio::spawn(async move {
                        run_post_boot_maintenance(
                            bg_base_paths,
                            bg_paths,
                            bg_inst_id,
                            bg_agent,
                            bg_fast_boot,
                            bg_guest_user,
                        )
                        .await;
                    });

                    self.set_instance_channel(&inst.id, Some(Arc::clone(&channel)));
                    {
                        let mut sessions = self.sessions.lock().await;
                        let session = sessions.entry(inst.id.clone()).or_default();
                        abort_background_tasks(session);
                        session.child = Some(child);
                        session.job = job;
                        session.qmp = Some(qmp);
                        session.configured_memory_mb = inst.memory_mb as u64;
                        session.balloon_cache = None;
                        session.last_balloon = None;
                        session.idle_reclaim_active = false;
                        session.channel_health = None;
                        session.push_visible = push_visible;
                        session.agent_channel = Some(channel);
                        session.channel_task = Some(channel_task);
                        session.maintenance_task = Some(maintenance_task);
                    }
                    starting_state.state = VmState::Running;
                    starting_state.boot_mode = Some(attempt_mode);
                    starting_state.boot_ms = Some(boot_ms);
                    self.persist_runtime_state(&paths, &starting_state)?;
                    let _ = append_event(
                        &self.base_paths,
                        "info",
                        "vm",
                        "Guest tinsley-agent ready",
                        serde_json::json!({
                            "uptime_sec": hz.uptime_sec,
                            "boot_mode": attempt_mode,
                            "boot_ms": boot_ms,
                        }),
                    );

                    return Ok(starting_state);
                }
                sleep(Duration::from_millis(200)).await;
            }

            // Terminate QEMU cleanly before fallback or returning error so no zombie holds disk locks.
            let _ = qmp.quit().await;
            if let Some(ref j) = job {
                let _ = j.terminate(1);
            }
            let _ = child.kill().await;
            let exited = tokio::time::timeout(Duration::from_secs(8), child.wait()).await;
            if exited.is_err() {
                self.lan_hub.leave_all_for(&inst.id).await;
                let msg = "QEMU did not exit within 8s during boot teardown; aborting fallback to avoid qcow2 lock race".to_string();
                let _ = append_event(
                    &self.base_paths,
                    "warn",
                    "vm",
                    &msg,
                    serde_json::json!({ "instance_id": inst.id }),
                );
                self.record_boot_failure(&paths, &mut starting_state, msg.clone());
                return Err(CoreError::QemuProcessError(msg));
            }

            let msg = attempt_failure.unwrap_or_else(|| {
                format!(
                    "VM booted but tinsley-agent did not become ready within {}s",
                    ready_timeout.as_secs()
                )
            });

            if decide_boot_fallback(attempt_mode, true) == Some(BootMode::Firmware) {
                invalidate_boot_cache_as_bad(&paths, &inst.id);
                let _ = append_event(
                    &self.base_paths,
                    "warn",
                    "vm",
                    "Direct kernel boot failed; falling back to firmware boot",
                    serde_json::json!({ "instance_id": inst.id, "reason": msg }),
                );
                attempt_mode = BootMode::Firmware;
                attempt_direct_boot = None;
                continue;
            }

            self.lan_hub.leave_all_for(&inst.id).await;
            self.record_boot_failure(&paths, &mut starting_state, msg.clone());
            return Err(CoreError::QemuProcessError(msg));
        }
    }

    /// Update the active instance's root password in `secrets.json`, and apply live inside the
    /// guest via `POST /v1/credentials/root` when the VM is currently `Running`.
    pub async fn update_root_password(&self, new_password: &str) -> CoreResult<()> {
        validate_password_secret(new_password)?;
        let cfg = self.load_config()?;
        let paths = resolve_paths_with_config(&self.base_paths, &cfg);
        let inst = self.resolve_active_instance(&cfg);
        if let Ok(rt) = self.status_with(&cfg, &paths).await
            && rt.state == VmState::Running
        {
            let agent = self.agent_client()?;
            agent.set_root_password(new_password).await?;
        }
        set_instance_root_password(&paths, &inst.id, new_password)?;
        Ok(())
    }

    /// Install Zsh + optional completion plugins inside the running guest, write `~/.zshrc`,
    /// and switch the guest user's login shell to `zsh`.
    pub async fn setup_zsh_shell(&self) -> CoreResult<ShellSetupResponse> {
        let agent = self.agent_client()?;
        agent.setup_zsh_shell().await
    }

    /// Search available packages inside the running guest's package manager (`apt` / `dnf`).
    pub async fn search_packages(
        &self,
        query: &str,
        limit: u16,
    ) -> CoreResult<PackageSearchResponse> {
        let agent = self.agent_client()?;
        agent.search_packages(query, limit).await
    }

    /// Hot-sync the embedded guest agent files into an already-provisioned VM when the host
    /// app carries a newer `EMBEDDED_AGENT_REV`. No-ops in ~15ms once synced.
    async fn sync_embedded_agent_if_outdated(&self, agent: &AgentClient, guest_username: &str) {
        let Ok(guest_username) = normalize_and_validate_guest_username(guest_username) else {
            return;
        };
        let rev_check = agent
            .exec(&ExecRequest {
                command: "cat /var/lib/tinsley/agent-rev 2>/dev/null || true".into(),
                cwd: None,
                timeout_sec: Some(5),
            })
            .await;
        let Ok(rev_res) = rev_check else {
            return;
        };
        if rev_res.stdout.trim() == EMBEDDED_AGENT_REV {
            return;
        }

        let mut files_map = serde_json::Map::new();
        for (name, content) in EMBEDDED_AGENT_FILES {
            files_map.insert(
                (*name).to_string(),
                serde_json::Value::String((*content).to_string()),
            );
        }
        let bundle = serde_json::json!({
            "rev": EMBEDDED_AGENT_REV,
            "service": EMBEDDED_AGENT_SERVICE,
            "files": files_map,
        });
        let Ok(payload) = serde_json::to_vec(&bundle) else {
            return;
        };
        if agent
            .upload_file(".tinsley-agent-sync.json", payload)
            .await
            .is_err()
        {
            return;
        }

        let apply_cmd = format!(
            r#"set -e
sudo python3 - '{guest_username}' <<'PY'
import json, os, pathlib, sys
user = sys.argv[1] if len(sys.argv) > 1 and sys.argv[1] else "tinsley"
p = pathlib.Path(f"/home/{{user}}/.tinsley-agent-sync.json")
d = json.loads(p.read_text(encoding="utf-8"))
def atomic_write(dst: pathlib.Path, txt: str) -> None:
    tmp = dst.with_name(dst.name + ".tinsley.tmp")
    with open(tmp, "w", encoding="utf-8") as fh:
        fh.write(txt)
        fh.flush()
        os.fsync(fh.fileno())
    os.replace(tmp, dst)
def fsync_dir(dir_path: pathlib.Path) -> None:
    fd = os.open(str(dir_path), os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)
root = pathlib.Path("/opt/tinsley-agent/tinsley_agent")
root.mkdir(parents=True, exist_ok=True)
for name, content in d["files"].items():
    atomic_write(root / name, content)
fsync_dir(root)
svc = pathlib.Path("/etc/systemd/system/tinsley-agent.service")
atomic_write(svc, d["service"])
fsync_dir(svc.parent)
sv = pathlib.Path("/var/lib/tinsley")
sv.mkdir(parents=True, exist_ok=True)
atomic_write(sv / "agent-rev", d["rev"] + "\n")
fsync_dir(sv)
p.unlink(missing_ok=True)
PY
sudo sync && sudo systemctl daemon-reload && (sudo systemd-run --unit=tinsley-agent-sync-reload --no-block sh -c 'sleep 0.3; systemctl restart tinsley-agent.service' >/dev/null 2>&1 || sudo nohup sh -c 'sleep 0.3; systemctl restart tinsley-agent.service' >/dev/null 2>&1 &)"#
        );
        let Ok(apply_res) = agent
            .exec(&ExecRequest {
                command: apply_cmd,
                cwd: None,
                timeout_sec: Some(15),
            })
            .await
        else {
            return;
        };
        if apply_res.exit_code != 0 {
            return;
        }

        sleep(Duration::from_millis(700)).await;
        let reload_deadline = Instant::now() + Duration::from_secs(12);
        while Instant::now() < reload_deadline {
            if let Ok(hz) = agent.healthz().await
                && hz.ready
            {
                let _ = append_event(
                    &self.base_paths,
                    "info",
                    "vm",
                    "Hot-synced embedded guest agent to latest revision",
                    serde_json::json!({ "rev": EMBEDDED_AGENT_REV }),
                );
                return;
            }
            sleep(Duration::from_millis(200)).await;
        }
    }

    fn record_boot_failure(&self, paths: &AppPaths, rt: &mut RuntimeState, msg: String) {
        let id = if rt.instance_id.is_empty() {
            "default"
        } else {
            rt.instance_id.as_str()
        };
        let _ = fs::remove_file(paths.instance_fw_cfg_file(id));
        let _ = fs::remove_file(paths.instance_qemu_pid_file(id));
        rt.state = VmState::Error;
        rt.qemu_pid = None;
        rt.agent_token = None;
        rt.qmp_port = None;
        rt.agent_port = None;
        rt.ssh_port = None;
        rt.novnc_port = None;
        rt.rdp_port = None;
        rt.agent_channel_port = None;
        rt.boot_ms = None;
        rt.error_message = Some(msg);
        let _ = self.persist_runtime_state(paths, rt);
    }

    async fn get_ready_qmp(&self, rt: &RuntimeState) -> CoreResult<Arc<QmpClient>> {
        let inst_id = if rt.instance_id.is_empty() {
            "default"
        } else {
            rt.instance_id.as_str()
        };
        let existing = {
            let sessions = self.sessions.lock().await;
            sessions.get(inst_id).and_then(|s| s.qmp.clone())
        };
        if let Some(qmp) = existing {
            if qmp.state().await == QmpSessionState::Ready {
                return Ok(qmp);
            }
            let mut sessions = self.sessions.lock().await;
            if let Some(session) = sessions.get_mut(inst_id)
                && session.qmp.as_ref().is_some_and(|c| Arc::ptr_eq(c, &qmp))
            {
                session.qmp = None;
            }
        }
        let qmp_port = rt
            .qmp_port
            .ok_or_else(|| CoreError::QmpError("no active QMP port found for running VM".into()))?;
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), qmp_port);
        let qmp = Arc::new(QmpClient::connect(addr, DEFAULT_QMP_COMMAND_TIMEOUT).await?);
        let mut sessions = self.sessions.lock().await;
        sessions.entry(inst_id.to_string()).or_default().qmp = Some(Arc::clone(&qmp));
        Ok(qmp)
    }

    async fn apply_qmp_hostfwd_add(
        &self,
        rt: &RuntimeState,
        rule: &PortForwardRule,
    ) -> CoreResult<()> {
        let qmp = self.get_ready_qmp(rt).await?;
        let guest_ip = rt
            .guest_ip
            .as_deref()
            .filter(|ip| !ip.trim().is_empty() && *ip != SLIRP_GUEST_IP)
            .unwrap_or("");
        qmp.hostfwd_add_for_guest(rule, guest_ip).await
    }

    async fn apply_qmp_hostfwd_remove(
        &self,
        rt: &RuntimeState,
        rule: &PortForwardRule,
    ) -> CoreResult<()> {
        let qmp = self.get_ready_qmp(rt).await?;
        qmp.hostfwd_remove(rule).await
    }
    /// Gracefully stop a specific VM instance without affecting other running VMs.
    pub async fn stop_instance(&self, instance_id: &str) -> CoreResult<RuntimeState> {
        let _storage_guard = self.storage_lock.read().await;
        let inst_mutex = self.instance_lock(instance_id);
        let _vm_guard = inst_mutex.lock().await;
        let _inst_guard = self.acquire_transient_lock()?;

        let cfg = self.load_config()?;
        let paths = self.effective_paths_for(&cfg);
        let mut rt = self.read_runtime_state_for(&cfg, &paths, instance_id)?;

        if rt.state == VmState::Stopped || rt.state == VmState::Uninitialized {
            self.lan_hub.leave_all_for(instance_id).await;
            return Ok(rt);
        }

        let detached_pid = rt.qemu_pid;
        rt.state = VmState::Stopping;
        self.persist_runtime_state(&paths, &rt)?;

        // Extract child/job/qmp out of `self.sessions` before long shutdown waits so UI polls never stall.
        let (mut qmp_opt, child_opt, job_opt) = {
            let mut sessions = self.sessions.lock().await;
            if let Some(mut session) = sessions.remove(instance_id) {
                abort_background_tasks(&mut session);
                (session.qmp.take(), session.child.take(), session.job.take())
            } else {
                (None, None, None)
            }
        };
        self.set_instance_channel(instance_id, None);
        self.lan_hub.leave_all_for(instance_id).await;

        if let Some(ref qmp) = qmp_opt
            && qmp.state().await != QmpSessionState::Ready
        {
            qmp_opt = None;
        }
        if qmp_opt.is_none()
            && let Some(qmp_port) = rt.qmp_port
        {
            let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), qmp_port);
            if let Ok(client) = QmpClient::connect(addr, DEFAULT_QMP_COMMAND_TIMEOUT).await {
                qmp_opt = Some(Arc::new(client));
            }
        }

        if let Some(ref qmp) = qmp_opt {
            let _ = qmp.system_powerdown().await;
        }

        // Wait up to 15 seconds for QEMU process exit
        if let Some(mut child) = child_opt {
            let exited = tokio::time::timeout(GRACEFUL_SHUTDOWN_TIMEOUT, child.wait()).await;
            if exited.is_err() {
                if let Some(ref qmp) = qmp_opt {
                    let _ = qmp.quit().await;
                }
                let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
                if let Some(ref job) = job_opt {
                    let _ = job.terminate(1);
                }
                let _ = child.kill().await;
            }
        } else {
            let deadline = Instant::now() + GRACEFUL_SHUTDOWN_TIMEOUT;
            let mut exited = detached_pid.is_none_or(|pid| !is_pid_alive(pid));
            while !exited && Instant::now() < deadline {
                sleep(Duration::from_millis(500)).await;
                if let Some(pid) = detached_pid
                    && !is_pid_alive(pid)
                {
                    exited = true;
                    break;
                }
            }
            if !exited {
                if let Some(ref qmp) = qmp_opt {
                    let _ = qmp.quit().await;
                }
                let quit_deadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < quit_deadline {
                    if detached_pid.is_none_or(|pid| !is_pid_alive(pid)) {
                        exited = true;
                        break;
                    }
                    sleep(Duration::from_millis(250)).await;
                }
                if !exited && let Some(pid) = detached_pid {
                    terminate_pid(pid);
                }
            }
        }

        let _ = fs::remove_file(paths.instance_fw_cfg_file(instance_id));
        let _ = fs::remove_file(paths.instance_qemu_pid_file(instance_id));
        rt.state = VmState::Stopped;
        rt.qemu_pid = None;
        rt.agent_token = None;
        rt.qmp_port = None;
        rt.agent_port = None;
        rt.ssh_port = None;
        rt.novnc_port = None;
        rt.rdp_port = None;
        rt.agent_channel_port = None;
        rt.boot_ms = None;
        rt.error_message = None;
        self.persist_runtime_state(&paths, &rt)?;

        let _ = append_event(
            &self.base_paths,
            "info",
            "vm",
            "VM stopped cleanly",
            serde_json::json!({ "instance_id": instance_id }),
        );

        Ok(rt)
    }

    /// Gracefully stop all currently running VM instances (used on app exit and `vm stop --all`).
    pub async fn stop_all(&self) {
        let mut ids: Vec<String> = {
            let sessions = self.sessions.lock().await;
            sessions.keys().cloned().collect()
        };
        if let Ok(cfg) = self.load_config() {
            let paths = self.effective_paths_for(&cfg);
            let (states, _) = self.all_instance_states(&cfg, &paths).await;
            for (id, st) in states {
                if st.is_active() && !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        for id in ids {
            let _ = self.stop_instance(&id).await;
        }
    }
}

#[async_trait]
impl VmLifecycle for VmManager {
    async fn status(&self) -> CoreResult<RuntimeState> {
        let cfg = self.load_config()?;
        let paths = self.effective_paths_for(&cfg);
        self.status_with(&cfg, &paths).await
    }

    async fn start(&self) -> CoreResult<RuntimeState> {
        let active_id = self.active_instance_id_or_default();
        self.start_internal_for(&active_id, true).await
    }

    async fn stop(&self) -> CoreResult<RuntimeState> {
        let active_id = self.active_instance_id_or_default();
        self.stop_instance(&active_id).await
    }

    async fn restart(&self) -> CoreResult<RuntimeState> {
        self.stop().await?;
        self.start().await
    }

    async fn reset(&self, mode: ResetMode) -> CoreResult<RuntimeState> {
        // Auto-stop running VM gracefully before resetting disks (prevents locked-file errors).
        {
            let pre_rt = self.status().await?;
            if pre_rt.state.is_active() {
                self.stop().await?;
            }
        }

        let (_storage_write, _storage_read) = if mode == ResetMode::Factory {
            (Some(self.storage_lock.write().await), None)
        } else {
            (None, Some(self.storage_lock.read().await))
        };
        let active_id_for_lock = self.active_instance_id_or_default();
        let inst_mutex = self.instance_lock(&active_id_for_lock);
        let _vm_guard = inst_mutex.lock().await;
        let _inst_guard = self.acquire_transient_lock()?;

        let cfg = self.load_config()?;
        let paths = resolve_paths_with_config(&self.base_paths, &cfg);
        let mut rt = self.status().await?;
        let inst = self.resolve_active_instance(&cfg);

        if rt.state.is_active() {
            return Err(CoreError::InvalidStateTransition {
                from: rt.state,
                to: VmState::Resetting,
                action: "VM must be stopped before resetting disks".into(),
            });
        }

        if !inst.legacy_prebuilt && mode == ResetMode::UpgradeDesktop {
            return Err(CoreError::ConfigError(
                "Cloud instances install desktop packages via `tinsley pkg install desktop` or the Toolkits UI instead of image reset"
                    .into(),
            ));
        }

        let target_tier = match mode {
            ResetMode::UpgradeDesktop => ImageTier::Desktop,
            ResetMode::SystemOnly | ResetMode::Factory => inst.tier,
        };

        let qemu_img = paths
            .qemu_img_binary()
            .ok_or_else(|| CoreError::DiskImageError("qemu-img binary not found".into()))?;

        let sys_disk = paths.instance_system_disk(&inst.id);
        let home_disk = paths.instance_home_disk(&inst.id);
        let prov_base = paths.instance_provisioned_base_disk(&inst.id);

        if inst.legacy_prebuilt {
            let backing_image = find_local_tier_image(&paths, target_tier).ok_or_else(|| {
                CoreError::DiskImageError(format!(
                    "prebuilt backing image for `{}` tier `{target_tier}` not found in {}",
                    inst.distro,
                    paths.images_dir().display()
                ))
            })?;
            rt.state = VmState::Resetting;
            self.persist_runtime_state(&paths, &rt)?;
            match mode {
                ResetMode::SystemOnly | ResetMode::UpgradeDesktop => {
                    create_system_overlay(
                        &qemu_img,
                        &backing_image,
                        &sys_disk,
                        cfg.system_disk_gb,
                    )?;
                    create_home_disk(&qemu_img, &home_disk, cfg.home_disk_gb, false)?;
                }
                ResetMode::Factory => {
                    create_system_overlay(
                        &qemu_img,
                        &backing_image,
                        &sys_disk,
                        cfg.system_disk_gb,
                    )?;
                    create_home_disk(&qemu_img, &home_disk, cfg.home_disk_gb, true)?;
                }
            }
        } else {
            if !prov_base.is_file() {
                return Err(CoreError::DiskImageError(format!(
                    "provisioned-base.qcow2 missing for cloud instance `{}`; recreate the instance via Wizard/CLI instead of resetting onto raw cloud image",
                    inst.id
                )));
            }
            rt.state = VmState::Resetting;
            self.persist_runtime_state(&paths, &rt)?;
            create_local_qcow2_overlay(
                &qemu_img,
                "provisioned-base.qcow2",
                &sys_disk,
                cfg.system_disk_gb,
            )?;
            create_home_disk(
                &qemu_img,
                &home_disk,
                cfg.home_disk_gb,
                mode == ResetMode::Factory,
            )?;
        }

        if mode == ResetMode::UpgradeDesktop {
            let new_vcpus = cfg.vcpus.max(ImageTier::Desktop.default_vcpus());
            let new_mem = cfg.memory_mb.max(ImageTier::Desktop.default_memory_mb());
            let inst_id_owned = inst.id.clone();
            self.mutate_config(|cfg_mut| {
                cfg_mut.tier = ImageTier::Desktop;
                cfg_mut.vcpus = new_vcpus;
                cfg_mut.memory_mb = new_mem;
                if let Some(active) = cfg_mut.instances.iter_mut().find(|i| i.id == inst_id_owned) {
                    active.tier = ImageTier::Desktop;
                    if !active.toolkits.contains(&ToolkitId::Desktop) {
                        active.toolkits.push(ToolkitId::Desktop);
                    }
                    active.vcpus = new_vcpus;
                    active.memory_mb = new_mem;
                }
                Ok(())
            })?;
            rt.tier = ImageTier::Desktop;
        }

        {
            let mut sessions = self.sessions.lock().await;
            if let Some(mut session) = sessions.remove(&inst.id) {
                abort_background_tasks(&mut session);
            }
        }
        self.set_instance_channel(&inst.id, None);
        self.lan_hub.leave_all_for(&inst.id).await;
        clear_boot_cache(&paths, &inst.id);
        rt.state = VmState::Stopped;
        rt.boot_mode = None;
        rt.boot_ms = None;
        rt.error_message = None;
        self.persist_runtime_state(&paths, &rt)?;

        let _ = append_event(
            &self.base_paths,
            "info",
            "vm",
            "VM disks reset",
            serde_json::json!({ "mode": mode }),
        );

        Ok(rt)
    }
}

// ---------------------------------------------------------------------------
// OS Process Liveness & Termination Helpers (for detached CLI lifecycle)
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn is_qemu_process_handle(handle: windows_sys::Win32::Foundation::HANDLE) -> bool {
    use windows_sys::Win32::System::Threading::QueryFullProcessImageNameW;
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) };
    if ok == 0 {
        return false;
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase();
    path.ends_with("qemu-system-x86_64.exe") || path.ends_with("qemu-system-x86_64")
}

#[cfg(windows)]
fn is_pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle == 0 {
        return false;
    }
    let mut exit_code: u32 = 0;
    let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
    let is_qemu = ok != 0 && exit_code == STILL_ACTIVE as u32 && is_qemu_process_handle(handle);
    unsafe {
        CloseHandle(handle);
    }
    is_qemu
}

#[cfg(target_os = "linux")]
fn is_pid_alive(pid: u32) -> bool {
    let cmdline_path = format!("/proc/{pid}/cmdline");
    let Ok(bytes) = fs::read(cmdline_path) else {
        return false;
    };
    let text = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
    text.contains("qemu-system-x86_64")
}

#[cfg(not(any(windows, target_os = "linux")))]
fn is_pid_alive(_pid: u32) -> bool {
    false
}

#[cfg(windows)]
fn terminate_pid(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, TerminateProcess,
    };

    let handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
            0,
            pid,
        )
    };
    if handle != 0 {
        unsafe {
            if is_qemu_process_handle(handle) {
                TerminateProcess(handle, 1);
            }
            CloseHandle(handle);
        }
    }
}

#[cfg(target_os = "linux")]
fn terminate_pid(pid: u32) {
    if is_pid_alive(pid) {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status();
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn terminate_pid(_pid: u32) {}

/// Incrementally read newly appended lines from `serial.log`, scrubbing ANSI escape codes and
/// secrets. Buffers trailing incomplete lines until a newline arrives unless `flush_partial` is
/// set (e.g. after QEMU exits).
fn read_new_serial_lines(path: &Path, offset: &mut u64, flush_partial: bool) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};

    let Ok(mut file) = fs::File::open(path) else {
        return Vec::new();
    };
    let Ok(meta) = file.metadata() else {
        return Vec::new();
    };
    let len = meta.len();
    if len < *offset {
        *offset = 0;
    }
    if len <= *offset {
        return Vec::new();
    }

    if file.seek(SeekFrom::Start(*offset)).is_err() {
        return Vec::new();
    }

    const MAX_CHUNK: usize = 64 * 1024;
    let to_read = ((len - *offset) as usize).min(MAX_CHUNK);
    let mut buf = vec![0u8; to_read];
    let Ok(n) = file.read(&mut buf) else {
        return Vec::new();
    };
    if n == 0 {
        return Vec::new();
    }
    buf.truncate(n);

    let consume_len = if flush_partial || n == MAX_CHUNK {
        n
    } else if let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') {
        last_nl + 1
    } else {
        return Vec::new();
    };

    *offset = offset.saturating_add(consume_len as u64);
    let text = String::from_utf8_lossy(&buf[..consume_len]);
    let cleaned = strip_ansi_and_control(&text);
    cleaned.lines().map(ToOwned::to_owned).collect()
}

/// Extract the latest concise APT/dpkg/DNF package activity line from guest serial output
/// so the provisioning progress bar reflects live download/unpack movement.
fn extract_live_provision_activity(lines: &[String]) -> Option<String> {
    for raw in lines.iter().rev() {
        let line = raw.trim();
        let body = if let Some((_, rhs)) = line.split_once("cloud-init[") {
            rhs.split_once("]:")
                .map(|(_, rest)| rest.trim())
                .unwrap_or(line)
        } else {
            line
        };
        if let Some(rest) = body.strip_prefix("Get:") {
            let parts: Vec<&str> = rest.split_whitespace().collect();
            if parts.len() >= 4 {
                let idx = parts[0];
                let pkg =
                    if parts.len() >= 5 && matches!(parts[3], "amd64" | "all" | "i386" | "arm64") {
                        parts[4]
                    } else {
                        parts[3]
                    };
                if let Some(bracket_start) = body.rfind('[') {
                    let size_part = &body[bracket_start..];
                    return Some(format!("Downloading #{idx}: {pkg} {size_part}"));
                }
                return Some(format!("Downloading #{idx}: {pkg}"));
            }
        }
        if let Some(rest) = body.strip_prefix("Unpacking ") {
            let pkg = rest.split_whitespace().next().unwrap_or(rest);
            return Some(format!("Unpacking {pkg}"));
        }
        if let Some(rest) = body.strip_prefix("Setting up ") {
            let pkg = rest.split_whitespace().next().unwrap_or(rest);
            return Some(format!("Configuring {pkg}"));
        }
        if let Some(rest) = body.strip_prefix("Fetched ") {
            return Some(format!("Fetched {rest}"));
        }
        if let Some((_, rhs)) = body.split_once("Installing       :") {
            let pkg = rhs.split_whitespace().next().unwrap_or(rhs.trim());
            if !pkg.is_empty() {
                return Some(format!("Installing {pkg}"));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn status_reconciles_dead_detached_pid_to_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        paths.ensure_dirs().unwrap();

        let stale_rt = RuntimeState {
            state: VmState::Running,
            qemu_pid: Some(999_999),
            agent_token: Some("stale-secret-token".into()),
            agent_port: Some(54321),
            ..Default::default()
        };
        atomic_write_json(&paths.runtime_state_file(), &stale_rt).unwrap();

        let mgr = VmManager::new(paths.clone());
        let reconciled = mgr.status().await.unwrap();
        assert_eq!(reconciled.state, VmState::Stopped);
        assert_eq!(reconciled.qemu_pid, None);
        assert_eq!(reconciled.agent_token, None);

        // agent_client must refuse to connect when VM is stopped
        assert!(mgr.agent_client().is_err());
    }

    #[tokio::test]
    async fn multi_instance_switch_and_delete_isolates_disks() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        paths.ensure_dirs().unwrap();

        let cfg = VmConfig {
            active_instance_id: "inst-a".into(),
            setup_completed: true,
            instances: vec![
                VmInstance {
                    id: "inst-a".into(),
                    name: "Debian Lab".into(),
                    distro: DistroId::Debian13,
                    tier: ImageTier::Base,
                    toolkits: vec![ToolkitId::NetCore],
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
                    id: "inst-b".into(),
                    name: "Ubuntu Lab".into(),
                    distro: DistroId::Ubuntu2404,
                    tier: ImageTier::Desktop,
                    toolkits: vec![ToolkitId::NetCore, ToolkitId::Desktop],
                    custom_packages: vec![],
                    vcpus: 4,
                    memory_mb: 3072,
                    provisioned: true,
                    legacy_prebuilt: false,
                    created_at: String::new(),
                    guest_username: "tinsley".into(),
                    network: VmNetworkConfig {
                        guest_ip: "10.0.2.16".into(),
                        ..VmNetworkConfig::default()
                    },
                },
            ],
            ..Default::default()
        };
        save_config(&paths, &cfg).unwrap();
        fs::create_dir_all(paths.instance_vm_dir("inst-b")).unwrap();
        fs::write(paths.instance_home_disk("inst-b"), b"ubuntu-home").unwrap();

        let mgr = VmManager::new(paths.clone());
        let switched = mgr.switch_instance("inst-b").await.unwrap();
        assert_eq!(switched.active_instance_id, "inst-b");
        assert_eq!(switched.vcpus, 4);
        assert_eq!(switched.tier, ImageTier::Desktop);

        let after_del = mgr.delete_instance("inst-b").await.unwrap();
        assert_eq!(after_del.active_instance_id, "inst-a");
        assert!(!paths.instance_vm_dir("inst-b").exists());
    }

    #[tokio::test]
    async fn update_instance_network_rejects_ip_collision_and_persists_valid_modes() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        paths.ensure_dirs().unwrap();
        let cfg = VmConfig {
            active_instance_id: "vm1".into(),
            setup_completed: true,
            instances: vec![
                VmInstance {
                    id: "vm1".into(),
                    name: "Primary".into(),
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
                    id: "vm2".into(),
                    name: "Target".into(),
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
            ],
            ..Default::default()
        };
        save_config(&paths, &cfg).unwrap();
        let mgr = VmManager::new(paths);

        // Collision rejected with error naming conflicting VM
        let err = mgr
            .update_instance_network(
                "vm2",
                VmNetworkConfig {
                    mode: NetworkMode::Nat,
                    subnet_cidr: "10.0.2.0/24".into(),
                    guest_ip: "10.0.2.15".into(),
                    ..VmNetworkConfig::default()
                },
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("Primary"), "unexpected error: {err}");

        // Valid Sandbox + CustomLan persisted cleanly
        let saved = mgr
            .update_instance_network(
                "vm2",
                VmNetworkConfig {
                    mode: NetworkMode::CustomLan,
                    subnet_cidr: "10.20.0.0/24".into(),
                    guest_ip: "10.20.0.25".into(),
                    lan_segment: "ctf-ring".into(),
                    allow_internet: true,
                    mac_address: String::new(),
                },
            )
            .await
            .unwrap();
        let vm2 = saved.instances.iter().find(|i| i.id == "vm2").unwrap();
        assert_eq!(vm2.network.mode, NetworkMode::CustomLan);
        assert_eq!(vm2.network.guest_ip, "10.20.0.25");
        assert_eq!(vm2.network.lan_segment, "ctf-ring");
        assert!(vm2.network.allow_internet);

        // Suggesting inside 10.20.0.0/24 skips .25 if occupied
        assert_eq!(
            mgr.suggest_guest_ip("10.20.0.0/24", None).unwrap(),
            "10.20.0.10"
        );
        assert_eq!(
            mgr.suggest_guest_ip("10.0.2.0/24", None).unwrap(),
            "10.0.2.16"
        );
    }

    #[tokio::test]
    async fn update_instance_network_refreshes_stopped_runtime_state() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        paths.ensure_dirs().unwrap();
        let cfg = VmConfig {
            active_instance_id: "vm1".into(),
            instances: vec![VmInstance {
                id: "vm1".into(),
                name: "Primary".into(),
                distro: DistroId::Debian13,
                tier: ImageTier::Base,
                toolkits: vec![ToolkitId::NetCore],
                vcpus: 2,
                memory_mb: 1536,
                provisioned: true,
                legacy_prebuilt: false,
                created_at: Utc::now().to_rfc3339(),
                guest_username: String::new(),
                custom_packages: Vec::new(),
                network: VmNetworkConfig {
                    mode: NetworkMode::Sandbox,
                    subnet_cidr: "10.0.2.0/24".into(),
                    guest_ip: "10.0.2.25".into(),
                    ..VmNetworkConfig::default()
                },
            }],
            ..Default::default()
        };
        save_config(&paths, &cfg).unwrap();
        let stale_rt = RuntimeState {
            state: VmState::Stopped,
            instance_id: "vm1".into(),
            distro: DistroId::Debian13,
            tier: ImageTier::Base,
            accel: cfg.accel,
            network_mode: Some(NetworkMode::Sandbox),
            guest_ip: Some("10.0.2.25".into()),
            lan_ip: None,
            ..Default::default()
        };
        atomic_write_json(&paths.instance_runtime_state_file("vm1"), &stale_rt).unwrap();

        let mgr = VmManager::new(paths.clone());
        let saved = mgr
            .update_instance_network(
                "vm1",
                VmNetworkConfig {
                    mode: NetworkMode::Nat,
                    subnet_cidr: "10.0.2.0/24".into(),
                    guest_ip: "10.0.2.15".into(),
                    ..VmNetworkConfig::default()
                },
            )
            .await
            .unwrap();

        let rt = mgr.read_runtime_state_for(&saved, &paths, "vm1").unwrap();
        assert_eq!(rt.network_mode, Some(NetworkMode::Nat));
        assert_eq!(rt.guest_ip.as_deref(), Some("10.0.2.15"));
        assert_eq!(rt.lan_ip, None);

        let disk_rt: RuntimeState = serde_json::from_str(
            &fs::read_to_string(paths.instance_runtime_state_file("vm1")).unwrap(),
        )
        .unwrap();
        assert_eq!(disk_rt.network_mode, Some(NetworkMode::Nat));
        assert_eq!(disk_rt.guest_ip.as_deref(), Some("10.0.2.15"));
    }

    #[test]
    fn config_cache_reuses_unchanged_file_and_invalidates_on_write() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        paths.ensure_dirs().unwrap();
        let mgr = VmManager::new(paths.clone());

        let mut initial = mgr.load_config().unwrap();
        initial.vcpus = 3;
        save_config(&paths, &initial).unwrap();

        let loaded1 = mgr.load_config().unwrap();
        assert_eq!(loaded1.vcpus, 3);

        // Mutating via VmManager refreshes cache immediately.
        mgr.mutate_config(|c| {
            c.vcpus = 4;
            Ok(())
        })
        .unwrap();
        let loaded2 = mgr.load_config().unwrap();
        assert_eq!(loaded2.vcpus, 4);

        // External disk write with different length/mtime invalidates cache.
        let mut ext = loaded2;
        ext.memory_mb = 4096;
        ext.host_proxy_port = Some(7890);
        save_config(&paths, &ext).unwrap();
        let loaded3 = mgr.load_config().unwrap();
        assert_eq!(loaded3.memory_mb, 4096);
        assert_eq!(loaded3.host_proxy_port, Some(7890));
    }

    #[tokio::test]
    async fn agent_client_cache_reuses_pool_and_resets_on_port_change() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        let mgr = VmManager::new(paths);

        let c1 = mgr.cached_agent_client_for(17700, "tok-a").await.unwrap();
        let c2 = mgr.cached_agent_client_for(17700, "tok-a").await.unwrap();
        assert_eq!(c1.agent_port(), c2.agent_port());
        assert_eq!(c1.token(), c2.token());

        let c3 = mgr.cached_agent_client_for(17701, "tok-b").await.unwrap();
        assert_eq!(c3.agent_port(), 17701);
        assert_eq!(c3.token(), "tok-b");
    }

    #[test]
    fn read_new_serial_lines_buffers_partial_lines_and_scrubs_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let serial = dir.path().join("serial.log");
        fs::write(
            &serial,
            b"\x1b[32m[ OK ]\x1b[0m cloud-init start\nBearer secret_tok_98765",
        )
        .unwrap();

        let mut offset = 0u64;
        let first = read_new_serial_lines(&serial, &mut offset, false);
        assert_eq!(first, vec!["[ OK ] cloud-init start".to_string()]);

        // Incomplete trailing line waits until flushed or terminated by newline.
        let second = read_new_serial_lines(&serial, &mut offset, false);
        assert!(second.is_empty());

        let flushed = read_new_serial_lines(&serial, &mut offset, true);
        assert_eq!(flushed, vec!["Bearer [REDACTED]".to_string()]);
    }

    #[test]
    fn tail_instance_serial_log_and_diagnose_failure_use_last_provision_log() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        paths.ensure_dirs().unwrap();
        fs::write(
            paths.last_provision_log_file(),
            "line 1\ncloud-init failed with mirror timeout\n",
        )
        .unwrap();

        let mgr = VmManager::new(paths);
        let tail = mgr.tail_instance_serial_log(20).unwrap();
        assert_eq!(tail.len(), 2);
        assert!(tail[1].contains("cloud-init failed"));

        let diag = mgr.diagnose_failure("NoCloud provisioning timed out after 20 minutes");
        assert_eq!(diag.code, "provision_timeout");
        assert!(
            diag.detail
                .as_deref()
                .unwrap_or("")
                .contains("cloud-init failed")
        );
    }

    #[tokio::test]
    async fn raw_cloud_image_alone_keeps_unprovisioned_default_uninitialized() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        paths.ensure_dirs().unwrap();
        fs::write(
            paths.images_dir().join("debian13-cloud-amd64.qcow2"),
            b"raw-cloud",
        )
        .unwrap();

        let mgr = VmManager::new(paths.clone());
        let rt = mgr.status().await.unwrap();
        assert_eq!(rt.state, VmState::Uninitialized);

        let stale = RuntimeState {
            state: VmState::Error,
            instance_id: "default".into(),
            error_message: Some(
                "VM booted but tinsley-agent did not become ready within 60s".into(),
            ),
            ..Default::default()
        };
        fs::create_dir_all(paths.instance_vm_dir("default")).unwrap();
        atomic_write_json(&paths.instance_runtime_state_file("default"), &stale).unwrap();
        let rt2 = mgr.status().await.unwrap();
        assert_eq!(rt2.state, VmState::Uninitialized);
    }

    #[test]
    fn extract_live_provision_activity_parses_apt_and_dpkg_lines() {
        let apt_lines = vec![
            "[ 12.1] cloud-init[584]: Get:147 https://mirrors.ustc.edu.cn/debian trixie/main amd64 libgtk-3-0t64 amd64 3.24.49-3 [2769 kB]".to_string(),
        ];
        assert_eq!(
            extract_live_provision_activity(&apt_lines).as_deref(),
            Some("Downloading #147: libgtk-3-0t64 [2769 kB]")
        );
        let dpkg_lines = vec![
            "[ 45.2] cloud-init[584]: Unpacking wireshark (4.4.0-1) ...".to_string(),
            "[ 46.0] cloud-init[584]: Setting up wireshark (4.4.0-1) ...".to_string(),
        ];
        assert_eq!(
            extract_live_provision_activity(&dpkg_lines).as_deref(),
            Some("Configuring wireshark")
        );
    }

    #[test]
    fn sanitize_kernel_cmdline_strips_boot_image_and_deduplicates_console() {
        let deb = "BOOT_IMAGE=/boot/vmlinuz-6.12.122+deb13-cloud-amd64 root=PARTUUID=fa6159d0-1def-4585-9286-ac4187b0fdcd ro console=tty0 console=ttyS0,115200n8 quiet";
        assert_eq!(
            sanitize_kernel_cmdline(deb),
            "root=PARTUUID=fa6159d0-1def-4585-9286-ac4187b0fdcd ro console=tty0 quiet console=ttyS0,115200"
        );

        let fedora =
            "BOOT_IMAGE=(hd0,gpt3)/vmlinuz-6.14 root=UUID=abcd rootflags=subvol=root ro rhgb quiet";
        assert_eq!(
            sanitize_kernel_cmdline(fedora),
            "root=UUID=abcd rootflags=subvol=root ro rhgb quiet console=ttyS0,115200"
        );

        let lvm = "root=/dev/mapper/vg0-root ro console=ttyS0 console=ttyS0,115200";
        assert_eq!(
            sanitize_kernel_cmdline(lvm),
            "root=/dev/mapper/vg0-root ro console=ttyS0,115200"
        );
    }

    #[test]
    fn boot_metadata_validation_and_kernel_upgrade_invalidation() {
        let sha_k = "a".repeat(64);
        let sha_i = "b".repeat(64);
        let valid_json = serde_json::json!({
            "schema": 1,
            "kernel_release": "6.12.122+deb13-cloud-amd64",
            "cmdline": "root=PARTUUID=abc ro console=ttyS0,115200",
            "vmlinuz_sha256": sha_k,
            "initrd_sha256": sha_i,
        })
        .to_string();

        let meta = parse_and_validate_boot_metadata(&valid_json).expect("valid boot.json");
        assert_eq!(meta.schema, 1);

        // Wrong schema or corrupt sha256 or empty fields rejected
        let bad_schema = valid_json.replace("\"schema\":1", "\"schema\":2");
        assert!(parse_and_validate_boot_metadata(&bad_schema).is_none());
        let bad_sha = valid_json.replace(&sha_k, "deadbeef");
        assert!(parse_and_validate_boot_metadata(&bad_sha).is_none());
        assert!(parse_and_validate_boot_metadata("{not json").is_none());

        // Missing cache -> Extract
        assert_eq!(
            decide_kernel_cache_action(
                None,
                "6.12.122+deb13-cloud-amd64",
                Some("6.12.122+deb13-cloud-amd64"),
                Some(&sha_k),
                Some(&sha_i),
            ),
            KernelCacheAction::Extract
        );

        // Matching cache -> Keep
        assert_eq!(
            decide_kernel_cache_action(
                Some(&meta),
                "6.12.122+deb13-cloud-amd64",
                Some("6.12.122+deb13-cloud-amd64"),
                Some(&sha_k),
                Some(&sha_i),
            ),
            KernelCacheAction::Keep
        );

        // Changed initrd sha256 -> Extract
        let new_i = "c".repeat(64);
        assert_eq!(
            decide_kernel_cache_action(
                Some(&meta),
                "6.12.122+deb13-cloud-amd64",
                Some("6.12.122+deb13-cloud-amd64"),
                Some(&sha_k),
                Some(&new_i),
            ),
            KernelCacheAction::Extract
        );

        // Running kernel differs from cached release -> Extract
        assert_eq!(
            decide_kernel_cache_action(
                Some(&meta),
                "6.12.130+deb13-cloud-amd64",
                Some("6.12.130+deb13-cloud-amd64"),
                Some(&sha_k),
                Some(&sha_i),
            ),
            KernelCacheAction::Extract
        );

        // Newer kernel installed in /boot than running kernel -> InvalidateForUpgrade
        assert_eq!(
            decide_kernel_cache_action(
                Some(&meta),
                "6.12.122+deb13-cloud-amd64",
                Some("6.12.130+deb13-cloud-amd64"),
                Some(&sha_k),
                Some(&sha_i),
            ),
            KernelCacheAction::InvalidateForUpgrade
        );

        // Corrupted file on disk renames boot.json -> boot.json.bad and returns None
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        fs::create_dir_all(paths.instance_boot_dir("default")).unwrap();
        fs::write(paths.instance_boot_kernel("default"), b"kernel-bytes").unwrap();
        fs::write(paths.instance_boot_initrd("default"), b"initrd-bytes").unwrap();
        let good_meta = BootMetadata {
            schema: 1,
            kernel_release: "6.12.122".into(),
            cmdline: "root=PARTUUID=abc ro console=ttyS0,115200".into(),
            vmlinuz_sha256: sha256_bytes_hex(b"kernel-bytes"),
            initrd_sha256: sha256_bytes_hex(b"initrd-bytes"),
        };
        atomic_write_json(&paths.instance_boot_metadata("default"), &good_meta).unwrap();
        assert!(load_valid_direct_boot(&paths, "default").is_some());

        // Corrupt vmlinuz bytes -> load_valid_direct_boot rejects & renames boot.json.bad
        fs::write(paths.instance_boot_kernel("default"), b"corrupted").unwrap();
        assert!(load_valid_direct_boot(&paths, "default").is_none());
        assert!(!paths.instance_boot_metadata("default").exists());
        assert!(paths.instance_boot_metadata_bad("default").is_file());
    }

    #[test]
    fn direct_boot_fallback_decision_matrix() {
        assert_eq!(
            decide_boot_fallback(BootMode::Direct, true),
            Some(BootMode::Firmware)
        );
        assert_eq!(decide_boot_fallback(BootMode::Direct, false), None);
        assert_eq!(decide_boot_fallback(BootMode::Firmware, true), None);
        assert_eq!(decide_boot_fallback(BootMode::Firmware, false), None);
    }

    #[test]
    fn balloon_clamp_math_and_memory_correction() {
        // Floor at 512 MB when guest usage is tiny
        assert_eq!(compute_idle_balloon_target_mb(3072, 120), 512);
        // Normal headroom: used + 256
        assert_eq!(compute_idle_balloon_target_mb(3072, 600), 856);
        // Never exceed configured memory
        assert_eq!(compute_idle_balloon_target_mb(1536, 1400), 1536);
        assert_eq!(compute_idle_balloon_target_mb(512, 500), 512);

        // Reclaimed calculation saturates at 0
        assert_eq!(compute_reclaimed_mb(3072, 1024), 2048);
        assert_eq!(compute_reclaimed_mb(1536, 1536), 0);
        assert_eq!(compute_reclaimed_mb(1536, 2048), 0);

        let mut health = HealthSnapshot {
            ready: true,
            cpu_percent: 1.0,
            ram_used_mb: 2500,
            ram_total_mb: 2914,
            disk_used_gb: 2.0,
            disk_total_gb: 32.0,
            uptime_secs: 60,
            rx_bytes: 0,
            tx_bytes: 0,
            rx_bps: 0,
            tx_bps: 0,
            desktop_mode: crate::arch::DesktopMode::None,
            desktop_running: false,
            capture_active: false,
            capture_file: None,
            primary_interface: "eth0".into(),
            distro: Some("debian13".into()),
            shell: None,
            listening_ports: vec![],
        };
        apply_balloon_memory_correction(
            &mut health,
            Some(BalloonState {
                configured_mb: 3072,
                actual_mb: 1024,
                reclaimed_mb: 2048,
            }),
        );
        assert_eq!(health.ram_used_mb, 452);

        // Saturates cleanly if reclaimed > reported used
        apply_balloon_memory_correction(
            &mut health,
            Some(BalloonState {
                configured_mb: 3072,
                actual_mb: 512,
                reclaimed_mb: 2560,
            }),
        );
        assert_eq!(health.ram_used_mb, 0);
    }

    #[tokio::test]
    async fn subscribe_receives_runtime_event_and_channel_health_cache_short_circuits() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        paths.ensure_dirs().unwrap();
        let mgr = VmManager::new(paths.clone());
        let mut rx = mgr.subscribe();

        let rt = RuntimeState {
            state: VmState::Running,
            instance_id: "default".into(),
            agent_port: Some(1),
            agent_token: Some("tok".into()),
            ..Default::default()
        };
        mgr.persist_runtime_state(&paths, &rt).unwrap();
        assert_eq!(rx.recv().await.unwrap(), VmEventKind::Runtime);

        // Populate fresh channel health + balloon cache -> guest_health_for_runtime avoids HTTP
        let snap = HealthSnapshot {
            ready: true,
            cpu_percent: 3.5,
            ram_used_mb: 1800,
            ram_total_mb: 3072,
            disk_used_gb: 3.0,
            disk_total_gb: 32.0,
            uptime_secs: 10,
            rx_bytes: 100,
            tx_bytes: 200,
            rx_bps: 10,
            tx_bps: 20,
            desktop_mode: crate::arch::DesktopMode::None,
            desktop_running: false,
            capture_active: false,
            capture_file: None,
            primary_interface: "eth0".into(),
            distro: Some("debian13".into()),
            shell: None,
            listening_ports: vec![],
        };
        {
            let mut sessions = mgr.sessions.lock().await;
            let session = sessions.entry("default".to_string()).or_default();
            session.channel_health = Some((Instant::now(), snap));
            session.balloon_cache = Some((
                Instant::now(),
                BalloonState {
                    configured_mb: 3072,
                    actual_mb: 2048,
                    reclaimed_mb: 1024,
                },
            ));
        }

        let got = mgr.guest_health_for_runtime(&rt).await.unwrap();
        assert_eq!(got.ram_used_mb, 776);
        assert_eq!(got.cpu_percent, 3.5);
    }

    #[tokio::test]
    async fn balloon_cache_expires_after_ttl() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        let mgr = VmManager::new(paths);

        let b = BalloonState {
            configured_mb: 3072,
            actual_mb: 1024,
            reclaimed_mb: 2048,
        };
        {
            let mut sessions = mgr.sessions.lock().await;
            sessions
                .entry("default".to_string())
                .or_default()
                .balloon_cache = Some((Instant::now(), b));
        }
        assert_eq!(mgr.cached_balloon_state_for("default").await, Some(b));

        {
            let mut sessions = mgr.sessions.lock().await;
            sessions
                .entry("default".to_string())
                .or_default()
                .balloon_cache = Some((
                Instant::now() - BALLOON_CACHE_MAX_AGE - Duration::from_millis(50),
                b,
            ));
        }
        assert_eq!(mgr.cached_balloon_state_for("default").await, None);
    }

    #[tokio::test]
    async fn subscribe_reports_lagged_on_slow_receiver() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        let mgr = VmManager::new(paths);
        let mut rx = mgr.subscribe();

        for _ in 0..(EVENT_CHANNEL_CAPACITY + 10) {
            mgr.emit_event(VmEventKind::Health);
        }

        assert!(matches!(
            rx.recv().await,
            Err(broadcast::error::RecvError::Lagged(10))
        ));
    }

    #[tokio::test]
    async fn push_active_is_false_without_authenticated_frame() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        let mgr = VmManager::new(paths);
        assert!(!mgr.push_active());

        // Bind a bare listener that accepts TCP without sending any guest frame.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (ch, _rx) = AgentChannel::spawn(port, "tok".into());
        mgr.set_instance_channel("default", Some(Arc::new(ch)));
        let (_sock, _) = listener.accept().await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        // Must remain false until a valid authenticated guest frame arrives.
        assert!(!mgr.push_active());
    }

    #[tokio::test]
    async fn stop_and_switch_do_not_block_behind_provisioning() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        let mgr = VmManager::new(paths.clone());

        mgr.mutate_config(|c| {
            c.setup_completed = true;
            c.active_instance_id = "vm1".to_string();
            c.instances = vec![
                VmInstance {
                    id: "vm1".to_string(),
                    name: "VM 1".to_string(),
                    distro: DistroId::Debian13,
                    tier: ImageTier::Base,
                    toolkits: vec![ToolkitId::NetCore],
                    custom_packages: vec![],
                    vcpus: 2,
                    memory_mb: 2048,
                    provisioned: true,
                    legacy_prebuilt: false,
                    created_at: Utc::now().to_rfc3339(),
                    guest_username: "tinsley".to_string(),
                    network: VmNetworkConfig::default(),
                },
                VmInstance {
                    id: "vm2".to_string(),
                    name: "VM 2".to_string(),
                    distro: DistroId::Kali,
                    tier: ImageTier::Base,
                    toolkits: vec![ToolkitId::NetCore],
                    custom_packages: vec![],
                    vcpus: 2,
                    memory_mb: 2048,
                    provisioned: true,
                    legacy_prebuilt: false,
                    created_at: Utc::now().to_rfc3339(),
                    guest_username: "tinsley".to_string(),
                    network: VmNetworkConfig::default(),
                },
            ];
            Ok(())
        })
        .unwrap();

        // Simulate an in-flight provisioning job holding both provision_lock and transient lock.
        let _storage_read = mgr.storage_lock.read().await;
        let _prov_guard = mgr.provision_lock.lock().await;
        let _transient_guard = mgr.acquire_transient_lock().unwrap();

        let stop_res = tokio::time::timeout(Duration::from_secs(2), mgr.stop_instance("vm1"))
            .await
            .expect("stop_instance must not block behind provisioning");
        assert!(stop_res.is_ok());

        let switch_res = tokio::time::timeout(Duration::from_secs(2), mgr.switch_instance("vm2"))
            .await
            .expect("switch_instance must not block behind provisioning");
        let saved = switch_res.expect("switch_instance should succeed");
        assert_eq!(saved.active_instance_id, "vm2");
    }

    #[test]
    fn dkb_stage_and_cleanup_commands_use_validated_guest_username() {
        let stage = build_dkb_stage_command(
            "tinsley-vm-debian-1",
            "/boot/vmlinuz-6.12.0",
            "/boot/initrd.img-6.12.0",
        )
        .unwrap();
        assert!(stage.contains("/home/tinsley-vm-debian-1/.tinsley-boot"));
        assert!(stage.contains("-o tinsley-vm-debian-1 -g tinsley-vm-debian-1"));
        assert!(!stage.contains("/home/tinsley/"));
        assert!(!stage.contains("-o tinsley -g tinsley"));

        let legacy_stage =
            build_dkb_stage_command("tinsley", "/boot/vmlinuz-6.12.0", "/boot/initrd.img-6.12.0")
                .unwrap();
        assert!(legacy_stage.contains("/home/tinsley/.tinsley-boot"));
        assert!(legacy_stage.contains("-o tinsley -g tinsley"));

        let cleanup = build_dkb_cleanup_command("tinsley-vm-debian-1").unwrap();
        assert_eq!(
            cleanup,
            "sudo rm -rf /home/tinsley-vm-debian-1/.tinsley-boot"
        );

        assert!(
            build_dkb_stage_command(
                "tinsley;id",
                "/boot/vmlinuz-6.12.0",
                "/boot/initrd.img-6.12.0"
            )
            .is_err()
        );
        assert!(build_dkb_cleanup_command("tinsley;id").is_err());
        assert!(
            build_dkb_stage_command("tinsley", "/etc/passwd", "/boot/initrd.img-6.12.0").is_err()
        );
        assert!(
            build_dkb_stage_command("tinsley", "/boot/../etc/shadow", "/boot/initrd.img-6.12.0")
                .is_err()
        );
    }
}
