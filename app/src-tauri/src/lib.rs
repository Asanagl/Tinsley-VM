use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use chrono::DateTime;
use serde::{Deserialize, Serialize};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent};
use tauri_plugin_updater::UpdaterExt;
use tinsley_core::arch::VmEventKind;
use tinsley_core::diagnose::{detect_local_host_proxy, launch_elevated_whpx_enable};
use tinsley_core::doctor::inspect_install_drive;
use tinsley_core::downloader::{
    ImageManifest, find_images_manifest, probe_entry_mirrors_with_proxy,
};
use tinsley_core::manager::CreateInstanceRequest;
use tinsley_core::paths::{
    sanitize_download_filename, shell_open_folder, shell_open_url, validate_localhost_url,
    windows_system_binary,
};
use tinsley_core::secrets::{
    discover_host_ssh_public_keys, get_or_create_instance_root_password, is_valid_ssh_public_key,
    load_or_create_secrets,
};
use tinsley_core::updater::{
    GithubUpdateInfo, check_github_release_update, cleanup_stale_update_files,
    download_and_verify_github_installer, is_allowed_github_release_page_url,
};
use tinsley_core::{
    AgentTransport, AppSnapshot, AptMirrorRequest, CacheCleanResult, CaptureStartRequest,
    DesktopMode, DistroId, DoctorReport, ExecRequest, FailureDiagnosis, HostMetricsSampler,
    HostProxyDetection, ImageTier, InstallDriveInfo, MirrorProbe, NetworkMode,
    PackageCatalogResponse, PackageInstallRequest, PackageInstallResponse, PackageSearchResponse,
    PortForwardRule, Protocol, ProxyConfigRequest, ResetMode, RuntimeState, ShellSetupResponse,
    ToolkitId, VmConfig, VmInstance, VmLifecycle, VmManager, VmNetworkConfig, VmState,
    derive_subnet_gateway_dns, is_custom_desktop_package,
};

const RELEASES_URL: &str = "https://github.com/Asanagl/Tinsley-VM/releases";
const TRAY_ID: &str = "tinsley-tray";
const SNAPSHOT_THROTTLE_MS: u64 = 250;
const IDLE_RECLAIM_DELAY_SECS: u64 = 60;

struct TrayLabels {
    show: &'static str,
    start_vm: &'static str,
    stop_vm: &'static str,
    quit: &'static str,
}

fn tray_labels_for(lang: &str) -> TrayLabels {
    if lang.eq_ignore_ascii_case("en-US") || lang.starts_with("en") {
        TrayLabels {
            show: "Show",
            start_vm: "Start VM",
            stop_vm: "Stop VM",
            quit: "Quit",
        }
    } else {
        TrayLabels {
            show: "显示窗口",
            start_vm: "启动虚拟机",
            stop_vm: "停止虚拟机",
            quit: "退出",
        }
    }
}

pub struct TrayMenuHandles {
    pub show: MenuItem<tauri::Wry>,
    pub vm_toggle: MenuItem<tauri::Wry>,
    pub quit: MenuItem<tauri::Wry>,
}

pub struct AppState {
    pub manager: Arc<VmManager>,
    pub host_sampler: Arc<Mutex<HostMetricsSampler>>,
    pub install_drive_cache: Mutex<Option<(PathBuf, InstallDriveInfo)>>,
    pub seq: AtomicU64,
    pub window_visible: AtomicBool,
    pub quitting: AtomicBool,
    pub idle_reclaim_gen: AtomicU64,
    pub idle_reclaim_requested: AtomicBool,
    pub visibility_lock: tokio::sync::Mutex<()>,
    pub tray_menu: Mutex<Option<TrayMenuHandles>>,
    pub update_in_progress: AtomicBool,
    pub pending_github_update: Mutex<Option<GithubUpdateInfo>>,
}

fn err_str(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn format_unix_mtime(mtime: i64) -> String {
    DateTime::from_timestamp(mtime, 0)
        .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| mtime.to_string())
}

#[derive(Debug, Serialize)]
pub struct Sha256Result {
    pub sha256: String,
}

#[derive(Debug, Deserialize)]
pub struct NewPortForwardRule {
    pub name: String,
    pub protocol: Protocol,
    pub bind_addr: String,
    pub host_port: u16,
    pub guest_port: u16,
    #[serde(default)]
    pub auto_detected: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub confirm_lan: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize)]
pub struct DesktopStartResult {
    pub novnc_port: Option<u16>,
    pub rdp_port: Option<u16>,
}

#[derive(Debug, Serialize)]
pub struct ExecCommandResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Serialize)]
pub struct CaptureFileResult {
    pub file: String,
}

#[derive(Debug, Serialize)]
pub struct UiFileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: String,
}

#[derive(Debug, Serialize)]
pub struct DownloadFileResult {
    pub host_path: String,
}

#[derive(Debug, Serialize)]
pub struct AptMirrorResult {
    pub mirror: String,
    pub latency_ms: u64,
}

#[derive(Debug, Serialize)]
pub struct ProxyResult {
    pub proxy_url: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct DiagnosticsResult {
    pub zip_path: String,
}

#[derive(Debug, Serialize)]
pub struct DesktopCredentials {
    pub username: String,
    pub vnc_password: String,
    pub rdp_password: String,
    pub root_password: String,
}

#[derive(Debug, Serialize)]
pub struct SshSettingsResult {
    pub config: VmConfig,
    pub host_keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateCheckResult {
    pub status: String,
    pub current_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pub_date: Option<String>,
    pub releases_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_size: Option<u64>,
    pub prerelease: bool,
    pub install_strategy: String,
    pub can_install: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateProgressEvent {
    pub phase: String,
    pub downloaded_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateInstallResult {
    pub installed_version: String,
    pub restarting: bool,
}

fn updater_pubkey_configured(app: &AppHandle) -> bool {
    if option_env!("TINSLEY_UPDATER_PUBKEY")
        .map(str::trim)
        .is_some_and(|s| !s.is_empty())
    {
        return true;
    }
    app.config()
        .plugins
        .0
        .get("updater")
        .and_then(|v| v.get("pubkey"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .is_some_and(|s| !s.is_empty())
}

fn active_guest_username(state: &AppState) -> String {
    if let Ok(cfg) = state.manager.load_config() {
        let active_id = cfg.active_instance_id.as_str();
        if let Some(inst) = cfg
            .instances
            .iter()
            .find(|i| !active_id.is_empty() && i.id == active_id)
            .or_else(|| cfg.instances.first())
        {
            return inst.effective_guest_username().to_string();
        }
    }
    "tinsley".to_string()
}

fn normalize_guest_rel_path(path: &str, username: &str) -> String {
    let trimmed = path.trim();
    let home = format!("/home/{username}");
    let home_slash = format!("{home}/");
    if trimmed == home || trimmed == home_slash || trimmed.is_empty() {
        return String::new();
    }
    trimmed
        .strip_prefix(&home_slash)
        .unwrap_or(trimmed)
        .trim_start_matches('/')
        .to_string()
}

fn to_guest_abs_path(rel_or_abs: &str, username: &str) -> String {
    let home = format!("/home/{username}");
    if rel_or_abs == home || rel_or_abs.starts_with(&format!("{home}/")) {
        rel_or_abs.to_string()
    } else if rel_or_abs.is_empty() {
        home
    } else {
        format!("{home}/{}", rel_or_abs.trim_start_matches('/'))
    }
}

#[tauri::command]
async fn cmd_doctor(state: State<'_, AppState>) -> Result<DoctorReport, String> {
    let mgr = Arc::clone(&state.manager);
    tokio::task::spawn_blocking(move || mgr.doctor())
        .await
        .map_err(err_str)?
        .map_err(err_str)
}

pub async fn build_snapshot(state: &AppState) -> Result<AppSnapshot, String> {
    let config = state.manager.load_config().map_err(err_str)?;
    let paths = state.manager.effective_paths_for(&config);
    let storage_root = paths.storage_root().to_path_buf();

    let install_drive = {
        let cached = {
            let cache = state
                .install_drive_cache
                .lock()
                .map_err(|_| "install_drive_cache lock poisoned".to_string())?;
            cache
                .as_ref()
                .filter(|(cached_root, _)| *cached_root == storage_root)
                .map(|(_, info)| info.clone())
        };
        if let Some(info) = cached {
            Some(info)
        } else {
            let paths_clone = paths.clone();
            let info = tokio::task::spawn_blocking(move || inspect_install_drive(&paths_clone))
                .await
                .map_err(err_str)?;
            if let Ok(mut cache) = state.install_drive_cache.lock() {
                *cache = Some((storage_root, info.clone()));
            }
            Some(info)
        }
    };

    let (instance_states, all_qemu_pids) = state.manager.all_instance_states(&config, &paths).await;
    let runtime = state
        .manager
        .status_with(&config, &paths)
        .await
        .map_err(err_str)?;

    let sampler = Arc::clone(&state.host_sampler);
    let host_fut = tokio::task::spawn_blocking(move || {
        sampler
            .lock()
            .ok()
            .map(|mut guard| guard.sample_pids(&all_qemu_pids))
    });

    let (health, balloon, host_res) = if runtime.state == VmState::Running {
        let (h_res, b_res, host_join) = tokio::join!(
            state.manager.guest_health_for_runtime(&runtime),
            state.manager.balloon_state(),
            host_fut
        );
        (h_res.ok(), b_res.ok().flatten(), host_join)
    } else {
        (None, None, host_fut.await)
    };
    let host = host_res.ok().flatten();

    let push_active = runtime.state == VmState::Running && state.manager.push_active();
    let seq = state.seq.fetch_add(1, Ordering::Relaxed) + 1;

    Ok(AppSnapshot {
        config,
        runtime,
        health,
        host,
        install_drive,
        balloon,
        push_active,
        seq,
        instance_states,
    })
}

fn refresh_tray_menu(app: &AppHandle, lang: &str, vm_state: VmState) {
    let state = app.state::<AppState>();
    let Ok(guard) = state.tray_menu.lock() else {
        return;
    };
    let Some(ref handles) = *guard else {
        return;
    };
    let labels = tray_labels_for(lang);
    let _ = handles.show.set_text(labels.show);
    let _ = handles.quit.set_text(labels.quit);
    if vm_state.can_stop() {
        let _ = handles.vm_toggle.set_text(labels.stop_vm);
        let _ = handles.vm_toggle.set_enabled(vm_state == VmState::Running);
    } else {
        let _ = handles.vm_toggle.set_text(labels.start_vm);
        let _ = handles.vm_toggle.set_enabled(vm_state.can_start());
    }
}

fn show_main_window(app: &AppHandle) {
    let state = app.state::<AppState>();
    state.window_visible.store(true, Ordering::SeqCst);
    state.idle_reclaim_gen.fetch_add(1, Ordering::SeqCst);

    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }

    let mgr = Arc::clone(&state.manager);
    let app_clone = app.clone();
    tauri::async_runtime::spawn(async move {
        let st = app_clone.state::<AppState>();
        {
            let _vis_guard = st.visibility_lock.lock().await;
            let visible = st.window_visible.load(Ordering::SeqCst);
            mgr.set_push_visible(visible).await;
            if visible && st.idle_reclaim_requested.swap(false, Ordering::SeqCst) {
                let _ = mgr.set_idle_reclaim(false).await;
            }
        }
        if !st.window_visible.load(Ordering::SeqCst) {
            return;
        }
        if let Ok(snap) = build_snapshot(&st).await {
            refresh_tray_menu(&app_clone, &snap.config.language, snap.runtime.state);
            if st.window_visible.load(Ordering::SeqCst) {
                let _ = app_clone.emit("tinsley://snapshot", &snap);
            }
        }
    });
}

fn hide_main_window(app: &AppHandle) {
    let state = app.state::<AppState>();
    state.window_visible.store(false, Ordering::SeqCst);

    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }

    let reclaim_gen = state.idle_reclaim_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let mgr = Arc::clone(&state.manager);
    let app_clone = app.clone();
    tauri::async_runtime::spawn(async move {
        let st = app_clone.state::<AppState>();
        {
            let _vis_guard = st.visibility_lock.lock().await;
            let visible = st.window_visible.load(Ordering::SeqCst);
            mgr.set_push_visible(visible).await;
        }
        tokio::time::sleep(Duration::from_secs(IDLE_RECLAIM_DELAY_SECS)).await;
        if st.idle_reclaim_gen.load(Ordering::SeqCst) != reclaim_gen
            || st.window_visible.load(Ordering::SeqCst)
            || st.quitting.load(Ordering::SeqCst)
        {
            return;
        }
        let idle_enabled = mgr.load_config().map(|c| c.idle_reclaim).unwrap_or(true);
        if !idle_enabled {
            return;
        }
        let _vis_guard = st.visibility_lock.lock().await;
        if st.idle_reclaim_gen.load(Ordering::SeqCst) != reclaim_gen
            || st.window_visible.load(Ordering::SeqCst)
            || st.quitting.load(Ordering::SeqCst)
        {
            return;
        }
        if let Ok(rt) = mgr.status().await
            && rt.state == VmState::Running
        {
            st.idle_reclaim_requested.store(true, Ordering::SeqCst);
            if let Err(err) = mgr.set_idle_reclaim(true).await {
                st.idle_reclaim_requested.store(false, Ordering::SeqCst);
                eprintln!("tinsley tray idle_reclaim(true) failed: {err}");
            }
        }
    });
}

fn toggle_main_window(app: &AppHandle) {
    let visible = app
        .state::<AppState>()
        .window_visible
        .load(Ordering::SeqCst);
    if visible {
        hide_main_window(app);
    } else {
        show_main_window(app);
    }
}

fn setup_tray(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let lang = state
        .manager
        .load_config()
        .map(|c| c.language)
        .unwrap_or_else(|_| "zh-CN".to_string());
    let labels = tray_labels_for(&lang);

    let show_item =
        MenuItem::with_id(app, "show", labels.show, true, None::<&str>).map_err(err_str)?;
    let vm_toggle_item = MenuItem::with_id(app, "vm_toggle", labels.start_vm, false, None::<&str>)
        .map_err(err_str)?;
    let sep = PredefinedMenuItem::separator(app).map_err(err_str)?;
    let quit_item =
        MenuItem::with_id(app, "quit", labels.quit, true, None::<&str>).map_err(err_str)?;

    let menu =
        Menu::with_items(app, &[&show_item, &vm_toggle_item, &sep, &quit_item]).map_err(err_str)?;

    let icon = Image::from_bytes(include_bytes!("../icons/tray.png")).map_err(err_str)?;

    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip("Tinsley-VM")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app_handle, event| match event.id.as_ref() {
            "show" => show_main_window(app_handle),
            "vm_toggle" => {
                let mgr = Arc::clone(&app_handle.state::<AppState>().manager);
                let handle = app_handle.clone();
                tauri::async_runtime::spawn(async move {
                    if let Ok(rt) = mgr.status().await {
                        let action_res = if rt.state.can_stop() {
                            mgr.stop().await.map(|_| ())
                        } else if rt.state.can_start() {
                            mgr.start().await.map(|_| ())
                        } else {
                            Ok(())
                        };
                        if let Err(err) = action_res {
                            eprintln!("tinsley tray vm_toggle failed: {err}");
                            show_main_window(&handle);
                        }
                    }
                    let st = handle.state::<AppState>();
                    if let Ok(cfg) = st.manager.load_config()
                        && let Ok(rt) = st.manager.status().await
                    {
                        refresh_tray_menu(&handle, &cfg.language, rt.state);
                    }
                });
            }
            "quit" => {
                app_handle
                    .state::<AppState>()
                    .quitting
                    .store(true, Ordering::SeqCst);
                app_handle.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                toggle_main_window(tray.app_handle());
            }
        })
        .build(app)
        .map_err(err_str)?;

    if let Ok(mut guard) = state.tray_menu.lock() {
        *guard = Some(TrayMenuHandles {
            show: show_item,
            vm_toggle: vm_toggle_item,
            quit: quit_item,
        });
    }

    Ok(())
}

fn spawn_snapshot_forwarder(app: AppHandle) {
    let mut rx = app.state::<AppState>().manager.subscribe();
    tauri::async_runtime::spawn(async move {
        let mut dirty = false;
        let mut runtime_dirty = false;
        let mut pending_emit = false;
        let throttle_sleep = tokio::time::sleep(Duration::from_millis(SNAPSHOT_THROTTLE_MS));
        tokio::pin!(throttle_sleep);

        loop {
            tokio::select! {
                recv_res = rx.recv() => {
                    match recv_res {
                        Ok(kind) => {
                            if kind == VmEventKind::Runtime {
                                runtime_dirty = true;
                            }
                            dirty = true;
                            if !pending_emit {
                                pending_emit = true;
                                throttle_sleep
                                    .as_mut()
                                    .reset(tokio::time::Instant::now() + Duration::from_millis(SNAPSHOT_THROTTLE_MS));
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            dirty = true;
                            runtime_dirty = true;
                            if !pending_emit {
                                pending_emit = true;
                                throttle_sleep
                                    .as_mut()
                                    .reset(tokio::time::Instant::now() + Duration::from_millis(SNAPSHOT_THROTTLE_MS));
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
                () = &mut throttle_sleep, if pending_emit => {
                    pending_emit = false;
                    if !dirty {
                        continue;
                    }
                    dirty = false;
                    let st = app.state::<AppState>();
                    let visible = st.window_visible.load(Ordering::SeqCst);
                    if visible {
                        if let Ok(snap) = build_snapshot(&st).await {
                            if runtime_dirty {
                                runtime_dirty = false;
                                refresh_tray_menu(&app, &snap.config.language, snap.runtime.state);
                            }
                            if st.window_visible.load(Ordering::SeqCst) {
                                let _ = app.emit("tinsley://snapshot", &snap);
                            }
                        }
                    } else if runtime_dirty {
                        runtime_dirty = false;
                        if let Ok(cfg) = st.manager.load_config()
                            && let Ok(rt) = st.manager.status().await
                        {
                            refresh_tray_menu(&app, &cfg.language, rt.state);
                        }
                    }
                }
            }
        }
    });
}

#[tauri::command]
async fn cmd_get_snapshot(state: State<'_, AppState>) -> Result<AppSnapshot, String> {
    build_snapshot(&state).await
}

#[tauri::command]
async fn cmd_probe_mirrors(
    state: State<'_, AppState>,
    tier: ImageTier,
    distro: Option<DistroId>,
    use_proxy: Option<bool>,
    proxy_port: Option<u16>,
) -> Result<Vec<MirrorProbe>, String> {
    let cfg = state.manager.load_config().map_err(err_str)?;
    let want_proxy = use_proxy.unwrap_or(cfg.download_use_proxy);
    let effective_proxy = if want_proxy {
        proxy_port.or(cfg.host_proxy_port).filter(|&p| p > 0)
    } else {
        None
    };
    if want_proxy && effective_proxy.is_none() {
        return Err("proxy download mode requires a valid port (1..=65535)".into());
    }
    let manifest_path =
        find_images_manifest().ok_or_else(|| "images-manifest.json not found".to_string())?;
    let manifest = ImageManifest::load_from_file(&manifest_path).map_err(err_str)?;
    let entry = if let Some(d) = distro {
        manifest
            .find_cloud_distro(d)
            .or_else(|| manifest.find_tier(tier))
    } else {
        manifest.find_tier(tier)
    }
    .ok_or_else(|| format!("image entry for `{tier}` not found in images-manifest.json"))?;
    Ok(probe_entry_mirrors_with_proxy(entry, Duration::from_secs(5), effective_proxy).await)
}

#[tauri::command]
async fn cmd_download_image(
    app: AppHandle,
    state: State<'_, AppState>,
    tier: ImageTier,
    use_proxy: Option<bool>,
    proxy_port: Option<u16>,
) -> Result<Sha256Result, String> {
    let mut final_sha = String::new();
    let app_clone = app.clone();
    state
        .manager
        .fetch_image_with_proxy(tier, None, use_proxy, proxy_port, |progress| {
            if let Some(ref sha) = progress.sha256 {
                final_sha = sha.clone();
            }
            let _ = app_clone.emit("tinsley://download-progress", &progress);
        })
        .await
        .map_err(err_str)?;

    state
        .manager
        .mutate_config(|cfg| {
            cfg.tier = tier;
            cfg.setup_completed = true;
            if let Some(active) = cfg.active_instance_mut()
                && active.legacy_prebuilt
                && active.distro == DistroId::Debian13
            {
                active.tier = tier;
            }
            Ok(())
        })
        .map_err(err_str)?;

    Ok(Sha256Result { sha256: final_sha })
}

#[tauri::command]
async fn cmd_import_image(
    state: State<'_, AppState>,
    tier: ImageTier,
    file_path: String,
) -> Result<Sha256Result, String> {
    let path = PathBuf::from(&file_path);
    let mgr = Arc::clone(&state.manager);
    let (_status, computed_sha256) =
        tokio::task::spawn_blocking(move || mgr.import_image_verified(tier, &path, None))
            .await
            .map_err(err_str)?
            .map_err(err_str)?;

    state
        .manager
        .mutate_config(|cfg| {
            cfg.tier = tier;
            cfg.setup_completed = true;
            if let Some(active) = cfg.active_instance_mut()
                && active.legacy_prebuilt
                && active.distro == DistroId::Debian13
            {
                active.tier = tier;
            }
            Ok(())
        })
        .map_err(err_str)?;

    Ok(Sha256Result {
        sha256: computed_sha256,
    })
}

#[tauri::command]
async fn cmd_vm_start(state: State<'_, AppState>) -> Result<RuntimeState, String> {
    state.manager.start().await.map_err(err_str)
}

#[tauri::command]
async fn cmd_vm_stop(state: State<'_, AppState>) -> Result<RuntimeState, String> {
    state.manager.stop().await.map_err(err_str)
}

#[tauri::command]
async fn cmd_vm_start_instance(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<RuntimeState, String> {
    state
        .manager
        .start_instance(&instance_id)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_vm_stop_instance(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<RuntimeState, String> {
    state
        .manager
        .stop_instance(&instance_id)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_update_instance_network(
    state: State<'_, AppState>,
    instance_id: String,
    network: VmNetworkConfig,
) -> Result<VmConfig, String> {
    state
        .manager
        .update_instance_network(&instance_id, network)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_suggest_guest_ip(
    state: State<'_, AppState>,
    subnet_cidr: String,
    exclude_instance_id: Option<String>,
) -> Result<String, String> {
    state
        .manager
        .suggest_guest_ip(&subnet_cidr, exclude_instance_id.as_deref())
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_vm_restart(state: State<'_, AppState>) -> Result<RuntimeState, String> {
    state.manager.restart().await.map_err(err_str)
}

#[tauri::command]
async fn cmd_vm_reset_system(state: State<'_, AppState>) -> Result<RuntimeState, String> {
    state
        .manager
        .reset(ResetMode::SystemOnly)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_vm_factory_reset(state: State<'_, AppState>) -> Result<RuntimeState, String> {
    state
        .manager
        .reset(ResetMode::Factory)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_upgrade_to_desktop(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<RuntimeState, String> {
    let cfg = state.manager.load_config().map_err(err_str)?;
    let is_cloud = cfg
        .active_instance()
        .is_some_and(|inst| !inst.legacy_prebuilt);

    if is_cloud {
        let rt = state.manager.status().await.map_err(err_str)?;
        if rt.state != VmState::Running {
            return Err(
                "Please start the VM first to install the desktop toolkit into this cloud instance."
                    .to_string(),
            );
        }
        let client = state.manager.agent_client().map_err(err_str)?;
        let res = client
            .install_packages(&PackageInstallRequest {
                toolkits: vec!["desktop".to_string()],
                packages: Vec::new(),
            })
            .await
            .map_err(err_str)?;
        if res.exit_code != 0 {
            return Err(format!("Desktop toolkit installation failed:\n{}", res.log));
        }
        state
            .manager
            .mutate_config(|cfg_mut| {
                cfg_mut.tier = ImageTier::Desktop;
                if let Some(active) = cfg_mut.active_instance_mut() {
                    active.tier = ImageTier::Desktop;
                    if !active.toolkits.contains(&ToolkitId::Desktop) {
                        active.toolkits.push(ToolkitId::Desktop);
                    }
                }
                Ok(())
            })
            .map_err(err_str)?;
        return state.manager.status().await.map_err(err_str);
    }

    let status = state.manager.image_status().map_err(err_str)?;
    if !status.base_ready || !status.desktop_ready {
        let app_clone = app.clone();
        state
            .manager
            .fetch_image(ImageTier::Desktop, None, |progress| {
                let _ = app_clone.emit("tinsley://download-progress", &progress);
            })
            .await
            .map_err(err_str)?;
    }

    let rt = state.manager.status().await.map_err(err_str)?;
    if rt.state.is_active() {
        state.manager.stop().await.map_err(err_str)?;
    }

    state
        .manager
        .reset(ResetMode::UpgradeDesktop)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_port_add(
    state: State<'_, AppState>,
    rule: NewPortForwardRule,
) -> Result<PortForwardRule, String> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let created = PortForwardRule {
        id: format!("pf-{}-{}-{}", rule.protocol, rule.host_port, ts),
        name: rule.name,
        protocol: rule.protocol,
        bind_addr: rule.bind_addr,
        host_port: rule.host_port,
        guest_port: rule.guest_port,
        auto_detected: rule.auto_detected,
        enabled: rule.enabled,
    };
    let created_id = created.id.clone();
    let rules = state
        .manager
        .add_port_forward(created.clone(), rule.confirm_lan)
        .await
        .map_err(err_str)?;
    let stored = rules
        .into_iter()
        .find(|r| r.id == created_id)
        .unwrap_or(created);
    Ok(stored)
}

#[tauri::command]
async fn cmd_port_remove(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state
        .manager
        .remove_port_forward(&id)
        .await
        .map_err(err_str)?;
    Ok(())
}

#[tauri::command]
async fn cmd_port_toggle(
    state: State<'_, AppState>,
    id: String,
    enabled: bool,
) -> Result<Vec<PortForwardRule>, String> {
    state
        .manager
        .toggle_port_forward(&id, enabled)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_open_external_ssh(state: State<'_, AppState>) -> Result<String, String> {
    let paths = state.manager.effective_paths().map_err(err_str)?;
    let ssh_cfg = paths.ssh_config_file();
    if !ssh_cfg.is_file() {
        return Err(
            "SSH config has not been generated yet. Start the VM once before launching SSH."
                .to_string(),
        );
    }
    let cfg_str = ssh_cfg.to_string_lossy().into_owned();

    if Command::new("wt.exe")
        .args(["ssh", "-F", &cfg_str, "tinsley"])
        .spawn()
        .is_ok()
    {
        return Ok(format!("wt.exe ssh -F \"{cfg_str}\" tinsley"));
    }

    // Spawn conhost.exe directly with argv (no cmd.exe shell parsing or metacharacter injection).
    Command::new("conhost.exe")
        .args(["ssh.exe", "-F", &cfg_str, "tinsley"])
        .spawn()
        .map_err(|e| format!("failed to launch external SSH terminal: {e}"))?;
    Ok(format!("conhost.exe ssh.exe -F \"{cfg_str}\" tinsley"))
}

#[tauri::command]
async fn cmd_desktop_start(
    state: State<'_, AppState>,
    mode: DesktopMode,
) -> Result<DesktopStartResult, String> {
    let client = state.manager.agent_client().map_err(err_str)?;
    client.desktop_start(mode).await.map_err(err_str)?;
    let rt = state.manager.read_runtime_state().map_err(err_str)?;
    Ok(DesktopStartResult {
        novnc_port: rt.novnc_port,
        rdp_port: rt.rdp_port,
    })
}

#[tauri::command]
async fn cmd_desktop_stop(state: State<'_, AppState>) -> Result<(), String> {
    let client = state.manager.agent_client().map_err(err_str)?;
    client.desktop_stop().await.map_err(err_str)?;
    Ok(())
}

#[tauri::command]
async fn cmd_open_rdp(state: State<'_, AppState>) -> Result<String, String> {
    let client = state.manager.agent_client().map_err(err_str)?;
    client
        .desktop_start(DesktopMode::Rdp)
        .await
        .map_err(err_str)?;
    let rt = state.manager.read_runtime_state().map_err(err_str)?;
    let rdp_port = rt
        .rdp_port
        .ok_or_else(|| "RDP host port not allocated in runtime state".to_string())?;
    let target = format!("/v:127.0.0.1:{rdp_port}");
    Command::new("mstsc.exe")
        .arg(&target)
        .spawn()
        .map_err(|e| format!("failed to launch mstsc.exe: {e}"))?;
    Ok(format!("mstsc.exe {target}"))
}

#[tauri::command]
async fn cmd_guest_exec(
    state: State<'_, AppState>,
    command: String,
) -> Result<ExecCommandResult, String> {
    let client = state.manager.agent_client().map_err(err_str)?;
    let home = format!("/home/{}", active_guest_username(&state));
    let resp = client
        .exec(&ExecRequest {
            command,
            cwd: Some(home),
            timeout_sec: Some(30),
        })
        .await
        .map_err(err_str)?;
    Ok(ExecCommandResult {
        exit_code: resp.exit_code,
        stdout: resp.stdout,
        stderr: resp.stderr,
    })
}

#[tauri::command]
async fn cmd_capture_start(
    state: State<'_, AppState>,
    name: Option<String>,
) -> Result<CaptureFileResult, String> {
    let client = state.manager.agent_client().map_err(err_str)?;
    let resp = client
        .capture_start(&CaptureStartRequest {
            name,
            interface: "auto".to_string(),
            bpf_filter: Some("not tcp port 7700".to_string()),
        })
        .await
        .map_err(err_str)?;
    Ok(CaptureFileResult {
        file: resp.file_path,
    })
}

#[tauri::command]
async fn cmd_capture_stop(state: State<'_, AppState>) -> Result<CaptureFileResult, String> {
    let client = state.manager.agent_client().map_err(err_str)?;
    let resp = client.capture_stop().await.map_err(err_str)?;
    let user = active_guest_username(&state);
    Ok(CaptureFileResult {
        file: resp
            .file_path
            .unwrap_or_else(|| format!("/home/{user}/captures/edge.pcapng")),
    })
}

#[tauri::command]
async fn cmd_files_list(
    state: State<'_, AppState>,
    path: String,
) -> Result<Vec<UiFileEntry>, String> {
    let client = state.manager.agent_client().map_err(err_str)?;
    let user = active_guest_username(&state);
    let rel = normalize_guest_rel_path(&path, &user);
    let resp = client.list_files(&rel).await.map_err(err_str)?;
    Ok(resp
        .entries
        .into_iter()
        .map(|e| UiFileEntry {
            name: e.name,
            path: to_guest_abs_path(&e.path, &user),
            is_dir: e.is_dir,
            size: e.size,
            modified: format_unix_mtime(e.mtime),
        })
        .collect())
}

#[tauri::command]
async fn cmd_files_upload(
    state: State<'_, AppState>,
    dir_path: String,
    file_name: String,
    content_base64: String,
) -> Result<UiFileEntry, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(content_base64.as_bytes())
        .map_err(|e| format!("invalid base64 payload: {e}"))?;
    let client = state.manager.agent_client().map_err(err_str)?;
    let user = active_guest_username(&state);
    let rel_dir = normalize_guest_rel_path(&dir_path, &user);
    let rel_target = if rel_dir.is_empty() {
        file_name.clone()
    } else {
        format!("{rel_dir}/{file_name}")
    };
    let uploaded = client
        .upload_file(&rel_target, bytes)
        .await
        .map_err(err_str)?;
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Ok(UiFileEntry {
        name: file_name,
        path: to_guest_abs_path(&uploaded.path, &user),
        is_dir: false,
        size: uploaded.size,
        modified: format_unix_mtime(now_secs),
    })
}

fn write_unique_download_file(
    dir: &Path,
    file_name: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    use std::fs::OpenOptions;
    use std::io::Write;

    let try_create = |p: &Path| -> std::io::Result<Option<PathBuf>> {
        match OpenOptions::new().write(true).create_new(true).open(p) {
            Ok(mut f) => {
                f.write_all(bytes)?;
                Ok(Some(p.to_path_buf()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
            Err(e) => Err(e),
        }
    };

    let candidate = dir.join(file_name);
    if let Some(saved) = try_create(&candidate).map_err(err_str)? {
        return Ok(saved);
    }
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name);
    let ext = Path::new(file_name).extension().and_then(|s| s.to_str());
    for n in 1..10_000 {
        let next_name = match ext {
            Some(e) if !e.is_empty() => format!("{stem} ({n}).{e}"),
            _ => format!("{stem} ({n})"),
        };
        let p = dir.join(next_name);
        if let Some(saved) = try_create(&p).map_err(err_str)? {
            return Ok(saved);
        }
    }
    Err(format!(
        "too many colliding downloads named `{file_name}` in {}",
        dir.display()
    ))
}

#[tauri::command]
async fn cmd_files_download(
    state: State<'_, AppState>,
    path: String,
    dest_path: Option<String>,
) -> Result<DownloadFileResult, String> {
    let client = state.manager.agent_client().map_err(err_str)?;
    let user = active_guest_username(&state);
    let rel = normalize_guest_rel_path(&path, &user);
    let bytes = client.download_file(&rel).await.map_err(err_str)?;
    const MAX_HOST_DOWNLOAD_BYTES: usize = 256 * 1024 * 1024;
    if bytes.len() > MAX_HOST_DOWNLOAD_BYTES {
        return Err(format!(
            "downloaded file exceeds 256 MiB host safety limit ({} bytes)",
            bytes.len()
        ));
    }
    let paths = state.manager.effective_paths().map_err(err_str)?;
    paths.ensure_dirs().map_err(err_str)?;
    let safe_name = sanitize_download_filename(&path)?;
    tokio::task::spawn_blocking(move || match dest_path {
        Some(custom) if !custom.trim().is_empty() => {
            let p = PathBuf::from(custom.trim());
            std::fs::write(&p, &bytes).map_err(err_str)?;
            Ok(p)
        }
        _ => write_unique_download_file(&paths.captures_dir(), &safe_name, &bytes),
    })
    .await
    .map_err(err_str)?
    .map(|d| DownloadFileResult {
        host_path: d.to_string_lossy().into_owned(),
    })
}

#[tauri::command]
async fn cmd_update_resources(
    state: State<'_, AppState>,
    vcpus: u32,
    memory_mb: u32,
) -> Result<VmConfig, String> {
    state
        .manager
        .mutate_config(|cfg| {
            cfg.vcpus = vcpus;
            cfg.memory_mb = memory_mb;
            if let Some(active) = cfg.active_instance_mut() {
                active.vcpus = vcpus;
                active.memory_mb = memory_mb;
            }
            Ok(())
        })
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_update_performance_settings(
    state: State<'_, AppState>,
    fast_boot: bool,
    close_to_tray: bool,
    idle_reclaim: bool,
) -> Result<VmConfig, String> {
    let saved = state
        .manager
        .mutate_config(|cfg| {
            cfg.fast_boot = fast_boot;
            cfg.close_to_tray = close_to_tray;
            cfg.idle_reclaim = idle_reclaim;
            Ok(())
        })
        .map_err(err_str)?;
    if !idle_reclaim {
        state.idle_reclaim_gen.fetch_add(1, Ordering::SeqCst);
        let _vis_guard = state.visibility_lock.lock().await;
        if state.idle_reclaim_requested.swap(false, Ordering::SeqCst) {
            let _ = state.manager.set_idle_reclaim(false).await;
        }
    }
    Ok(saved)
}

#[tauri::command]
async fn cmd_migrate_storage(
    state: State<'_, AppState>,
    new_dir: String,
) -> Result<VmConfig, String> {
    state
        .manager
        .migrate_storage_dir(Path::new(&new_dir))
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_apt_mirror(state: State<'_, AppState>) -> Result<AptMirrorResult, String> {
    let client = state.manager.agent_client().map_err(err_str)?;
    let resp = client
        .select_apt_mirror(&AptMirrorRequest {
            mirror: "auto".to_string(),
        })
        .await
        .map_err(err_str)?;

    let mirror_url = resp.url.clone();
    let _ = state.manager.mutate_config(|cfg| {
        cfg.apt_mirror = mirror_url;
        Ok(())
    });

    let latency_ms = resp
        .latencies_ms
        .get(&resp.selected)
        .copied()
        .flatten()
        .unwrap_or(0.0)
        .round() as u64;
    Ok(AptMirrorResult {
        mirror: resp.url,
        latency_ms,
    })
}

#[tauri::command]
async fn cmd_network_proxy(
    state: State<'_, AppState>,
    port: Option<u16>,
) -> Result<ProxyResult, String> {
    if port == Some(0) {
        return Err("host proxy port must be 1..=65535 (use null to disable)".to_string());
    }
    let cfg = state
        .manager
        .mutate_config(|cfg| {
            cfg.host_proxy_port = port;
            Ok(())
        })
        .map_err(err_str)?;

    let (is_sandbox, gw_ip) = match cfg.active_instance() {
        Some(inst) if inst.network.mode == NetworkMode::Sandbox => (true, "10.0.2.2".to_string()),
        Some(inst) if inst.network.mode == NetworkMode::Nat => (
            false,
            derive_subnet_gateway_dns(&inst.network.subnet_cidr)
                .map(|(gw, _)| gw)
                .unwrap_or_else(|_| "10.0.2.2".to_string()),
        ),
        _ => (false, "10.0.2.2".to_string()),
    };

    if !is_sandbox && let Ok(client) = state.manager.agent_client() {
        let resp = client
            .set_network_proxy(&ProxyConfigRequest {
                enabled: port.is_some(),
                port,
            })
            .await
            .map_err(err_str)?;
        return Ok(ProxyResult {
            proxy_url: resp.proxy_url,
        });
    }

    Ok(ProxyResult {
        proxy_url: if is_sandbox {
            None
        } else {
            port.map(|p| format!("http://{gw_ip}:{p}"))
        },
    })
}

#[tauri::command]
async fn cmd_export_diagnostics(state: State<'_, AppState>) -> Result<DiagnosticsResult, String> {
    let paths = state.manager.effective_paths().map_err(err_str)?;
    paths.ensure_dirs().map_err(err_str)?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dest = paths
        .logs_dir()
        .join(format!("tinsley-diagnostics-{ts}.zip"));
    let mgr = Arc::clone(&state.manager);
    let zip_path = tokio::task::spawn_blocking(move || mgr.export_diagnostics(&dest))
        .await
        .map_err(err_str)?
        .map_err(err_str)?;
    Ok(DiagnosticsResult { zip_path })
}

#[tauri::command]
async fn cmd_list_instances(state: State<'_, AppState>) -> Result<Vec<VmInstance>, String> {
    state.manager.list_instances().map_err(err_str)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn cmd_create_instance(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    distro: DistroId,
    toolkits: Vec<ToolkitId>,
    vcpus: u32,
    memory_mb: u32,
    use_proxy: Option<bool>,
    proxy_port: Option<u16>,
    guest_username: Option<String>,
    root_password: Option<String>,
    custom_packages: Option<Vec<String>>,
) -> Result<VmInstance, String> {
    let app_progress = app.clone();
    let app_logs = app.clone();
    state
        .manager
        .create_and_provision_instance_with_logs(
            CreateInstanceRequest {
                name,
                distro,
                toolkits,
                vcpus,
                memory_mb,
                manifest_path: None,
                use_download_proxy: use_proxy,
                download_proxy_port: proxy_port,
                guest_username: guest_username.as_deref(),
                root_password: root_password.as_deref(),
                custom_packages: custom_packages.unwrap_or_default(),
            },
            |progress| {
                let _ = app_progress.emit("tinsley://download-progress", &progress);
            },
            |chunk| {
                let _ = app_logs.emit("tinsley://provision-log", &chunk);
            },
        )
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_update_download_proxy(
    state: State<'_, AppState>,
    use_proxy: bool,
    proxy_port: Option<u16>,
) -> Result<VmConfig, String> {
    if proxy_port == Some(0) {
        return Err("download proxy port must be 1..=65535".into());
    }
    state
        .manager
        .mutate_config(|cfg| {
            cfg.download_use_proxy = use_proxy;
            if let Some(p) = proxy_port {
                cfg.host_proxy_port = Some(p);
            }
            Ok(())
        })
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_diagnose_failure(
    state: State<'_, AppState>,
    error_message: String,
) -> Result<FailureDiagnosis, String> {
    let mgr = Arc::clone(&state.manager);
    tokio::task::spawn_blocking(move || mgr.diagnose_failure(&error_message))
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_tail_serial_log(
    state: State<'_, AppState>,
    max_lines: Option<usize>,
) -> Result<Vec<String>, String> {
    let mgr = Arc::clone(&state.manager);
    let limit = max_lines.unwrap_or(160);
    tokio::task::spawn_blocking(move || mgr.tail_instance_serial_log(limit))
        .await
        .map_err(err_str)?
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_clear_download_cache(state: State<'_, AppState>) -> Result<CacheCleanResult, String> {
    let mgr = Arc::clone(&state.manager);
    tokio::task::spawn_blocking(move || mgr.clear_download_cache())
        .await
        .map_err(err_str)?
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_detect_host_proxy(state: State<'_, AppState>) -> Result<HostProxyDetection, String> {
    let mgr = Arc::clone(&state.manager);
    tokio::task::spawn_blocking(move || mgr.detect_host_proxy())
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_enable_whpx() -> Result<String, String> {
    tokio::task::spawn_blocking(launch_elevated_whpx_enable)
        .await
        .map_err(err_str)?
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_open_install_dir() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(err_str)?;
    let dir = exe.parent().unwrap_or(exe.as_path()).to_path_buf();
    let dir_str = dir.to_string_lossy().into_owned();
    shell_open_folder(&dir_str).map_err(err_str)?;
    Ok(dir_str)
}

struct UpdateInProgressGuard<'a> {
    flag: &'a AtomicBool,
    armed: bool,
}

impl<'a> UpdateInProgressGuard<'a> {
    fn acquire(flag: &'a AtomicBool) -> Result<Self, String> {
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| "An update installation is already in progress.".to_string())?;
        Ok(Self { flag, armed: true })
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for UpdateInProgressGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.flag.store(false, Ordering::SeqCst);
        }
    }
}

fn resolve_updater_proxy_port(state: &AppState) -> Option<u16> {
    let cfg = state.manager.load_config().ok()?;
    if !cfg.download_use_proxy {
        return None;
    }
    cfg.host_proxy_port
        .filter(|&p| p > 0)
        .or_else(|| detect_local_host_proxy().detected_port)
}

#[tauri::command]
async fn cmd_open_releases_page(url: Option<String>) -> Result<(), String> {
    let target = url
        .as_deref()
        .map(str::trim)
        .filter(|u| is_allowed_github_release_page_url(u))
        .unwrap_or(RELEASES_URL);
    shell_open_url(target).map_err(err_str)
}

#[tauri::command]
async fn cmd_update_update_settings(
    state: State<'_, AppState>,
    auto_check_updates: Option<bool>,
    update_include_prereleases: Option<bool>,
    skipped_update_version: Option<String>,
) -> Result<VmConfig, String> {
    let mut clear_pending = false;
    let updated = state
        .manager
        .mutate_config(|cfg| {
            if let Some(v) = auto_check_updates {
                cfg.auto_check_updates = v;
            }
            if let Some(v) = update_include_prereleases {
                if cfg.update_include_prereleases != v {
                    clear_pending = true;
                }
                cfg.update_include_prereleases = v;
            }
            if let Some(v) = skipped_update_version {
                cfg.skipped_update_version = v.trim().to_string();
            }
            Ok(())
        })
        .map_err(err_str)?;
    if clear_pending && let Ok(mut pending) = state.pending_github_update.lock() {
        *pending = None;
    }
    Ok(updated)
}

#[tauri::command]
async fn cmd_check_update(
    app: AppHandle,
    state: State<'_, AppState>,
    include_prereleases: Option<bool>,
) -> Result<UpdateCheckResult, String> {
    let current_version = app.package_info().version.to_string();
    let cfg_include_pre = state
        .manager
        .load_config()
        .map(|c| c.update_include_prereleases)
        .unwrap_or(false);
    let include_pre = include_prereleases.unwrap_or(cfg_include_pre);
    let proxy_port = resolve_updater_proxy_port(&state);
    let signed_build = updater_pubkey_configured(&app);
    let mut prerelease_info_opt: Option<GithubUpdateInfo> = None;

    if signed_build
        && include_pre
        && let Ok(Some(info)) =
            check_github_release_update(&current_version, true, proxy_port).await
        && info.prerelease
    {
        prerelease_info_opt = Some(info);
    }

    if signed_build && prerelease_info_opt.is_none() {
        if let Ok(mut pending) = state.pending_github_update.lock() {
            *pending = None;
        }
        let mut builder = app.updater_builder();
        if let Some(port) = proxy_port
            && let Ok(proxy_url) = format!("http://127.0.0.1:{port}").parse()
        {
            builder = builder.proxy(proxy_url);
        }
        let updater = match builder.build() {
            Ok(u) => u,
            Err(err) => {
                return Ok(UpdateCheckResult {
                    status: "error".into(),
                    current_version,
                    latest_version: None,
                    notes: None,
                    pub_date: None,
                    releases_url: RELEASES_URL.into(),
                    release_url: None,
                    asset_name: None,
                    asset_size: None,
                    prerelease: false,
                    install_strategy: "signed_tauri".into(),
                    can_install: false,
                    error: Some(err.to_string()),
                });
            }
        };

        return match updater.check().await {
            Ok(Some(update)) => Ok(UpdateCheckResult {
                status: "available".into(),
                current_version: update.current_version,
                latest_version: Some(update.version),
                notes: update.body,
                pub_date: update.date.map(|d| d.to_string()),
                releases_url: RELEASES_URL.into(),
                release_url: Some(RELEASES_URL.into()),
                asset_name: None,
                asset_size: None,
                prerelease: false,
                install_strategy: "signed_tauri".into(),
                can_install: true,
                error: None,
            }),
            Ok(None) => Ok(UpdateCheckResult {
                status: "up_to_date".into(),
                current_version,
                latest_version: None,
                notes: None,
                pub_date: None,
                releases_url: RELEASES_URL.into(),
                release_url: None,
                asset_name: None,
                asset_size: None,
                prerelease: false,
                install_strategy: "signed_tauri".into(),
                can_install: false,
                error: None,
            }),
            Err(err) => Ok(UpdateCheckResult {
                status: "error".into(),
                current_version,
                latest_version: None,
                notes: None,
                pub_date: None,
                releases_url: RELEASES_URL.into(),
                release_url: None,
                asset_name: None,
                asset_size: None,
                prerelease: false,
                install_strategy: "signed_tauri".into(),
                can_install: false,
                error: Some(err.to_string()),
            }),
        };
    }

    let gh_result = match prerelease_info_opt {
        Some(info) => Ok(Some(info)),
        None => check_github_release_update(&current_version, include_pre, proxy_port).await,
    };

    match gh_result {
        Ok(Some(info)) => {
            let has_verified_asset = !signed_build
                && info.asset_url.is_some()
                && info.asset_name.is_some()
                && (info.checksums_url.is_some() || info.asset_digest_sha256.is_some());
            if let Ok(mut pending) = state.pending_github_update.lock() {
                *pending = if has_verified_asset {
                    Some(info.clone())
                } else {
                    None
                };
            }
            Ok(UpdateCheckResult {
                status: "available".into(),
                current_version,
                latest_version: Some(info.version),
                notes: info.notes,
                pub_date: info.pub_date,
                releases_url: RELEASES_URL.into(),
                release_url: Some(info.html_url),
                asset_name: info.asset_name,
                asset_size: info.asset_size,
                prerelease: info.prerelease,
                install_strategy: if has_verified_asset {
                    "github_installer".into()
                } else {
                    "manual_only".into()
                },
                can_install: has_verified_asset,
                error: None,
            })
        }
        Ok(None) => {
            if let Ok(mut pending) = state.pending_github_update.lock() {
                *pending = None;
            }
            Ok(UpdateCheckResult {
                status: "up_to_date".into(),
                current_version,
                latest_version: None,
                notes: None,
                pub_date: None,
                releases_url: RELEASES_URL.into(),
                release_url: None,
                asset_name: None,
                asset_size: None,
                prerelease: false,
                install_strategy: if signed_build {
                    "signed_tauri".into()
                } else {
                    "github_installer".into()
                },
                can_install: false,
                error: None,
            })
        }
        Err(err) => Ok(UpdateCheckResult {
            status: "error".into(),
            current_version,
            latest_version: None,
            notes: None,
            pub_date: None,
            releases_url: RELEASES_URL.into(),
            release_url: None,
            asset_name: None,
            asset_size: None,
            prerelease: false,
            install_strategy: if signed_build {
                "signed_tauri".into()
            } else {
                "github_installer".into()
            },
            can_install: false,
            error: Some(err.to_string()),
        }),
    }
}

#[tauri::command]
async fn cmd_install_update(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<UpdateInstallResult, String> {
    let mut guard = UpdateInProgressGuard::acquire(&state.update_in_progress)?;
    let proxy_port = resolve_updater_proxy_port(&state);

    if updater_pubkey_configured(&app) {
        let mut builder = app.updater_builder();
        if let Some(port) = proxy_port
            && let Ok(proxy_url) = format!("http://127.0.0.1:{port}").parse()
        {
            builder = builder.proxy(proxy_url);
        }
        let updater = builder.build().map_err(err_str)?;
        let Some(update) = updater.check().await.map_err(err_str)? else {
            return Err("Application is already up to date.".into());
        };
        let target_version = update.version.clone();
        let app_dl = app.clone();
        let app_verify = app.clone();
        let mut downloaded: u64 = 0;

        let bytes = update
            .download(
                move |chunk_len, content_len| {
                    downloaded = downloaded.saturating_add(chunk_len as u64);
                    let _ = app_dl.emit(
                        "tinsley://update-progress",
                        &UpdateProgressEvent {
                            phase: "downloading".into(),
                            downloaded_bytes: downloaded,
                            total_bytes: content_len,
                        },
                    );
                },
                move || {
                    let _ = app_verify.emit(
                        "tinsley://update-progress",
                        &UpdateProgressEvent {
                            phase: "verifying".into(),
                            downloaded_bytes: 0,
                            total_bytes: None,
                        },
                    );
                },
            )
            .await
            .map_err(err_str)?;

        let _ = app.emit(
            "tinsley://update-progress",
            &UpdateProgressEvent {
                phase: "stopping_vms".into(),
                downloaded_bytes: bytes.len() as u64,
                total_bytes: Some(bytes.len() as u64),
            },
        );
        state.manager.stop_all().await;

        let _ = app.emit(
            "tinsley://update-progress",
            &UpdateProgressEvent {
                phase: "installing".into(),
                downloaded_bytes: bytes.len() as u64,
                total_bytes: Some(bytes.len() as u64),
            },
        );
        update.install(bytes).map_err(err_str)?;
        guard.disarm();
        state.quitting.store(true, Ordering::SeqCst);

        let restart_handle = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            restart_handle.restart();
        });

        return Ok(UpdateInstallResult {
            installed_version: target_version,
            restarting: true,
        });
    }

    let cached_info = state
        .pending_github_update
        .lock()
        .ok()
        .and_then(|g| g.clone());
    let info = match cached_info {
        Some(existing) => existing,
        None => {
            let current_version = app.package_info().version.to_string();
            let include_pre = state
                .manager
                .load_config()
                .map(|c| c.update_include_prereleases)
                .unwrap_or(false);
            check_github_release_update(&current_version, include_pre, proxy_port)
                .await
                .map_err(err_str)?
                .ok_or_else(|| "Application is already up to date.".to_string())?
        }
    };

    let updates_dir = state.manager.base_paths().data_dir().join("updates");
    let app_progress = app.clone();
    let downloaded = download_and_verify_github_installer(
        &updates_dir,
        &info,
        proxy_port,
        move |phase, dl, total| {
            let _ = app_progress.emit(
                "tinsley://update-progress",
                &UpdateProgressEvent {
                    phase: phase.to_string(),
                    downloaded_bytes: dl,
                    total_bytes: total,
                },
            );
        },
    )
    .await
    .map_err(err_str)?;

    let _ = app.emit(
        "tinsley://update-progress",
        &UpdateProgressEvent {
            phase: "stopping_vms".into(),
            downloaded_bytes: downloaded.size_bytes,
            total_bytes: Some(downloaded.size_bytes),
        },
    );
    state.manager.stop_all().await;

    let _ = app.emit(
        "tinsley://update-progress",
        &UpdateProgressEvent {
            phase: "installing".into(),
            downloaded_bytes: downloaded.size_bytes,
            total_bytes: Some(downloaded.size_bytes),
        },
    );

    #[cfg(windows)]
    {
        Command::new(&downloaded.installer_path)
            .args(["/P", "/UPDATE", "/R"])
            .spawn()
            .map_err(|e| format!("failed to launch verified updater installer: {e}"))?;
        guard.disarm();
        state.quitting.store(true, Ordering::SeqCst);
        let exit_handle = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            exit_handle.exit(0);
        });
        Ok(UpdateInstallResult {
            installed_version: downloaded.version,
            restarting: true,
        })
    }

    #[cfg(not(windows))]
    {
        let _ = downloaded;
        Err("In-app NSIS installer update is only supported on Windows.".into())
    }
}

#[tauri::command]
async fn cmd_switch_instance(
    state: State<'_, AppState>,
    id: String,
) -> Result<AppSnapshot, String> {
    state.manager.switch_instance(&id).await.map_err(err_str)?;
    build_snapshot(&state).await
}

#[tauri::command]
async fn cmd_delete_instance(
    state: State<'_, AppState>,
    id: String,
) -> Result<AppSnapshot, String> {
    state.manager.delete_instance(&id).await.map_err(err_str)?;
    build_snapshot(&state).await
}

#[tauri::command]
async fn cmd_get_desktop_credentials(
    state: State<'_, AppState>,
) -> Result<DesktopCredentials, String> {
    let cfg = state.manager.load_config().map_err(err_str)?;
    let paths = state.manager.effective_paths_for(&cfg);
    let active_id = cfg.active_instance_id.as_str();
    let (inst_id, username) = match cfg
        .instances
        .iter()
        .find(|i| !active_id.is_empty() && i.id == active_id)
        .or_else(|| cfg.instances.first())
    {
        Some(inst) => (inst.id.clone(), inst.effective_guest_username().to_string()),
        None => ("default".to_string(), "tinsley".to_string()),
    };
    let store = load_or_create_secrets(&paths).map_err(err_str)?;
    let root_password = get_or_create_instance_root_password(&paths, &inst_id).map_err(err_str)?;
    Ok(DesktopCredentials {
        username,
        vnc_password: store.vnc_password,
        rdp_password: store.rdp_password,
        root_password,
    })
}

#[tauri::command]
async fn cmd_update_root_password(
    state: State<'_, AppState>,
    root_password: String,
) -> Result<(), String> {
    state
        .manager
        .update_root_password(&root_password)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_setup_zsh_shell(state: State<'_, AppState>) -> Result<ShellSetupResponse, String> {
    state.manager.setup_zsh_shell().await.map_err(err_str)
}

#[tauri::command]
async fn cmd_list_host_ssh_keys() -> Result<Vec<String>, String> {
    tokio::task::spawn_blocking(discover_host_ssh_public_keys)
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_update_ssh_settings(
    state: State<'_, AppState>,
    import_host_ssh_keys: bool,
    custom_ssh_public_keys: Vec<String>,
) -> Result<SshSettingsResult, String> {
    let cleaned_custom: Vec<String> = custom_ssh_public_keys
        .into_iter()
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
        .collect();
    for k in &cleaned_custom {
        if !is_valid_ssh_public_key(k) {
            return Err(format!("Invalid OpenSSH public key: {k}"));
        }
    }
    let saved = state
        .manager
        .mutate_config(|cfg| {
            cfg.import_host_ssh_keys = import_host_ssh_keys;
            cfg.custom_ssh_public_keys = cleaned_custom;
            Ok(())
        })
        .map_err(err_str)?;
    let host_keys = tokio::task::spawn_blocking(discover_host_ssh_public_keys)
        .await
        .map_err(err_str)?;
    Ok(SshSettingsResult {
        config: saved,
        host_keys,
    })
}

#[tauri::command]
async fn cmd_packages_catalog(
    state: State<'_, AppState>,
) -> Result<PackageCatalogResponse, String> {
    let client = state.manager.agent_client().map_err(err_str)?;
    client.package_catalog().await.map_err(err_str)
}

#[tauri::command]
async fn cmd_packages_search(
    state: State<'_, AppState>,
    query: String,
    limit: Option<u16>,
) -> Result<PackageSearchResponse, String> {
    state
        .manager
        .search_packages(&query, limit.unwrap_or(25))
        .await
        .map_err(err_str)
}

#[tauri::command]
async fn cmd_packages_install(
    state: State<'_, AppState>,
    toolkits: Vec<String>,
    packages: Option<Vec<String>>,
) -> Result<PackageInstallResponse, String> {
    let client = state.manager.agent_client().map_err(err_str)?;
    let resp = client
        .install_packages(&PackageInstallRequest {
            toolkits: toolkits.clone(),
            packages: packages.unwrap_or_default(),
        })
        .await
        .map_err(err_str)?;
    if resp.exit_code == 0 {
        let toolkits_owned = toolkits.clone();
        let installed_owned = resp.installed.clone();
        let _ = state.manager.mutate_config(|cfg| {
            let installed_desktop = toolkits_owned.iter().any(|t| t == "desktop")
                || installed_owned.iter().any(|p| is_custom_desktop_package(p));
            if installed_desktop {
                cfg.tier = ImageTier::Desktop;
            }
            if let Some(active) = cfg.active_instance_mut() {
                for t in &toolkits_owned {
                    let parsed = match t.as_str() {
                        "net_core" => Some(ToolkitId::NetCore),
                        "packet_sec" => Some(ToolkitId::PacketSec),
                        "web_lab" => Some(ToolkitId::WebLab),
                        "dev_build" => Some(ToolkitId::DevBuild),
                        "desktop" => Some(ToolkitId::Desktop),
                        _ => None,
                    };
                    if let Some(kit) = parsed
                        && !active.toolkits.contains(&kit)
                    {
                        active.toolkits.push(kit);
                    }
                }
                for p in &installed_owned {
                    if is_custom_desktop_package(p) && !active.custom_packages.contains(p) {
                        active.custom_packages.push(p.clone());
                    }
                }
                if installed_desktop {
                    active.tier = ImageTier::Desktop;
                }
            }
            Ok(())
        });
    }
    Ok(resp)
}

#[cfg(windows)]
fn run_powershell_dialog(script: &str, envs: &[(&str, &str)]) -> Result<Option<String>, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let ps = windows_system_binary(r"WindowsPowerShell\v1.0\powershell.exe");
    let mut cmd = Command::new(ps);
    cmd.creation_flags(CREATE_NO_WINDOW);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd
        .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script])
        .output()
        .map_err(|e| format!("failed to launch file dialog: {e}"))?;
    if !out.status.success() {
        return Ok(None);
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if path.is_empty() {
        Ok(None)
    } else {
        Ok(Some(path))
    }
}

#[cfg(not(windows))]
fn run_powershell_dialog(_script: &str, _envs: &[(&str, &str)]) -> Result<Option<String>, String> {
    Ok(None)
}

#[tauri::command]
async fn cmd_pick_file(
    title: Option<String>,
    filter: Option<String>,
) -> Result<Option<String>, String> {
    let t = title.unwrap_or_else(|| "Select File".to_string());
    let f =
        filter.unwrap_or_else(|| "QCOW2 Images (*.qcow2)|*.qcow2|All Files (*.*)|*.*".to_string());
    const SCRIPT: &str = "\
        [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
        Add-Type -AssemblyName System.Windows.Forms; \
        $d = New-Object System.Windows.Forms.OpenFileDialog; \
        $d.Title = $env:TINSLEY_DLG_TITLE; \
        $d.Filter = $env:TINSLEY_DLG_FILTER; \
        if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { Write-Output $d.FileName }";
    tokio::task::spawn_blocking(move || {
        run_powershell_dialog(
            SCRIPT,
            &[("TINSLEY_DLG_TITLE", &t), ("TINSLEY_DLG_FILTER", &f)],
        )
    })
    .await
    .map_err(err_str)?
}

#[tauri::command]
async fn cmd_pick_folder(title: Option<String>) -> Result<Option<String>, String> {
    let t = title.unwrap_or_else(|| "Select Folder".to_string());
    const SCRIPT: &str = "\
        [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
        Add-Type -AssemblyName System.Windows.Forms; \
        $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
        $d.Description = $env:TINSLEY_DLG_TITLE; \
        if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { Write-Output $d.SelectedPath }";
    tokio::task::spawn_blocking(move || run_powershell_dialog(SCRIPT, &[("TINSLEY_DLG_TITLE", &t)]))
        .await
        .map_err(err_str)?
}

#[tauri::command]
async fn cmd_save_file(default_name: String) -> Result<Option<String>, String> {
    const SCRIPT: &str = "\
        [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
        Add-Type -AssemblyName System.Windows.Forms; \
        $d = New-Object System.Windows.Forms.SaveFileDialog; \
        $d.FileName = $env:TINSLEY_DLG_FILENAME; \
        $d.Filter = 'All Files (*.*)|*.*'; \
        if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { Write-Output $d.FileName }";
    tokio::task::spawn_blocking(move || {
        run_powershell_dialog(SCRIPT, &[("TINSLEY_DLG_FILENAME", &default_name)])
    })
    .await
    .map_err(err_str)?
}

#[tauri::command]
async fn cmd_open_url(url: String) -> Result<(), String> {
    let validated = validate_localhost_url(&url)?;
    shell_open_url(&validated).map_err(err_str)
}

#[tauri::command]
async fn cmd_open_folder(path: String) -> Result<(), String> {
    shell_open_folder(&path).map_err(err_str)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let manager =
        Arc::new(VmManager::discover().expect("failed to initialize Tinsley-VM VmManager"));

    let mut updater_plugin = tauri_plugin_updater::Builder::new();
    if let Some(pubkey) = option_env!("TINSLEY_UPDATER_PUBKEY")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        updater_plugin = updater_plugin.pubkey(pubkey);
    }

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app);
        }))
        .plugin(updater_plugin.build())
        .manage(AppState {
            manager,
            host_sampler: Arc::new(Mutex::new(HostMetricsSampler::new())),
            install_drive_cache: Mutex::new(None),
            seq: AtomicU64::new(0),
            window_visible: AtomicBool::new(true),
            quitting: AtomicBool::new(false),
            idle_reclaim_gen: AtomicU64::new(0),
            idle_reclaim_requested: AtomicBool::new(false),
            visibility_lock: tokio::sync::Mutex::new(()),
            tray_menu: Mutex::new(None),
            update_in_progress: AtomicBool::new(false),
            pending_github_update: Mutex::new(None),
        })
        .setup(|app| {
            let state = app.state::<AppState>();
            // Acquire the per-data-dir lock only on the primary process (after single-instance check).
            state
                .manager
                .acquire_instance_lock()
                .map_err(|e| format!("another Tinsley-VM instance is already running: {e}"))?;
            setup_tray(app.handle())?;
            spawn_snapshot_forwarder(app.handle().clone());

            let mgr = Arc::clone(&state.manager);
            let handle = app.handle().clone();
            let cur_ver = app.package_info().version.to_string();
            let updates_dir = mgr.base_paths().data_dir().join("updates");
            tauri::async_runtime::spawn(async move {
                cleanup_stale_update_files(&updates_dir, &cur_ver);
                mgr.set_push_visible(true).await;
                let st = handle.state::<AppState>();
                if let Ok(cfg) = st.manager.load_config()
                    && let Ok(rt) = st.manager.status().await
                {
                    refresh_tray_menu(&handle, &cfg.language, rt.state);
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let app_handle = window.app_handle();
                let st = app_handle.state::<AppState>();
                if st.quitting.load(Ordering::SeqCst) {
                    return;
                }
                let close_to_tray = st
                    .manager
                    .load_config()
                    .map(|c| c.close_to_tray)
                    .unwrap_or(true);
                if close_to_tray {
                    api.prevent_close();
                    hide_main_window(app_handle);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            cmd_doctor,
            cmd_get_snapshot,
            cmd_probe_mirrors,
            cmd_download_image,
            cmd_import_image,
            cmd_vm_start,
            cmd_vm_stop,
            cmd_vm_start_instance,
            cmd_vm_stop_instance,
            cmd_update_instance_network,
            cmd_suggest_guest_ip,
            cmd_vm_restart,
            cmd_vm_reset_system,
            cmd_vm_factory_reset,
            cmd_upgrade_to_desktop,
            cmd_port_add,
            cmd_port_remove,
            cmd_port_toggle,
            cmd_open_external_ssh,
            cmd_desktop_start,
            cmd_desktop_stop,
            cmd_open_rdp,
            cmd_get_desktop_credentials,
            cmd_update_root_password,
            cmd_setup_zsh_shell,
            cmd_guest_exec,
            cmd_capture_start,
            cmd_capture_stop,
            cmd_files_list,
            cmd_files_upload,
            cmd_files_download,
            cmd_update_resources,
            cmd_update_performance_settings,
            cmd_migrate_storage,
            cmd_apt_mirror,
            cmd_network_proxy,
            cmd_export_diagnostics,
            cmd_list_instances,
            cmd_create_instance,
            cmd_update_download_proxy,
            cmd_diagnose_failure,
            cmd_tail_serial_log,
            cmd_clear_download_cache,
            cmd_detect_host_proxy,
            cmd_enable_whpx,
            cmd_open_install_dir,
            cmd_open_releases_page,
            cmd_update_update_settings,
            cmd_check_update,
            cmd_install_update,
            cmd_switch_instance,
            cmd_delete_instance,
            cmd_list_host_ssh_keys,
            cmd_update_ssh_settings,
            cmd_packages_catalog,
            cmd_packages_search,
            cmd_packages_install,
            cmd_pick_file,
            cmd_pick_folder,
            cmd_save_file,
            cmd_open_url,
            cmd_open_folder,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Tinsley-VM Tauri application");

    let shutdown_started = Arc::new(AtomicBool::new(false));
    let shutdown_complete = Arc::new(AtomicBool::new(false));
    app.run(move |app_handle, event| {
        if let RunEvent::ExitRequested { api, .. } = event {
            if shutdown_complete.load(Ordering::SeqCst) {
                return;
            }
            api.prevent_exit();
            if !shutdown_started.swap(true, Ordering::SeqCst) {
                let state = app_handle.state::<AppState>();
                let mgr = Arc::clone(&state.manager);
                let handle = app_handle.clone();
                let done_flag = Arc::clone(&shutdown_complete);
                tauri::async_runtime::spawn(async move {
                    mgr.stop_all().await;
                    done_flag.store(true, Ordering::SeqCst);
                    handle.exit(0);
                });
            }
        }
    });
}
