export type VmState =
  | 'Uninitialized'
  | 'Downloading'
  | 'Stopped'
  | 'Starting'
  | 'Running'
  | 'Stopping'
  | 'Resetting'
  | 'Error';

export type ImageTier = 'base' | 'desktop';
export type AccelMode = 'auto' | 'whpx' | 'tcg';
export type BootMode = 'direct' | 'firmware';
export type Protocol = 'tcp' | 'udp';
export type DesktopMode = 'none' | 'vnc' | 'rdp';
export type NetworkMode = 'nat' | 'sandbox' | 'custom_lan';

export interface VmNetworkConfig {
  mode: NetworkMode;
  subnet_cidr: string;
  guest_ip: string;
  lan_segment: string;
  allow_internet: boolean;
  mac_address?: string;
}

export type DistroId =
  | 'debian13'
  | 'ubuntu2404'
  | 'centos_stream9'
  | 'fedora42'
  | 'kali';

export type ToolkitId =
  | 'net_core'
  | 'packet_sec'
  | 'web_lab'
  | 'dev_build'
  | 'desktop';

export interface VmInstance {
  id: string;
  name: string;
  distro: DistroId;
  tier: ImageTier;
  toolkits: ToolkitId[];
  vcpus: number;
  memory_mb: number;
  provisioned: boolean;
  legacy_prebuilt: boolean;
  created_at: string;
  guest_username?: string;
  custom_packages?: string[];
  network?: VmNetworkConfig;
}

export interface InstallDriveInfo {
  exe_path: string;
  exe_drive: string;
  system_drive: string;
  on_system_drive: boolean;
  storage_drive: string;
}

export interface PortForwardRule {
  id: string;
  name: string;
  protocol: Protocol;
  bind_addr: string;
  host_port: number;
  guest_port: number;
  auto_detected: boolean;
  enabled: boolean;
}

export interface DetectedPort {
  protocol: Protocol;
  port: number;
  process_name: string;
  pid?: number;
  bind_addr?: string;
}

export interface DoctorCheck {
  id: string;
  name: string;
  status: 'pass' | 'warn' | 'fail';
  blocking?: boolean;
  message: string;
  remediation?: string;
}

export interface DoctorReport {
  passed: boolean;
  whpx_available: boolean;
  recommended_accel: AccelMode;
  checks: DoctorCheck[];
  dism_command: string;
  install_drive?: InstallDriveInfo | null;
}

export type ShellKind = 'zsh' | 'bash';

export interface ShellStatus {
  default: string;
  zsh_installed: boolean;
  autosuggestions: boolean;
  syntax_highlighting: boolean;
  fzf: boolean;
  zshrc_configured: boolean;
}

export interface ShellSetupResponse {
  ok: boolean;
  shell: ShellStatus;
  log: string;
}

export interface HealthSnapshot {
  ready: boolean;
  cpu_percent: number;
  ram_used_mb: number;
  ram_total_mb: number;
  disk_used_gb: number;
  disk_total_gb: number;
  uptime_secs: number;
  rx_bytes: number;
  tx_bytes: number;
  rx_bps: number;
  tx_bps: number;
  desktop_mode: DesktopMode;
  desktop_running: boolean;
  capture_active: boolean;
  capture_file?: string | null;
  primary_interface?: string;
  distro?: string | null;
  shell?: ShellStatus | null;
  listening_ports: DetectedPort[];
}

export interface VmConfig {
  tier: ImageTier;
  vcpus: number;
  memory_mb: number;
  accel: AccelMode;
  storage_dir: string;
  apt_mirror: string;
  host_proxy_port: number | null;
  download_use_proxy?: boolean;
  port_forwards: PortForwardRule[];
  active_instance_id?: string;
  instances?: VmInstance[];
  import_host_ssh_keys?: boolean;
  custom_ssh_public_keys?: string[];
  fast_boot?: boolean;
  close_to_tray?: boolean;
  idle_reclaim?: boolean;
  auto_check_updates?: boolean;
  update_include_prereleases?: boolean;
  skipped_update_version?: string;
}

export interface RuntimeState {
  state: VmState;
  instance_id?: string;
  distro?: DistroId;
  tier: ImageTier;
  accel: AccelMode;
  agent_port: number | null;
  agent_token: string | null;
  novnc_port: number | null;
  rdp_port: number | null;
  ssh_port: number | null;
  qmp_port: number | null;
  qemu_pid?: number | null;
  error_message?: string | null;
  provisioning_stage?: string | null;
  boot_mode?: BootMode | null;
  boot_ms?: number | null;
  agent_channel_port?: number | null;
  network_mode?: NetworkMode | null;
  guest_ip?: string | null;
  lan_ip?: string | null;
}

export interface BalloonState {
  configured_mb: number;
  actual_mb: number;
  reclaimed_mb: number;
}

export interface FileEntry {
  name: string;
  path: string;
  is_dir: boolean;
  size: number;
  modified: string;
}

export interface MirrorProbe {
  name: string;
  url: string;
  latency_ms: number | null;
  selected: boolean;
}

export interface DownloadProgress {
  tier: ImageTier;
  distro?: DistroId | null;
  mirror_name: string;
  downloaded_bytes: number;
  total_bytes: number;
  speed_bps: number;
  phase:
    | 'probing'
    | 'downloading'
    | 'verifying'
    | 'extracting'
    | 'initializing'
    | 'provisioning'
    | 'done'
    | 'error';
  step_index?: number | null;
  step_total?: number | null;
  stage_message?: string | null;
  sha256?: string;
  error?: string;
}

export interface ToolkitStatus {
  id: string;
  name: string;
  installed: boolean;
  packages: string[];
  missing_packages: string[];
}

export interface PackageCatalogResponse {
  distro: string;
  pkg_manager: string;
  toolkits: ToolkitStatus[];
}

export interface PackageInstallResponse {
  exit_code: number;
  installed: string[];
  skipped: string[];
  log: string;
}

export interface PackageSearchItem {
  name: string;
  summary: string;
  installed: boolean;
}

export interface PackageSearchResponse {
  distro: string;
  pkg_manager: string;
  query: string;
  results: PackageSearchItem[];
}

export interface DesktopCredentials {
  username: string;
  vnc_password: string;
  rdp_password: string;
  root_password?: string;
}

export interface SshSettingsResult {
  config: VmConfig;
  host_keys: string[];
}

/** Windows host resource usage, used to compare QEMU's footprint against the rest of the OS. */
export interface HostMetrics {
  logical_cores: number;
  cpu_total_percent: number;
  qemu_cpu_percent: number;
  ram_total_mb: number;
  ram_used_mb: number;
  qemu_ram_mb: number;
}

export interface AppSnapshot {
  config: VmConfig;
  runtime: RuntimeState;
  health: HealthSnapshot | null;
  host?: HostMetrics | null;
  install_drive?: InstallDriveInfo | null;
  balloon?: BalloonState | null;
  push_active?: boolean;
  seq?: number;
  instance_states?: Record<string, VmState>;
}

export type RemediationActionKind =
  | 'enable_whpx'
  | 'migrate_storage'
  | 'clear_download_cache'
  | 'probe_mirrors'
  | 'detect_host_proxy'
  | 'open_install_dir'
  | 'open_wizard'
  | 'export_diagnostics'
  | 'retry_deploy';

export interface RemediationAction {
  kind: RemediationActionKind;
  label: string;
  command?: string | null;
  primary?: boolean;
}

export interface FailureDiagnosis {
  code: string;
  severity: 'warn' | 'error' | string;
  title: string;
  summary: string;
  detail?: string | null;
  actions: RemediationAction[];
}

export interface ProvisionLogChunk {
  instance_id: string;
  source: 'host' | 'guest' | 'serial' | string;
  lines: string[];
}

export interface HostProxyDetection {
  detected_port: number | null;
  source?: string | null;
  candidates_checked: number[];
}

export interface CacheCleanResult {
  removed_files: number;
  freed_bytes: number;
}

export interface UpdateCheckResult {
  status: 'up_to_date' | 'available' | 'not_configured' | 'error';
  current_version: string;
  latest_version?: string | null;
  notes?: string | null;
  pub_date?: string | null;
  releases_url: string;
  release_url?: string | null;
  asset_name?: string | null;
  asset_size?: number | null;
  prerelease?: boolean;
  install_strategy?: 'signed_tauri' | 'github_installer' | 'manual_only';
  can_install?: boolean;
  error?: string | null;
}

export interface UpdateProgressEvent {
  phase: 'downloading' | 'verifying' | 'stopping_vms' | 'installing' | 'done';
  downloaded_bytes: number;
  total_bytes?: number | null;
}

export interface UpdateInstallResult {
  installed_version: string;
  restarting: boolean;
}

export type ThemeMode = 'light' | 'dark';
