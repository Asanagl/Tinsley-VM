use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime};

use chrono::Utc;
use tokio::process::{Child, Command as TokioCommand};
use tokio::sync::Mutex;
use tokio::time::sleep;

use crate::agent_client::AgentClient;
use crate::arch::{
    AgentTransport, CoreError, CoreResult, DistroId, DownloadPhase, DownloadProgress, ExecRequest,
    FwCfgPayload, GUEST_NOVNC_WS_PORT, GUEST_SSH_PORT, GUEST_XRDP_PORT, HealthSnapshot, ImageTier,
    PortForwardRule, Protocol, ResetMode, RuntimeState, ToolkitId, VmConfig, VmInstance,
    VmLifecycle, VmState, async_trait,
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
use crate::lock::InstanceLock;
use crate::paths::{AppPaths, sanitize_instance_id};
use crate::provisioner::{
    EMBEDDED_AGENT_FILES, EMBEDDED_AGENT_REV, EMBEDDED_AGENT_SERVICE, NoCloudSeedSpec,
    spawn_nocloud_seed_server,
};
use crate::qemu::{
    NoCloudBootConfig, QemuLaunchSpec, build_nocloud_qemu_args, build_qemu_args, check_disk_image,
    create_home_disk, create_local_qcow2_overlay, create_system_overlay,
    inspect_qcow2_backing_filename, rebase_system_overlay_relative,
};
use crate::qmp::{
    DEFAULT_QMP_COMMAND_TIMEOUT, QmpClient, QmpSessionState, allocate_distinct_ephemeral_ports,
    check_host_port_available,
};
use crate::secrets::{
    collect_ssh_public_keys, generate_agent_token, load_or_create_secrets,
    restrict_file_to_current_user, write_ssh_config,
};

const GRACEFUL_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(25);
const AGENT_BOOT_READY_TIMEOUT: Duration = Duration::from_secs(60);
const NOCLOUD_PROVISION_TIMEOUT: Duration = Duration::from_secs(1200);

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
}

#[derive(Default)]
struct LiveSession {
    child: Option<Child>,
    job: Option<JobObject>,
    qmp: Option<QmpClient>,
    last_net_sample: Option<(Instant, u64, u64)>,
    cached_agent: Option<(u16, String, AgentClient)>,
}

type CachedConfig = (Option<SystemTime>, u64, Instant, Arc<VmConfig>);
const CONFIG_CACHE_MAX_AGE: Duration = Duration::from_secs(5);

fn config_fingerprint(path: &Path) -> Option<(Option<SystemTime>, u64)> {
    fs::metadata(path)
        .ok()
        .map(|meta| (meta.modified().ok(), meta.len()))
}

/// High-level VM lifecycle and port-forwarding orchestrator shared by `ntscvm-cli` and Tauri v2.
pub struct VmManager {
    base_paths: AppPaths,
    lifecycle_lock: Mutex<()>,
    held_instance_lock: StdMutex<Option<InstanceLock>>,
    session: Mutex<LiveSession>,
    config_cache: StdMutex<Option<CachedConfig>>,
}

impl VmManager {
    pub fn discover() -> CoreResult<Self> {
        let base_paths = AppPaths::discover(None)?;
        Ok(Self::new(base_paths))
    }

    pub fn new(base_paths: AppPaths) -> Self {
        Self {
            base_paths,
            lifecycle_lock: Mutex::new(()),
            held_instance_lock: StdMutex::new(None),
            session: Mutex::new(LiveSession::default()),
            config_cache: StdMutex::new(None),
        }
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

    /// Acquire a transient `InstanceLock` for one-shot mutating CLI operations unless this
    /// `VmManager` already owns the process-wide `InstanceLock`.
    fn acquire_transient_lock(&self) -> CoreResult<Option<InstanceLock>> {
        let guard = self
            .held_instance_lock
            .lock()
            .map_err(|_| CoreError::Other("instance lock mutex poisoned".into()))?;
        if guard.is_some() {
            return Ok(None);
        }
        drop(guard);
        let lock = InstanceLock::acquire(&self.base_paths)?;
        Ok(Some(lock))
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
        let cfg = mutate_config(&self.base_paths, f)?;
        self.refresh_config_cache(&cfg);
        Ok(cfg)
    }

    /// Resolve effective `AppPaths` for an already-loaded `VmConfig`.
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
                vcpus: cfg.vcpus,
                memory_mb: cfg.memory_mb,
                provisioned: cfg.setup_completed,
                legacy_prebuilt: true,
                created_at: String::new(),
            })
    }

    pub fn list_instances(&self) -> CoreResult<Vec<VmInstance>> {
        Ok(self.load_config()?.instances)
    }

    /// Switch active VM instance (stops currently running VM gracefully first if needed).
    pub async fn switch_instance(&self, instance_id: &str) -> CoreResult<VmConfig> {
        let pre_rt = self.status().await?;
        if pre_rt.state.is_active() {
            self.stop().await?;
        }

        let _life_guard = self.lifecycle_lock.lock().await;
        let _inst_guard = self.acquire_transient_lock()?;

        mutate_config(&self.base_paths, |cfg| {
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
        })
    }

    /// Delete an instance and its isolated disk directory (`vm/<id>`).
    pub async fn delete_instance(&self, instance_id: &str) -> CoreResult<VmConfig> {
        let pre_rt = self.status().await?;
        if pre_rt.state.is_active() && pre_rt.instance_id == instance_id {
            self.stop().await?;
        }

        let _life_guard = self.lifecycle_lock.lock().await;
        let _inst_guard = self.acquire_transient_lock()?;

        let rt_now = self.status().await?;
        if rt_now.state.is_active() && rt_now.instance_id == instance_id {
            return Err(CoreError::InvalidStateTransition {
                from: rt_now.state,
                to: VmState::Stopped,
                action: "delete_instance: instance is still active".into(),
            });
        }

        let cfg_snapshot = self.load_config()?;
        if !cfg_snapshot.instances.iter().any(|i| i.id == instance_id) {
            return Err(CoreError::ConfigError(format!(
                "instance `{instance_id}` not found"
            )));
        }

        let paths = resolve_paths_with_config(&self.base_paths, &cfg_snapshot);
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
        } else if inst_dir.is_dir() {
            fs::remove_dir_all(&inst_dir)?;
        }

        mutate_config(&self.base_paths, |cfg| {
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
        })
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

        let pre_rt = self.status().await?;
        if pre_rt.state.is_active() {
            self.stop().await?;
        }

        let _life_guard = self.lifecycle_lock.lock().await;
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

        let tier = if req.toolkits.contains(&ToolkitId::Desktop) {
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
            distro.display_name().to_string()
        } else {
            req.name.trim().to_string()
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
        let pid_file = paths.instance_qemu_pid_file(&instance_id);

        struct FailedProvisionDirCleanup<'a> {
            dir: &'a Path,
            serial_log: &'a Path,
            last_log_dest: PathBuf,
            active: bool,
        }
        impl Drop for FailedProvisionDirCleanup<'_> {
            fn drop(&mut self) {
                if self.active {
                    if self.serial_log.is_file()
                        && let Ok(tail) = read_tail_sanitized(self.serial_log, 256 * 1024)
                    {
                        let cleaned = strip_ansi_and_control(&tail);
                        if !cleaned.is_empty() {
                            if let Some(parent) = self.last_log_dest.parent() {
                                let _ = fs::create_dir_all(parent);
                            }
                            let _ = fs::write(&self.last_log_dest, cleaned);
                        }
                    }
                    let _ = fs::remove_dir_all(self.dir);
                }
            }
        }
        let mut cleanup_guard = FailedProvisionDirCleanup {
            dir: &inst_dir,
            serial_log: &serial_log,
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
        let ssh_keys = collect_ssh_public_keys(
            &paths,
            cfg.import_host_ssh_keys,
            &cfg.custom_ssh_public_keys,
        )?;
        let seed_spec = NoCloudSeedSpec {
            instance_id: instance_id.clone(),
            hostname: "ntscvm".into(),
            distro,
            toolkits: req.toolkits.clone(),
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
                let _ = shutdown_tx.send(());
                let _ = fs::remove_file(&pid_file);
                if !status.success() {
                    return Err(CoreError::QemuProcessError(format!(
                        "cloud provisioning QEMU exited with status {status}"
                    )));
                }
                if !saw_done {
                    return Err(CoreError::QemuProcessError(format!(
                        "cloud provisioning did not complete (`done` event not received; check {})",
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

        let instance = VmInstance {
            id: instance_id.clone(),
            name: display_name,
            distro,
            tier,
            toolkits: req.toolkits,
            vcpus: req.vcpus,
            memory_mb: req.memory_mb,
            provisioned: true,
            legacy_prebuilt: false,
            created_at: Utc::now().to_rfc3339(),
        };

        let inst_clone = instance.clone();
        mutate_config(&self.base_paths, |cfg_mut| {
            cfg_mut.instances.push(inst_clone);
            cfg_mut.active_instance_id = instance_id.clone();
            cfg_mut.tier = tier;
            cfg_mut.vcpus = req.vcpus;
            cfg_mut.memory_mb = req.memory_mb;
            cfg_mut.setup_completed = true;
            Ok(())
        })?;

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

    pub fn read_runtime_state_with(
        &self,
        cfg: &VmConfig,
        paths: &AppPaths,
    ) -> CoreResult<RuntimeState> {
        let inst = self.resolve_active_instance(cfg);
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
        Ok(rt)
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

    /// Return a pooled `AgentClient` reusing HTTP keep-alive connections for unchanged `(port, token)`.
    pub async fn cached_agent_client_for(&self, port: u16, token: &str) -> CoreResult<AgentClient> {
        {
            let session = self.session.lock().await;
            if let Some((c_port, ref c_token, ref client)) = session.cached_agent
                && c_port == port
                && c_token == token
            {
                return Ok(client.clone());
            }
        }
        let client = AgentClient::new(port, token)?;
        let mut session = self.session.lock().await;
        session.cached_agent = Some((port, token.to_string(), client.clone()));
        Ok(client)
    }

    /// Fetch live `HealthSnapshot` using an already-resolved `RuntimeState` and pooled `AgentClient`.
    pub async fn guest_health_for_runtime(&self, rt: &RuntimeState) -> CoreResult<HealthSnapshot> {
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
        let token = rt
            .agent_token
            .as_deref()
            .ok_or_else(|| CoreError::AgentError {
                status: None,
                message: "VM is not running (no agent_token in runtime.json)".into(),
            })?;
        let client = self.cached_agent_client_for(port, token).await?;
        let wire = client.healthz().await?;
        let now = Instant::now();

        let mut session = self.session.lock().await;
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

        Ok(HealthSnapshot::from_agent_wire(&wire, rx_bps, tx_bps))
    }

    /// Fetch live `HealthSnapshot` from Guest Agent, computing RX/TX bytes-per-second deltas.
    pub async fn guest_health(&self) -> CoreResult<HealthSnapshot> {
        let rt = self.read_runtime_state()?;
        self.guest_health_for_runtime(&rt).await
    }

    /// Reconcile runtime status using an already-loaded `VmConfig` and `AppPaths` to avoid extra disk I/O.
    pub async fn status_with(&self, cfg: &VmConfig, paths: &AppPaths) -> CoreResult<RuntimeState> {
        let mut rt = self.read_runtime_state_with(cfg, paths)?;
        let mut session = self.session.lock().await;

        let mut died = false;
        if let Some(ref mut child) = session.child {
            if let Ok(Some(_exit_status)) = child.try_wait() {
                session.child = None;
                session.job = None;
                session.qmp = None;
                session.cached_agent = None;
                session.last_net_sample = None;
                died = true;
            }
        } else if rt.state.is_active() {
            match rt.qemu_pid {
                Some(pid) if is_pid_alive(pid) => {}
                _ => {
                    session.cached_agent = None;
                    session.last_net_sample = None;
                    died = true;
                }
            }
        }

        if died {
            let id = if rt.instance_id.is_empty() {
                "default"
            } else {
                rt.instance_id.as_str()
            }
            .to_string();
            rt.state = VmState::Stopped;
            rt.qemu_pid = None;
            rt.agent_token = None;
            rt.qmp_port = None;
            rt.agent_port = None;
            rt.ssh_port = None;
            rt.novnc_port = None;
            rt.rdp_port = None;
            let _ = fs::remove_file(paths.instance_fw_cfg_file(&id));
            let _ = fs::remove_file(paths.instance_qemu_pid_file(&id));
            let _ = self.persist_runtime_state(paths, &rt);
        }

        Ok(rt)
    }

    /// Migrate heavy storage (`images/`, `vm/`, `downloads/`) to a new directory while VM is stopped,
    /// and rebase `system.qcow2` to a relative `../images/<backing_filename>` reference.
    pub async fn migrate_storage_dir(&self, new_dir: &Path) -> CoreResult<VmConfig> {
        let _life_guard = self.lifecycle_lock.lock().await;
        let _inst_guard = self.acquire_transient_lock()?;

        let rt = self.status().await?;
        if rt.state.is_active() {
            return Err(CoreError::InvalidStateTransition {
                from: rt.state,
                to: VmState::Resetting,
                action: "migrate_storage_dir requires VM to be stopped".into(),
            });
        }

        let cfg = self.load_config()?;
        let old_paths = resolve_paths_with_config(&self.base_paths, &cfg);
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
        let saved = mutate_config(&self.base_paths, |cfg_mut| {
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
        let _life_guard = self.lifecycle_lock.lock().await;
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
                            vcpus: updated_cfg.vcpus,
                            memory_mb: updated_cfg.memory_mb,
                            provisioned: true,
                            legacy_prebuilt: true,
                            created_at: Utc::now().to_rfc3339(),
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
                            vcpus: cfg_mut.vcpus,
                            memory_mb: cfg_mut.memory_mb,
                            provisioned: true,
                            legacy_prebuilt: true,
                            created_at: Utc::now().to_rfc3339(),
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
                check_host_port_available(rule.protocol, &rule.bind_addr, rule.host_port)?;
                self.apply_qmp_hostfwd_add(&rt, &rule).await?;
            }
        } else if rule.enabled {
            check_host_port_available(rule.protocol, &rule.bind_addr, rule.host_port)?;
        }

        upsert_port_forward(&mut cfg, rule.clone(), confirm_lan_exposure)?;
        let rule_clone = rule;
        let saved = mutate_config(&self.base_paths, |cfg_mut| {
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
        let saved = mutate_config(&self.base_paths, |cfg_mut| {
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
                check_host_port_available(
                    rule_clone.protocol,
                    &rule_clone.bind_addr,
                    rule_clone.host_port,
                )?;
                self.apply_qmp_hostfwd_add(&rt, &rule_clone).await?;
            } else {
                self.apply_qmp_hostfwd_remove(&rt, &rule_clone).await?;
            }
        }
        let id_owned = id.to_string();
        let saved = mutate_config(&self.base_paths, |cfg_mut| {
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

        Ok(saved.port_forwards)
    }

    /// Export a sanitized diagnostic zip archive.
    pub fn export_diagnostics(&self, dest_zip: &Path) -> CoreResult<String> {
        let paths = self.effective_paths()?;
        let doctor = run_doctor(&paths);
        export_diagnostic_bundle(&paths, dest_zip, Some(&doctor))
    }

    /// Start the VM detached without binding to a process-scoped JobObject.
    ///
    /// Used by one-shot CLI `ntscvm vm start` so QEMU remains running after the CLI exits
    /// and can later be controlled by `ntscvm exec`, `ntscvm port add`, and `ntscvm vm stop`.
    /// Long-lived hosts (Tauri GUI, `ntscvm vm start --foreground`) use `VmLifecycle::start()`
    /// which binds QEMU to a Windows `JobObject` (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`).
    pub async fn start_detached(&self) -> CoreResult<RuntimeState> {
        self.start_internal(false).await
    }

    async fn start_internal(&self, bind_job_object: bool) -> CoreResult<RuntimeState> {
        let _life_guard = self.lifecycle_lock.lock().await;
        let _inst_guard = self.acquire_transient_lock()?;

        let cfg = self.load_config()?;
        validate_config(&cfg)?;
        let paths = resolve_paths_with_config(&self.base_paths, &cfg);
        paths.ensure_dirs()?;
        let inst = self.resolve_active_instance(&cfg);

        let current = self.status().await?;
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

        let excluded_ports: Vec<u16> = cfg
            .port_forwards
            .iter()
            .filter(|r| r.enabled)
            .map(|r| r.host_port)
            .collect();
        let eph = allocate_distinct_ephemeral_ports("127.0.0.1", 5, &excluded_ports)?;
        let qmp_port = eph[0];
        let agent_port = eph[1];
        let ssh_port = eph[2];
        // Always allocate noVNC + RDP forwards so live post-boot Desktop toolkit installs work without reboot.
        let novnc_port = Some(eph[3]);
        let rdp_port = Some(eph[4]);

        let agent_token = generate_agent_token();
        let secrets = load_or_create_secrets(&paths)?;
        let ssh_pub_keys = collect_ssh_public_keys(
            &paths,
            cfg.import_host_ssh_keys,
            &cfg.custom_ssh_public_keys,
        )?;
        write_ssh_config(&paths, ssh_port)?;

        let fw_cfg = FwCfgPayload {
            schema_version: 1,
            agent_token: agent_token.clone(),
            ssh_public_keys: ssh_pub_keys,
            hostname: "ntscvm".into(),
            desktop_mode: cfg.default_desktop_mode,
            host_proxy_port: cfg.host_proxy_port,
            auto_apt_mirror: cfg.apt_mirror == "auto",
            vnc_password: Some(secrets.vnc_password),
            rdp_password: Some(secrets.rdp_password),
            distro: inst.distro,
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
        let spec = QemuLaunchSpec {
            accel: active_accel,
            vcpus: inst.vcpus,
            memory_mb: inst.memory_mb,
            system_disk: sys_disk,
            home_disk,
            fw_cfg_path,
            serial_log,
            pid_file,
            qmp_port,
            agent_port,
            initial_forwards,
            mac_address: QemuLaunchSpec::DEFAULT_MAC.to_string(),
        };
        let args = build_qemu_args(&spec);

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
        };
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
            serde_json::json!({ "pid": pid, "qmp_port": qmp_port, "agent_port": agent_port, "accel": active_accel }),
        );

        let qmp_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), qmp_port);
        let qmp = match QmpClient::connect_with_retry(
            qmp_addr,
            Duration::from_secs(10),
            DEFAULT_QMP_COMMAND_TIMEOUT,
        )
        .await
        {
            Ok(client) => client,
            Err(err) => {
                if let Some(ref j) = job {
                    let _ = j.terminate(1);
                }
                let _ = child.kill().await;
                self.record_boot_failure(&paths, &mut starting_state, err.to_string());
                return Err(err);
            }
        };

        // Poll guest Agent /v1/healthz until ready, failing fast if QEMU exits prematurely.
        let agent = AgentClient::new(agent_port, &agent_token)?;
        let deadline = Instant::now() + AGENT_BOOT_READY_TIMEOUT;
        while Instant::now() < deadline {
            if let Ok(Some(exit_status)) = child.try_wait() {
                let msg = format!("QEMU exited prematurely during boot with status {exit_status}");
                self.record_boot_failure(&paths, &mut starting_state, msg.clone());
                return Err(CoreError::QemuProcessError(msg));
            }
            if let Ok(hz) = agent.healthz().await
                && hz.ready
            {
                self.sync_embedded_agent_if_outdated(&agent).await;
                {
                    let mut session = self.session.lock().await;
                    session.child = Some(child);
                    session.job = job;
                    session.qmp = Some(qmp);
                }
                starting_state.state = VmState::Running;
                self.persist_runtime_state(&paths, &starting_state)?;
                let _ = append_event(
                    &self.base_paths,
                    "info",
                    "vm",
                    "Guest ntscvm-agent ready",
                    serde_json::json!({ "uptime_sec": hz.uptime_sec }),
                );
                return Ok(starting_state);
            }
            sleep(Duration::from_millis(200)).await;
        }

        // Timed out waiting for guest agent: terminate QEMU cleanly so no zombie holds disk locks!
        let _ = qmp.quit().await;
        if let Some(ref j) = job {
            let _ = j.terminate(1);
        }
        let _ = child.kill().await;
        let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;

        let msg = "VM booted but ntscvm-agent did not become ready within 60s".to_string();
        self.record_boot_failure(&paths, &mut starting_state, msg.clone());
        Err(CoreError::QemuProcessError(msg))
    }

    /// Hot-sync the embedded guest agent files into an already-provisioned VM when the host
    /// app carries a newer `EMBEDDED_AGENT_REV`. No-ops in ~15ms once synced.
    async fn sync_embedded_agent_if_outdated(&self, agent: &AgentClient) {
        let rev_check = agent
            .exec(&ExecRequest {
                command: "cat /var/lib/ntscvm/agent-rev 2>/dev/null || true".into(),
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
            .upload_file(".ntscvm-agent-sync.json", payload)
            .await
            .is_err()
        {
            return;
        }

        let apply_cmd = r#"sudo python3 -c "import json,os,pathlib; p=pathlib.Path('/home/ntsc/.ntscvm-agent-sync.json'); d=json.loads(p.read_text(encoding='utf-8')); root=pathlib.Path('/opt/ntscvm-agent/ntscvm_agent'); root.mkdir(parents=True,exist_ok=True); [root.joinpath(k).write_text(v,encoding='utf-8') for k,v in d['files'].items()]; pathlib.Path('/etc/systemd/system/ntscvm-agent.service').write_text(d['service'],encoding='utf-8'); pathlib.Path('/var/lib/ntscvm').mkdir(parents=True,exist_ok=True); pathlib.Path('/var/lib/ntscvm/agent-rev').write_text(d['rev']+'\n',encoding='utf-8'); p.unlink(missing_ok=True)" && sudo systemctl daemon-reload && (sudo systemd-run --unit=ntscvm-agent-sync-reload --no-block sh -c 'sleep 0.3; systemctl restart ntscvm-agent.service' >/dev/null 2>&1 || sudo nohup sh -c 'sleep 0.3; systemctl restart ntscvm-agent.service' >/dev/null 2>&1 &)"#;
        let Ok(apply_res) = agent
            .exec(&ExecRequest {
                command: apply_cmd.into(),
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
        rt.error_message = Some(msg);
        let _ = self.persist_runtime_state(paths, rt);
    }

    async fn get_ready_qmp(&self, rt: &RuntimeState) -> CoreResult<()> {
        let mut session = self.session.lock().await;
        if let Some(ref qmp) = session.qmp {
            if qmp.state().await == QmpSessionState::Ready {
                return Ok(());
            }
            session.qmp = None;
        }
        let qmp_port = rt
            .qmp_port
            .ok_or_else(|| CoreError::QmpError("no active QMP port found for running VM".into()))?;
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), qmp_port);
        let qmp = QmpClient::connect(addr, DEFAULT_QMP_COMMAND_TIMEOUT).await?;
        session.qmp = Some(qmp);
        Ok(())
    }

    async fn apply_qmp_hostfwd_add(
        &self,
        rt: &RuntimeState,
        rule: &PortForwardRule,
    ) -> CoreResult<()> {
        self.get_ready_qmp(rt).await?;
        let session = self.session.lock().await;
        let qmp = session
            .qmp
            .as_ref()
            .ok_or_else(|| CoreError::QmpError("QMP client unavailable".into()))?;
        qmp.hostfwd_add(rule).await
    }

    async fn apply_qmp_hostfwd_remove(
        &self,
        rt: &RuntimeState,
        rule: &PortForwardRule,
    ) -> CoreResult<()> {
        self.get_ready_qmp(rt).await?;
        let session = self.session.lock().await;
        let qmp = session
            .qmp
            .as_ref()
            .ok_or_else(|| CoreError::QmpError("QMP client unavailable".into()))?;
        qmp.hostfwd_remove(rule).await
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
        self.start_internal(true).await
    }

    async fn stop(&self) -> CoreResult<RuntimeState> {
        let _life_guard = self.lifecycle_lock.lock().await;
        let _inst_guard = self.acquire_transient_lock()?;

        let paths = self.effective_paths()?;
        let mut rt = self.read_runtime_state()?;

        if rt.state == VmState::Stopped || rt.state == VmState::Uninitialized {
            return Ok(rt);
        }

        let detached_pid = rt.qemu_pid;
        rt.state = VmState::Stopping;
        self.persist_runtime_state(&paths, &rt)?;

        // Extract child/job/qmp out of `self.session` before long shutdown waits so UI status() polls never stall.
        let (mut qmp_opt, child_opt, job_opt) = {
            let mut session = self.session.lock().await;
            session.last_net_sample = None;
            session.cached_agent = None;
            (session.qmp.take(), session.child.take(), session.job.take())
        };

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
                qmp_opt = Some(client);
            }
        }

        if let Some(ref qmp) = qmp_opt {
            let _ = qmp.system_powerdown().await;
        }

        // 2. Wait up to 25 seconds for QEMU process exit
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

        // Clean up ephemeral secrets and runtime ports
        let id = if rt.instance_id.is_empty() {
            "default"
        } else {
            rt.instance_id.as_str()
        }
        .to_string();
        let _ = fs::remove_file(paths.instance_fw_cfg_file(&id));
        let _ = fs::remove_file(paths.instance_qemu_pid_file(&id));
        rt.state = VmState::Stopped;
        rt.qemu_pid = None;
        rt.agent_token = None;
        rt.qmp_port = None;
        rt.agent_port = None;
        rt.ssh_port = None;
        rt.novnc_port = None;
        rt.rdp_port = None;
        rt.error_message = None;
        self.persist_runtime_state(&paths, &rt)?;

        let _ = append_event(
            &self.base_paths,
            "info",
            "vm",
            "VM stopped cleanly",
            serde_json::Value::Null,
        );

        Ok(rt)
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

        let _life_guard = self.lifecycle_lock.lock().await;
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
                "Cloud instances install desktop packages via `ntscvm pkg install desktop` or the Toolkits UI instead of image reset"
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
            mutate_config(&self.base_paths, |cfg_mut| {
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

        rt.state = VmState::Stopped;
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
                    vcpus: 2,
                    memory_mb: 1536,
                    provisioned: true,
                    legacy_prebuilt: false,
                    created_at: String::new(),
                },
                VmInstance {
                    id: "inst-b".into(),
                    name: "Ubuntu Lab".into(),
                    distro: DistroId::Ubuntu2404,
                    tier: ImageTier::Desktop,
                    toolkits: vec![ToolkitId::NetCore, ToolkitId::Desktop],
                    vcpus: 4,
                    memory_mb: 3072,
                    provisioned: true,
                    legacy_prebuilt: false,
                    created_at: String::new(),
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
                "VM booted but ntscvm-agent did not become ready within 60s".into(),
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
}
