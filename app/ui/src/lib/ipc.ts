import type {
  AppSnapshot,
  CacheCleanResult,
  DesktopCredentials,
  DesktopMode,
  DistroId,
  DoctorReport,
  DownloadProgress,
  FailureDiagnosis,
  FileEntry,
  HealthSnapshot,
  HostMetrics,
  HostProxyDetection,
  ImageTier,
  InstallDriveInfo,
  MirrorProbe,
  PackageCatalogResponse,
  PackageInstallResponse,
  PortForwardRule,
  Protocol,
  ProvisionLogChunk,
  RuntimeState,
  SshSettingsResult,
  ToolkitId,
  UpdateCheckResult,
  UpdateInstallResult,
  UpdateProgressEvent,
  VmConfig,
  VmInstance,
} from './types';

declare global {
  interface Window {
    __TAURI_INTERNALS__?: {
      invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
    };
  }
}

export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && Boolean(window.__TAURI_INTERNALS__);
}

async function tauriInvoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const { invoke } = await import('@tauri-apps/api/core');
  return invoke<T>(cmd, args);
}

// ---------- Realistic Mock State for standalone Vite & Vitest ----------

const DISM_WHPX_CMD =
  'dism /online /enable-feature /featurename:HypervisorPlatform /all /norestart';

const DEFAULT_INSTANCE: VmInstance = {
  id: 'default',
  name: 'Debian 13',
  distro: 'debian13',
  tier: 'base',
  toolkits: ['net_core', 'packet_sec'],
  vcpus: 2,
  memory_mb: 1536,
  provisioned: true,
  legacy_prebuilt: true,
  created_at: '2026-12-15T00:00:00Z',
};

let mockConfig: VmConfig = {
  tier: 'base',
  vcpus: 2,
  memory_mb: 1536,
  accel: 'whpx',
  storage_dir: 'C:\\Users\\Student\\.ntscvm-cage',
  apt_mirror: 'https://mirrors.ustc.edu.cn/debian',
  host_proxy_port: null,
  download_use_proxy: false,
  active_instance_id: 'default',
  instances: [{ ...DEFAULT_INSTANCE }],
  import_host_ssh_keys: true,
  custom_ssh_public_keys: [],
  port_forwards: [
    {
      id: 'pf-http-8080',
      name: 'Nginx Lab',
      protocol: 'tcp',
      bind_addr: '127.0.0.1',
      host_port: 8080,
      guest_port: 80,
      auto_detected: false,
      enabled: true,
    },
    {
      id: 'pf-ssh-2222',
      name: 'OpenSSH',
      protocol: 'tcp',
      bind_addr: '127.0.0.1',
      host_port: 2222,
      guest_port: 22,
      auto_detected: false,
      enabled: true,
    },
  ],
};

let mockRuntime: RuntimeState = {
  state: 'Running',
  instance_id: 'default',
  distro: 'debian13',
  tier: 'base',
  accel: 'whpx',
  agent_port: 17700,
  agent_token: 'mock-dev-token-ntscvm',
  novnc_port: 16080,
  rdp_port: 13389,
  ssh_port: 2222,
  qmp_port: 14444,
  qemu_pid: 4812,
  error_message: null,
};

let mockInstallDrive: InstallDriveInfo = {
  exe_path: 'C:\\Users\\Student\\AppData\\Local\\Programs\\NtscVM-Cage\\NtscVM-Cage.exe',
  exe_drive: 'C:',
  system_drive: 'C:',
  on_system_drive: true,
  storage_drive: 'C:',
};

let mockHostSshKeys: string[] = [
  'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIHostUserDemoKey123456 student@windows-pc',
];

let mockInstalledToolkits = new Set<string>(['net_core', 'packet_sec']);
let mockTempCacheCount = 2;
let mockTempCacheBytes = 48_234_496;
let mockUpdateCheckOverride: Partial<UpdateCheckResult> | null = null;
let mockSerialLogLines: string[] = [
  '[    0.000000] Linux version 6.12.12-cloud-amd64 (ntscvm-cage)',
  '[    0.412890] virtio_net virtio1 eth0: renamed from ens3',
  '[    1.184210] cloud-init[418]: NoCloud datasource ready via SMBIOS',
  '[    2.049302] systemd[1]: Started ntscvm-agent.service - NtscVM Guest Control Plane.',
  '[    2.115880] ntscvm-agent[524]: listening on 0.0.0.0:7700 (auth=bearer)',
];

function buildMockDiagnosis(errorMessage: string): FailureDiagnosis {
  const lower = errorMessage.toLowerCase();
  if (lower.includes('whpx') || lower.includes('hypervisor')) {
    return {
      code: 'whpx_disabled',
      severity: 'warn',
      title: 'WHPX 硬件虚拟化未开启',
      summary: '当前未检测到 Windows Hypervisor Platform，启用后可获得接近原生的启动与运行速度。',
      detail: errorMessage,
      actions: [
        { kind: 'enable_whpx', label: '管理员一键开启 WHPX', command: DISM_WHPX_CMD, primary: true },
        { kind: 'export_diagnostics', label: '导出诊断包', primary: false },
      ],
    };
  }
  if (lower.includes('disk') || lower.includes('space') || lower.includes('enospc') || lower.includes('112')) {
    return {
      code: 'disk_space_low',
      severity: 'error',
      title: '目标磁盘空间不足',
      summary: '镜像下载或虚拟机磁盘写入空间不足，建议先清理残留缓存或将存储目录迁移至更大分区。',
      detail: errorMessage,
      actions: [
        { kind: 'clear_download_cache', label: '清理下载缓存', primary: true },
        { kind: 'migrate_storage', label: '迁移存储目录', primary: false },
        { kind: 'export_diagnostics', label: '导出诊断包', primary: false },
      ],
    };
  }
  if (lower.includes('4551') || lower.includes('smart app control') || lower.includes('qemu')) {
    return {
      code: 'qemu_blocked',
      severity: 'error',
      title: 'QEMU 运行时被拦截或缺失',
      summary: 'Windows 安全策略、智能应用控制 (SAC) 或杀毒软件阻止了 QEMU 执行，请打开程序目录检查。',
      detail: errorMessage,
      actions: [
        { kind: 'open_install_dir', label: '打开程序目录', primary: true },
        { kind: 'export_diagnostics', label: '导出诊断包', primary: false },
        { kind: 'retry_deploy', label: '重试', primary: false },
      ],
    };
  }
  if (
    lower.includes('unprovisioned') ||
    lower.includes('raw cloud image') ||
    lower.includes('尚未完成实例装机') ||
    lower.includes('ntscvm-agent did not become ready')
  ) {
    return {
      code: 'unprovisioned_image',
      severity: 'error',
      title: '实例尚未完成初始化或 Agent 未就绪',
      summary: '当前磁盘尚未完成自动装机或 Guest Agent 启动超时，请前往部署向导创建并完成自动装机。',
      detail: errorMessage,
      actions: [
        { kind: 'open_wizard', label: '前往部署向导', primary: true },
        { kind: 'export_diagnostics', label: '导出诊断包', primary: false },
      ],
    };
  }
  if (lower.includes('nocloud') || lower.includes('provision') || lower.includes('cloud-init')) {
    return {
      code: 'provision_timeout',
      severity: 'error',
      title: '自动装机阶段超时或中断',
      summary: '虚拟机首次启动时未能完成软件源访问或初始化脚本，请检查宿主机代理与镜像源后重试。',
      detail: `${errorMessage}\n${mockSerialLogLines.slice(-4).join('\n')}`,
      actions: [
        { kind: 'detect_host_proxy', label: '探测并同步代理', primary: true },
        { kind: 'probe_mirrors', label: '重新测速镜像源', primary: false },
        { kind: 'export_diagnostics', label: '导出诊断包', primary: false },
        { kind: 'retry_deploy', label: '重新部署', primary: false },
      ],
    };
  }
  if (lower.includes('timeout') || lower.includes('mirror') || lower.includes('checksum') || lower.includes('download')) {
    return {
      code: 'mirror_timeout',
      severity: 'error',
      title: '镜像源连接超时或校验失败',
      summary: '无法稳定访问镜像源或下载分片已损坏，可自动探测宿主机代理、清理半成品缓存并重新测速镜像源。',
      detail: errorMessage,
      actions: [
        { kind: 'detect_host_proxy', label: '探测并同步代理', primary: true },
        { kind: 'probe_mirrors', label: '重新测速镜像源', primary: false },
        { kind: 'clear_download_cache', label: '清理下载缓存', primary: false },
        { kind: 'retry_deploy', label: '重试', primary: false },
      ],
    };
  }
  return {
    code: 'unknown_error',
    severity: 'error',
    title: '操作未完成',
    summary: '请展开详细信息查看原因，或导出脱敏诊断包以便定位问题。',
    detail: errorMessage,
    actions: [
      { kind: 'export_diagnostics', label: '导出诊断包', primary: true },
      { kind: 'retry_deploy', label: '重试', primary: false },
    ],
  };
}

const MOCK_HOST_CORES = 16;
const MOCK_HOST_RAM_MB = 32_768;
let mockHostOverride: Partial<HostMetrics> | null = null;

function round1(n: number): number {
  return Math.round(n * 10) / 10;
}

function buildMockHostMetrics(): HostMetrics {
  const running = mockRuntime.state === 'Running';
  const otherCpu = 18 + Math.random() * 8;
  const otherRamMb = Math.round(10_400 + Math.random() * 400);
  const qemuCpu = running
    ? Math.min(100, (mockHealth.cpu_percent * mockConfig.vcpus) / MOCK_HOST_CORES + 0.8)
    : 0;
  const qemuRamMb = running
    ? Math.min(mockConfig.memory_mb + 256, mockHealth.ram_used_mb + 380)
    : 0;
  const base: HostMetrics = {
    logical_cores: MOCK_HOST_CORES,
    cpu_total_percent: round1(Math.min(100, otherCpu + qemuCpu)),
    qemu_cpu_percent: round1(qemuCpu),
    ram_total_mb: MOCK_HOST_RAM_MB,
    ram_used_mb: Math.min(MOCK_HOST_RAM_MB, otherRamMb + qemuRamMb),
    qemu_ram_mb: qemuRamMb,
  };
  return mockHostOverride ? { ...base, ...mockHostOverride } : base;
}

let mockHealth: HealthSnapshot = {
  ready: true,
  cpu_percent: 14.2,
  ram_used_mb: 412,
  ram_total_mb: 1536,
  disk_used_gb: 2.4,
  disk_total_gb: 32.0,
  uptime_secs: 1842,
  rx_bytes: 18_420_000,
  tx_bytes: 4_120_000,
  rx_bps: 128_400,
  tx_bps: 34_200,
  desktop_mode: 'none',
  desktop_running: false,
  capture_active: false,
  capture_file: null,
  primary_interface: 'eth0',
  distro: 'debian13',
  listening_ports: [
    { protocol: 'tcp', port: 22, process_name: 'sshd', pid: 412, bind_addr: '0.0.0.0' },
    { protocol: 'tcp', port: 80, process_name: 'nginx', pid: 618, bind_addr: '0.0.0.0' },
    { protocol: 'tcp', port: 8000, process_name: 'python3', pid: 1094, bind_addr: '0.0.0.0' },
    { protocol: 'udp', port: 5353, process_name: 'dnsmasq', pid: 722, bind_addr: '0.0.0.0' },
  ],
};

const INITIAL_MOCK_FILES: Record<string, FileEntry[]> = {
  '/home/ntsc': [
    { name: 'captures', path: '/home/ntsc/captures', is_dir: true, size: 4096, modified: '2026-12-07 19:20' },
    { name: 'scripts', path: '/home/ntsc/scripts', is_dir: true, size: 4096, modified: '2026-12-07 18:10' },
    { name: 'http_lab.py', path: '/home/ntsc/http_lab.py', is_dir: false, size: 1420, modified: '2026-12-07 20:02' },
    { name: 'notes.md', path: '/home/ntsc/notes.md', is_dir: false, size: 842, modified: '2026-12-07 19:55' },
  ],
  '/home/ntsc/captures': [
    { name: 'tcp-handshake.pcapng', path: '/home/ntsc/captures/tcp-handshake.pcapng', is_dir: false, size: 245760, modified: '2026-12-07 20:15' },
    { name: 'dns-trace.pcapng', path: '/home/ntsc/captures/dns-trace.pcapng', is_dir: false, size: 61440, modified: '2026-12-07 20:05' },
  ],
  '/home/ntsc/scripts': [
    { name: 'netns_router.sh', path: '/home/ntsc/scripts/netns_router.sh', is_dir: false, size: 2048, modified: '2026-12-07 18:12' },
  ],
};

let mockFilesMap: Record<string, FileEntry[]> = structuredClone(INITIAL_MOCK_FILES);

export function resetMockState(
  overrides?: Partial<{
    config: Partial<VmConfig>;
    runtime: Partial<RuntimeState>;
    health: Partial<HealthSnapshot>;
    host: Partial<HostMetrics> | null;
    install_drive: Partial<InstallDriveInfo>;
    updateCheck: Partial<UpdateCheckResult> | null;
    serialLog: string[];
  }>
) {
  mockFilesMap = structuredClone(INITIAL_MOCK_FILES);
  mockHostOverride = overrides?.host ?? null;
  mockUpdateCheckOverride = overrides?.updateCheck ?? null;
  mockTempCacheCount = 2;
  mockTempCacheBytes = 48_234_496;
  mockSerialLogLines = overrides?.serialLog ?? [
    '[    0.000000] Linux version 6.12.12-cloud-amd64 (ntscvm-cage)',
    '[    0.412890] virtio_net virtio1 eth0: renamed from ens3',
    '[    1.184210] cloud-init[418]: NoCloud datasource ready via SMBIOS',
    '[    2.049302] systemd[1]: Started ntscvm-agent.service - NtscVM Guest Control Plane.',
    '[    2.115880] ntscvm-agent[524]: listening on 0.0.0.0:7700 (auth=bearer)',
  ];
  mockInstalledToolkits = new Set(['net_core', 'packet_sec']);
  if (overrides?.config?.tier === 'desktop') {
    mockInstalledToolkits.add('desktop');
  }
  mockInstallDrive = {
    exe_path: 'C:\\Users\\Student\\AppData\\Local\\Programs\\NtscVM-Cage\\NtscVM-Cage.exe',
    exe_drive: 'C:',
    system_drive: 'C:',
    on_system_drive: true,
    storage_drive: 'C:',
    ...overrides?.install_drive,
  };
  mockConfig = {
    tier: 'base',
    vcpus: 2,
    memory_mb: 1536,
    accel: 'whpx',
    storage_dir: 'C:\\Users\\Student\\.ntscvm-cage',
    apt_mirror: 'https://mirrors.ustc.edu.cn/debian',
    host_proxy_port: null,
    download_use_proxy: false,
    active_instance_id: 'default',
    instances: [
      {
        ...DEFAULT_INSTANCE,
        tier: overrides?.config?.tier ?? 'base',
        vcpus: overrides?.config?.vcpus ?? 2,
        memory_mb: overrides?.config?.memory_mb ?? 1536,
        toolkits:
          overrides?.config?.tier === 'desktop'
            ? ['net_core', 'packet_sec', 'desktop']
            : ['net_core', 'packet_sec'],
      },
    ],
    import_host_ssh_keys: true,
    custom_ssh_public_keys: [],
    port_forwards: [
      {
        id: 'pf-http-8080',
        name: 'Nginx Lab',
        protocol: 'tcp',
        bind_addr: '127.0.0.1',
        host_port: 8080,
        guest_port: 80,
        auto_detected: false,
        enabled: true,
      },
      {
        id: 'pf-ssh-2222',
        name: 'OpenSSH',
        protocol: 'tcp',
        bind_addr: '127.0.0.1',
        host_port: 2222,
        guest_port: 22,
        auto_detected: false,
        enabled: true,
      },
    ],
    ...overrides?.config,
  };
  mockRuntime = {
    state: 'Running',
    instance_id: mockConfig.active_instance_id ?? 'default',
    distro: 'debian13',
    tier: mockConfig.tier,
    accel: mockConfig.accel,
    agent_port: 17700,
    agent_token: 'mock-dev-token-ntscvm',
    novnc_port: 16080,
    rdp_port: 13389,
    ssh_port: 2222,
    qmp_port: 14444,
    qemu_pid: 4812,
    error_message: null,
    ...overrides?.runtime,
  };
  mockHealth = {
    ready: true,
    cpu_percent: 14.2,
    ram_used_mb: 412,
    ram_total_mb: mockConfig.memory_mb,
    disk_used_gb: 2.4,
    disk_total_gb: 32.0,
    uptime_secs: 1842,
    rx_bytes: 18_420_000,
    tx_bytes: 4_120_000,
    rx_bps: 128_400,
    tx_bps: 34_200,
    desktop_mode: 'none',
    desktop_running: false,
    capture_active: false,
    capture_file: null,
    primary_interface: 'eth0',
    distro: 'debian13',
    listening_ports: [
      { protocol: 'tcp', port: 22, process_name: 'sshd', pid: 412, bind_addr: '0.0.0.0' },
      { protocol: 'tcp', port: 80, process_name: 'nginx', pid: 618, bind_addr: '0.0.0.0' },
      { protocol: 'tcp', port: 8000, process_name: 'python3', pid: 1094, bind_addr: '0.0.0.0' },
      { protocol: 'udp', port: 5353, process_name: 'dnsmasq', pid: 722, bind_addr: '0.0.0.0' },
    ],
    ...overrides?.health,
  };
}

// ---------- Typed IPC API ----------

export const ipc = {
  async runDoctor(): Promise<DoctorReport> {
    if (isTauriRuntime()) {
      return tauriInvoke<DoctorReport>('cmd_doctor');
    }
    return {
      passed: true,
      whpx_available: true,
      recommended_accel: 'whpx',
      dism_command: DISM_WHPX_CMD,
      install_drive: { ...mockInstallDrive },
      checks: [
        { id: 'windows_version', name: 'Windows OS', status: 'pass', message: 'Windows 11 24H2 (Build 26100) x64' },
        { id: 'disk_space', name: 'Disk Space', status: 'pass', message: '64.2 GB free' },
        { id: 'webview2', name: 'WebView2', status: 'pass', message: 'Edge WebView2 131.x' },
        { id: 'whpx', name: 'WHPX', status: 'pass', message: 'Enabled' },
        { id: 'qemu_runtime', name: 'QEMU Runtime', status: 'pass', message: 'qemu-system-x86_64.exe verified' },
        {
          id: 'install_drive',
          name: 'Install Drive',
          status: mockInstallDrive.on_system_drive ? 'pass' : 'warn',
          message: `${mockInstallDrive.exe_drive} (${mockInstallDrive.exe_path})`,
        },
      ],
    };
  },

  async getSnapshot(): Promise<AppSnapshot> {
    if (isTauriRuntime()) {
      return tauriInvoke<AppSnapshot>('cmd_get_snapshot');
    }
    if (mockRuntime.state === 'Running') {
      mockHealth = {
        ...mockHealth,
        cpu_percent: Number((10 + Math.random() * 14).toFixed(1)),
        rx_bps: Math.round(80_000 + Math.random() * 160_000),
        tx_bps: Math.round(20_000 + Math.random() * 60_000),
        uptime_secs: mockHealth.uptime_secs + 2,
      };
    }
    return {
      config: {
        ...mockConfig,
        port_forwards: [...mockConfig.port_forwards],
        instances: mockConfig.instances ? [...mockConfig.instances] : [],
        custom_ssh_public_keys: [...(mockConfig.custom_ssh_public_keys ?? [])],
      },
      runtime: {
        ...mockRuntime,
        qemu_pid: mockRuntime.state === 'Running' ? mockRuntime.qemu_pid ?? 4812 : null,
      },
      health: mockRuntime.state === 'Running' ? { ...mockHealth } : null,
      host: buildMockHostMetrics(),
      install_drive: { ...mockInstallDrive },
    };
  },

  async probeMirrors(
    tier: ImageTier,
    distro?: DistroId,
    useProxy?: boolean,
    proxyPort?: number | null
  ): Promise<MirrorProbe[]> {
    if (isTauriRuntime()) {
      return tauriInvoke<MirrorProbe[]>('cmd_probe_mirrors', {
        tier,
        distro,
        useProxy,
        proxyPort: proxyPort ?? null,
      });
    }
    const target = distro ?? 'debian13';
    return [
      { name: 'USTC', url: `https://mirrors.ustc.edu.cn/ntscvm/${target}.qcow2`, latency_ms: 22, selected: true },
      { name: 'TUNA', url: `https://mirrors.tuna.tsinghua.edu.cn/ntscvm/${target}.qcow2`, latency_ms: 34, selected: false },
      { name: 'Aliyun', url: `https://mirrors.aliyun.com/ntscvm/${target}.qcow2`, latency_ms: 48, selected: false },
    ];
  },

  async createInstance(
    name: string,
    distro: DistroId,
    toolkits: ToolkitId[],
    vcpus: number,
    memoryMb: number,
    onProgress?: (p: DownloadProgress) => void,
    onLog?: (chunk: ProvisionLogChunk) => void,
    useProxy?: boolean,
    proxyPort?: number | null
  ): Promise<VmInstance> {
    if (isTauriRuntime()) {
      let unlistenProgress: (() => void) | undefined;
      let unlistenLogs: (() => void) | undefined;
      if (onProgress || onLog) {
        const { listen } = await import('@tauri-apps/api/event');
        if (onProgress) {
          unlistenProgress = await listen<DownloadProgress>('ntscvm://download-progress', (evt) => {
            onProgress(evt.payload);
          });
        }
        if (onLog) {
          unlistenLogs = await listen<ProvisionLogChunk>('ntscvm://provision-log', (evt) => {
            onLog(evt.payload);
          });
        }
      }
      try {
        return await tauriInvoke<VmInstance>('cmd_create_instance', {
          name,
          distro,
          toolkits,
          vcpus,
          memoryMb,
          useProxy,
          proxyPort: proxyPort ?? null,
        });
      } finally {
        unlistenProgress?.();
        unlistenLogs?.();
      }
    }

    if (useProxy !== undefined) {
      mockConfig.download_use_proxy = useProxy;
    }
    if (useProxy && proxyPort) {
      mockConfig.host_proxy_port = proxyPort;
    }
    const tier: ImageTier = toolkits.includes('desktop') ? 'desktop' : 'base';
    const tempId = `${distro}-${Date.now()}`;
    const total = 480_000_000;
    const netDesc = useProxy && proxyPort ? `proxy http://127.0.0.1:${proxyPort}` : 'direct (no proxy)';
    onLog?.({
      instance_id: tempId,
      source: 'host',
      lines: [`Starting image fetch for ${distro} (${name.trim() || distro}) via ${netDesc}`],
    });
    for (const frac of [0.35, 0.75, 1.0]) {
      onProgress?.({
        tier,
        distro,
        mirror_name: 'USTC',
        downloaded_bytes: Math.round(total * frac),
        total_bytes: total,
        speed_bps: 42_000_000,
        phase: frac < 1 ? 'downloading' : 'verifying',
      });
      await new Promise((r) => setTimeout(r, 80));
    }
    onLog?.({
      instance_id: tempId,
      source: 'host',
      lines: [
        `Verified cloud image SHA-256 checksum (USTC)`,
        `QEMU NoCloud boot started (accel=whpx, vcpus=${vcpus}, mem=${memoryMb}MB)`,
      ],
    });
    onLog?.({
      instance_id: tempId,
      source: 'serial',
      lines: [
        '[    0.000000] Booting Linux x86_64 kernel via WHPX',
        '[    1.042180] cloud-init[412]: Fetching NoCloud seed from http://10.0.2.2',
      ],
    });
    onProgress?.({
      tier,
      distro,
      mirror_name: distro,
      downloaded_bytes: 3,
      total_bytes: 6,
      speed_bps: 0,
      phase: 'provisioning',
      step_index: 3,
      step_total: 6,
      stage_message: 'Installing ntscvm-agent & selected toolkits',
    });
    onLog?.({
      instance_id: tempId,
      source: 'guest',
      lines: [
        `[step 3/6] packages: Installing ntscvm-agent & toolkits (${toolkits.join(', ') || 'base'})`,
      ],
    });
    await new Promise((r) => setTimeout(r, 90));

    const inst: VmInstance = {
      id: tempId,
      name: name.trim() || distro,
      distro,
      tier,
      toolkits: [...toolkits],
      vcpus,
      memory_mb: memoryMb,
      provisioned: true,
      legacy_prebuilt: false,
      created_at: new Date().toISOString(),
    };
    mockConfig.instances = [...(mockConfig.instances ?? []), inst];
    mockConfig.active_instance_id = inst.id;
    mockConfig.tier = tier;
    mockConfig.vcpus = vcpus;
    mockConfig.memory_mb = memoryMb;
    mockRuntime = {
      ...mockRuntime,
      instance_id: inst.id,
      distro,
      tier,
      state: 'Stopped',
    };
    mockInstalledToolkits = new Set(toolkits);
    onLog?.({
      instance_id: inst.id,
      source: 'guest',
      lines: ['[step 6/6] done: Guest provisioning completed cleanly'],
    });
    onLog?.({
      instance_id: inst.id,
      source: 'host',
      lines: [`Instance \`${inst.id}\` provisioned and ready`],
    });
    onProgress?.({
      tier,
      distro,
      mirror_name: distro,
      downloaded_bytes: 6,
      total_bytes: 6,
      speed_bps: 0,
      phase: 'done',
      step_index: 6,
      step_total: 6,
      sha256: '9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08',
    });
    return inst;
  },

  async switchInstance(id: string): Promise<AppSnapshot> {
    if (isTauriRuntime()) {
      return tauriInvoke<AppSnapshot>('cmd_switch_instance', { id });
    }
    const target = mockConfig.instances?.find((i) => i.id === id);
    if (target) {
      mockConfig.active_instance_id = target.id;
      mockConfig.tier = target.tier;
      mockConfig.vcpus = target.vcpus;
      mockConfig.memory_mb = target.memory_mb;
      mockRuntime = {
        ...mockRuntime,
        instance_id: target.id,
        distro: target.distro,
        tier: target.tier,
        state: 'Stopped',
      };
      mockInstalledToolkits = new Set(target.toolkits);
    }
    return this.getSnapshot();
  },

  async deleteInstance(id: string): Promise<AppSnapshot> {
    if (isTauriRuntime()) {
      return tauriInvoke<AppSnapshot>('cmd_delete_instance', { id });
    }
    mockConfig.instances = (mockConfig.instances ?? []).filter((i) => i.id !== id);
    if (mockConfig.active_instance_id === id && mockConfig.instances.length > 0) {
      const next = mockConfig.instances[0];
      mockConfig.active_instance_id = next.id;
      mockConfig.tier = next.tier;
      mockRuntime.instance_id = next.id;
      mockRuntime.distro = next.distro;
      mockRuntime.tier = next.tier;
    }
    mockRuntime.state = 'Stopped';
    return this.getSnapshot();
  },

  async downloadImage(
    tier: ImageTier,
    onProgress?: (p: DownloadProgress) => void
  ): Promise<{ sha256: string }> {
    if (isTauriRuntime()) {
      let unlisten: (() => void) | undefined;
      if (onProgress) {
        const { listen } = await import('@tauri-apps/api/event');
        unlisten = await listen<DownloadProgress>('ntscvm://download-progress', (evt) => {
          onProgress(evt.payload);
        });
      }
      try {
        return await tauriInvoke<{ sha256: string }>('cmd_download_image', { tier });
      } finally {
        unlisten?.();
      }
    }
    const total = tier === 'desktop' ? 1_120_000_000 : 395_000_000;
    const sha256 =
      tier === 'desktop'
        ? 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855'
        : '9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08';
    for (const frac of [0.25, 0.65, 1.0]) {
      onProgress?.({
        tier,
        mirror_name: 'USTC',
        downloaded_bytes: Math.round(total * frac),
        total_bytes: total,
        speed_bps: 48_500_000,
        phase: frac < 1 ? 'downloading' : 'verifying',
      });
      await new Promise((r) => setTimeout(r, 80));
    }
    onProgress?.({
      tier,
      mirror_name: 'USTC',
      downloaded_bytes: total,
      total_bytes: total,
      speed_bps: 0,
      phase: 'done',
      sha256,
    });
    mockConfig.tier = tier;
    mockRuntime.tier = tier;
    if (mockRuntime.state === 'Uninitialized') {
      mockRuntime.state = 'Stopped';
    }
    return { sha256 };
  },

  async importLocalImage(tier: ImageTier, filePath: string): Promise<{ sha256: string }> {
    if (isTauriRuntime()) {
      return tauriInvoke<{ sha256: string }>('cmd_import_image', { tier, filePath });
    }
    if (!filePath.trim().endsWith('.qcow2')) {
      throw new Error('Selected file must be a valid .qcow2 image');
    }
    mockConfig.tier = tier;
    mockRuntime.tier = tier;
    if (mockRuntime.state === 'Uninitialized') {
      mockRuntime.state = 'Stopped';
    }
    return { sha256: 'a1b2c3d4e5f60718293a4b5c6d7e8f90123456789abcdef0123456789abcdef0' };
  },

  async startVm(): Promise<RuntimeState> {
    if (isTauriRuntime()) {
      return tauriInvoke<RuntimeState>('cmd_vm_start');
    }
    mockRuntime = { ...mockRuntime, state: 'Running', error_message: null };
    return { ...mockRuntime };
  },

  async stopVm(): Promise<RuntimeState> {
    if (isTauriRuntime()) {
      return tauriInvoke<RuntimeState>('cmd_vm_stop');
    }
    mockRuntime = { ...mockRuntime, state: 'Stopped' };
    mockHealth = { ...mockHealth, desktop_running: false, desktop_mode: 'none', capture_active: false };
    return { ...mockRuntime };
  },

  async restartVm(): Promise<RuntimeState> {
    if (isTauriRuntime()) {
      return tauriInvoke<RuntimeState>('cmd_vm_restart');
    }
    mockRuntime = { ...mockRuntime, state: 'Running' };
    mockHealth = { ...mockHealth, uptime_secs: 1 };
    return { ...mockRuntime };
  },

  async resetSystem(): Promise<RuntimeState> {
    if (isTauriRuntime()) {
      return tauriInvoke<RuntimeState>('cmd_vm_reset_system');
    }
    mockRuntime = { ...mockRuntime, state: 'Stopped' };
    return { ...mockRuntime };
  },

  async factoryReset(): Promise<RuntimeState> {
    if (isTauriRuntime()) {
      return tauriInvoke<RuntimeState>('cmd_vm_factory_reset');
    }
    mockRuntime = { ...mockRuntime, state: 'Stopped' };
    return { ...mockRuntime };
  },

  async upgradeToDesktop(
    onProgress?: (p: DownloadProgress) => void
  ): Promise<RuntimeState> {
    if (isTauriRuntime()) {
      let unlisten: (() => void) | undefined;
      if (onProgress) {
        const { listen } = await import('@tauri-apps/api/event');
        unlisten = await listen<DownloadProgress>('ntscvm://download-progress', (evt) => {
          onProgress(evt.payload);
        });
      }
      try {
        return await tauriInvoke<RuntimeState>('cmd_upgrade_to_desktop');
      } finally {
        unlisten?.();
      }
    }
    await new Promise((r) => setTimeout(r, 250));
    mockConfig.tier = 'desktop';
    mockConfig.vcpus = Math.max(mockConfig.vcpus, 4);
    mockConfig.memory_mb = Math.max(mockConfig.memory_mb, 3072);
    mockConfig.instances = (mockConfig.instances ?? []).map((inst) =>
      inst.id === mockConfig.active_instance_id
        ? {
            ...inst,
            tier: 'desktop',
            vcpus: mockConfig.vcpus,
            memory_mb: mockConfig.memory_mb,
            toolkits: inst.toolkits.includes('desktop') ? inst.toolkits : [...inst.toolkits, 'desktop'],
          }
        : inst
    );
    mockRuntime.tier = 'desktop';
    mockInstalledToolkits.add('desktop');
    return { ...mockRuntime };
  },

  async addPortForward(
    rule: Omit<PortForwardRule, 'id'>,
    confirmLan = false
  ): Promise<PortForwardRule> {
    if (isTauriRuntime()) {
      return tauriInvoke<PortForwardRule>('cmd_port_add', {
        rule: { ...rule, confirm_lan: confirmLan },
      });
    }
    const created: PortForwardRule = {
      ...rule,
      id: `pf-${rule.protocol}-${rule.host_port}-${Date.now().toString(36)}`,
    };
    mockConfig.port_forwards = [...mockConfig.port_forwards, created];
    return created;
  },

  async removePortForward(id: string): Promise<void> {
    if (isTauriRuntime()) {
      return tauriInvoke<void>('cmd_port_remove', { id });
    }
    mockConfig.port_forwards = mockConfig.port_forwards.filter((r) => r.id !== id);
  },

  async togglePortForward(id: string, enabled: boolean): Promise<PortForwardRule[]> {
    if (isTauriRuntime()) {
      return tauriInvoke<PortForwardRule[]>('cmd_port_toggle', { id, enabled });
    }
    mockConfig.port_forwards = mockConfig.port_forwards.map((r) =>
      r.id === id ? { ...r, enabled } : r
    );
    return [...mockConfig.port_forwards];
  },

  async openExternalTerminal(): Promise<string> {
    if (isTauriRuntime()) {
      return tauriInvoke<string>('cmd_open_external_ssh');
    }
    return `wt.exe ssh -F "%USERPROFILE%\\.ntscvm-cage\\ssh\\config" ntscvm`;
  },

  async startDesktop(mode: DesktopMode): Promise<{ novnc_port?: number | null; rdp_port?: number | null }> {
    if (isTauriRuntime()) {
      return tauriInvoke('cmd_desktop_start', { mode });
    }
    mockHealth = { ...mockHealth, desktop_mode: mode, desktop_running: mode !== 'none' };
    return { novnc_port: mockRuntime.novnc_port ?? 16080, rdp_port: mockRuntime.rdp_port ?? 13389 };
  },

  async stopDesktop(): Promise<void> {
    if (isTauriRuntime()) {
      return tauriInvoke('cmd_desktop_stop');
    }
    mockHealth = { ...mockHealth, desktop_mode: 'none', desktop_running: false };
  },

  async openNativeRdp(): Promise<string> {
    if (isTauriRuntime()) {
      return tauriInvoke<string>('cmd_open_rdp');
    }
    mockHealth = { ...mockHealth, desktop_mode: 'rdp', desktop_running: true };
    return `mstsc.exe /v:127.0.0.1:${mockRuntime.rdp_port ?? 13389}`;
  },

  async getDesktopCredentials(): Promise<DesktopCredentials> {
    if (isTauriRuntime()) {
      return tauriInvoke<DesktopCredentials>('cmd_get_desktop_credentials');
    }
    return {
      username: 'ntsc',
      vnc_password: 'mock-vnc-password',
      rdp_password: 'mock-rdp-password',
    };
  },

  async execInGuest(command: string): Promise<{ exit_code: number; stdout: string; stderr: string }> {
    if (isTauriRuntime()) {
      return tauriInvoke('cmd_guest_exec', { command });
    }
    return { exit_code: 0, stdout: `[mock exec] ${command}`, stderr: '' };
  },

  async startCapture(name?: string): Promise<{ file: string }> {
    if (isTauriRuntime()) {
      return tauriInvoke('cmd_capture_start', { name });
    }
    const file = `/home/ntsc/captures/${name || `capture-${Date.now()}.pcapng`}`;
    mockHealth = { ...mockHealth, capture_active: true, capture_file: file };
    return { file };
  },

  async stopCapture(): Promise<{ file: string }> {
    if (isTauriRuntime()) {
      return tauriInvoke('cmd_capture_stop');
    }
    const file = mockHealth.capture_file || '/home/ntsc/captures/edge-capture.pcapng';
    mockHealth = { ...mockHealth, capture_active: false, capture_file: null };
    if (!mockFilesMap['/home/ntsc/captures'].some((f) => f.path === file)) {
      mockFilesMap['/home/ntsc/captures'].unshift({
        name: file.split('/').pop() || 'capture.pcapng',
        path: file,
        is_dir: false,
        size: 131072,
        modified: new Date().toISOString().slice(0, 16).replace('T', ' '),
      });
    }
    return { file };
  },

  async listFiles(dirPath: string): Promise<FileEntry[]> {
    if (isTauriRuntime()) {
      return tauriInvoke<FileEntry[]>('cmd_files_list', { path: dirPath });
    }
    return [...(mockFilesMap[dirPath] ?? [])];
  },

  async uploadFile(dirPath: string, fileName: string, contentBase64: string): Promise<FileEntry> {
    if (isTauriRuntime()) {
      return tauriInvoke<FileEntry>('cmd_files_upload', {
        dirPath,
        fileName,
        contentBase64,
      });
    }
    const entry: FileEntry = {
      name: fileName,
      path: `${dirPath.replace(/\/$/, '')}/${fileName}`,
      is_dir: false,
      size: Math.floor((contentBase64.length * 3) / 4),
      modified: new Date().toISOString().slice(0, 16).replace('T', ' '),
    };
    mockFilesMap[dirPath] = [entry, ...(mockFilesMap[dirPath] ?? []).filter((f) => f.name !== fileName)];
    return entry;
  },

  async downloadFile(guestPath: string, destPath?: string): Promise<{ host_path: string }> {
    if (isTauriRuntime()) {
      return tauriInvoke<{ host_path: string }>('cmd_files_download', { path: guestPath, destPath });
    }
    const fileName = guestPath.split('/').pop() || 'download.bin';
    return { host_path: destPath ?? `${mockConfig.storage_dir}\\captures\\${fileName}` };
  },

  async updateResources(vcpus: number, memoryMb: number): Promise<VmConfig> {
    if (isTauriRuntime()) {
      return tauriInvoke<VmConfig>('cmd_update_resources', { vcpus, memoryMb });
    }
    mockConfig = { ...mockConfig, vcpus, memory_mb: memoryMb };
    return { ...mockConfig };
  },

  async migrateStorage(newDir: string): Promise<VmConfig> {
    if (isTauriRuntime()) {
      return tauriInvoke<VmConfig>('cmd_migrate_storage', { newDir });
    }
    mockConfig = { ...mockConfig, storage_dir: newDir };
    return { ...mockConfig };
  },

  async switchAptMirror(): Promise<{ mirror: string; latency_ms: number }> {
    if (isTauriRuntime()) {
      return tauriInvoke('cmd_apt_mirror');
    }
    mockConfig.apt_mirror = 'https://mirrors.ustc.edu.cn/debian';
    return { mirror: mockConfig.apt_mirror, latency_ms: 24 };
  },

  async syncHostProxy(port: number | null): Promise<{ proxy_url: string | null }> {
    if (isTauriRuntime()) {
      return tauriInvoke('cmd_network_proxy', { port });
    }
    mockConfig.host_proxy_port = port;
    return { proxy_url: port ? `http://10.0.2.2:${port}` : null };
  },

  async updateDownloadProxy(useProxy: boolean, proxyPort?: number | null): Promise<VmConfig> {
    if (isTauriRuntime()) {
      return tauriInvoke<VmConfig>('cmd_update_download_proxy', {
        useProxy,
        proxyPort: proxyPort ?? null,
      });
    }
    mockConfig = {
      ...mockConfig,
      download_use_proxy: useProxy,
      host_proxy_port: proxyPort !== undefined ? proxyPort : mockConfig.host_proxy_port,
    };
    return { ...mockConfig };
  },

  async exportDiagnostics(): Promise<{ zip_path: string }> {
    if (isTauriRuntime()) {
      return tauriInvoke('cmd_export_diagnostics');
    }
    return { zip_path: `${mockConfig.storage_dir}\\logs\\ntscvm-diagnostics-sanitized.zip` };
  },

  async listHostSshKeys(): Promise<string[]> {
    if (isTauriRuntime()) {
      return tauriInvoke<string[]>('cmd_list_host_ssh_keys');
    }
    return [...mockHostSshKeys];
  },

  async updateSshSettings(
    importHostSshKeys: boolean,
    customSshPublicKeys: string[]
  ): Promise<SshSettingsResult> {
    if (isTauriRuntime()) {
      return tauriInvoke<SshSettingsResult>('cmd_update_ssh_settings', {
        importHostSshKeys,
        customSshPublicKeys,
      });
    }
    mockConfig = {
      ...mockConfig,
      import_host_ssh_keys: importHostSshKeys,
      custom_ssh_public_keys: [...customSshPublicKeys],
    };
    return { config: { ...mockConfig }, host_keys: [...mockHostSshKeys] };
  },

  async getPackageCatalog(): Promise<PackageCatalogResponse> {
    if (isTauriRuntime()) {
      return tauriInvoke<PackageCatalogResponse>('cmd_packages_catalog');
    }
    const all: { id: ToolkitId; name: string; packages: string[] }[] = [
      { id: 'net_core', name: 'Networking Core', packages: ['iproute2', 'netcat-openbsd', 'socat', 'dnsutils', 'iperf3', 'nftables'] },
      { id: 'packet_sec', name: 'Packet & Security', packages: ['tcpdump', 'tshark', 'nmap', 'hping3', 'python3-scapy'] },
      { id: 'web_lab', name: 'Services & Targets', packages: ['nginx-light', 'dnsmasq-base', 'lftp', 'jq', 'python3-pip'] },
      { id: 'dev_build', name: 'Dev & Build', packages: ['git', 'vim', 'tmux', 'build-essential', 'python3-venv'] },
      { id: 'desktop', name: 'XFCE Desktop + Wireshark', packages: ['xfce4', 'tigervnc-standalone-server', 'novnc', 'xrdp', 'wireshark', 'firefox-esr'] },
    ];
    const distro = mockRuntime.distro ?? 'debian13';
    return {
      distro,
      pkg_manager: distro === 'centos_stream9' || distro === 'fedora42' ? 'dnf' : 'apt',
      toolkits: all.map((kit) => {
        const installed = mockInstalledToolkits.has(kit.id);
        return {
          id: kit.id,
          name: kit.name,
          installed,
          packages: kit.packages,
          missing_packages: installed ? [] : kit.packages,
        };
      }),
    };
  },

  async installPackages(toolkits: string[]): Promise<PackageInstallResponse> {
    if (isTauriRuntime()) {
      return tauriInvoke<PackageInstallResponse>('cmd_packages_install', { toolkits });
    }
    for (const k of toolkits) {
      mockInstalledToolkits.add(k);
    }
    if (toolkits.includes('desktop')) {
      mockConfig.tier = 'desktop';
      mockConfig.instances = (mockConfig.instances ?? []).map((inst) =>
        inst.id === mockConfig.active_instance_id
          ? {
              ...inst,
              tier: 'desktop',
              toolkits: Array.from(new Set([...inst.toolkits, ...toolkits])) as ToolkitId[],
            }
          : inst
      );
      mockRuntime.tier = 'desktop';
    }
    return {
      exit_code: 0,
      installed: toolkits,
      skipped: [],
      log: `Installed toolkits: ${toolkits.join(', ')}`,
    };
  },

  async pickFile(title?: string, filter?: string): Promise<string | null> {
    if (isTauriRuntime()) {
      return tauriInvoke<string | null>('cmd_pick_file', { title, filter });
    }
    return 'D:\\images\\debian13-base-0.1.0.qcow2';
  },

  async pickFolder(title?: string): Promise<string | null> {
    if (isTauriRuntime()) {
      return tauriInvoke<string | null>('cmd_pick_folder', { title });
    }
    return 'D:\\NtscVM-Data';
  },

  async saveFile(defaultName: string): Promise<string | null> {
    if (isTauriRuntime()) {
      return tauriInvoke<string | null>('cmd_save_file', { defaultName });
    }
    return `${mockConfig.storage_dir}\\captures\\${defaultName}`;
  },

  async openUrl(url: string): Promise<void> {
    if (isTauriRuntime()) {
      return tauriInvoke<void>('cmd_open_url', { url });
    }
    window.open(url, '_blank', 'noopener');
  },

  async openFolder(path: string): Promise<void> {
    if (isTauriRuntime()) {
      return tauriInvoke<void>('cmd_open_folder', { path });
    }
  },

  async diagnoseFailure(errorMessage: string): Promise<FailureDiagnosis> {
    if (isTauriRuntime()) {
      return tauriInvoke<FailureDiagnosis>('cmd_diagnose_failure', { errorMessage });
    }
    return buildMockDiagnosis(errorMessage);
  },

  async tailSerialLog(maxLines = 160): Promise<string[]> {
    if (isTauriRuntime()) {
      return tauriInvoke<string[]>('cmd_tail_serial_log', { maxLines });
    }
    return mockSerialLogLines.slice(-maxLines);
  },

  async clearDownloadCache(): Promise<CacheCleanResult> {
    if (isTauriRuntime()) {
      return tauriInvoke<CacheCleanResult>('cmd_clear_download_cache');
    }
    const res = { removed_files: mockTempCacheCount, freed_bytes: mockTempCacheBytes };
    mockTempCacheCount = 0;
    mockTempCacheBytes = 0;
    return res;
  },

  async detectHostProxy(): Promise<HostProxyDetection> {
    if (isTauriRuntime()) {
      return tauriInvoke<HostProxyDetection>('cmd_detect_host_proxy');
    }
    return {
      detected_port: 7897,
      source: 'windows_system_proxy',
      candidates_checked: [7897, 7890, 10808, 10809, 2080, 1080, 8080, 8118],
    };
  },

  async enableWhpx(): Promise<string> {
    if (isTauriRuntime()) {
      return tauriInvoke<string>('cmd_enable_whpx');
    }
    return DISM_WHPX_CMD;
  },

  async openInstallDir(): Promise<string> {
    if (isTauriRuntime()) {
      return tauriInvoke<string>('cmd_open_install_dir');
    }
    return 'C:\\Users\\Student\\AppData\\Local\\Programs\\NtscVM-Cage';
  },

  async openReleasesPage(): Promise<void> {
    if (isTauriRuntime()) {
      return tauriInvoke<void>('cmd_open_releases_page');
    }
    window.open('https://github.com/Asanagl/NtscVM-Cage/releases', '_blank', 'noopener');
  },

  async checkForUpdate(): Promise<UpdateCheckResult> {
    if (isTauriRuntime()) {
      return tauriInvoke<UpdateCheckResult>('cmd_check_update');
    }
    const base: UpdateCheckResult = {
      status: 'up_to_date',
      current_version: '0.2.0',
      latest_version: null,
      notes: null,
      pub_date: null,
      releases_url: 'https://github.com/Asanagl/NtscVM-Cage/releases',
      error: null,
    };
    return mockUpdateCheckOverride ? { ...base, ...mockUpdateCheckOverride } : base;
  },

  async installUpdate(
    onProgress?: (p: UpdateProgressEvent) => void
  ): Promise<UpdateInstallResult> {
    if (isTauriRuntime()) {
      let unlisten: (() => void) | undefined;
      if (onProgress) {
        const { listen } = await import('@tauri-apps/api/event');
        unlisten = await listen<UpdateProgressEvent>('ntscvm://update-progress', (evt) => {
          onProgress(evt.payload);
        });
      }
      try {
        return await tauriInvoke<UpdateInstallResult>('cmd_install_update');
      } finally {
        unlisten?.();
      }
    }
    const total = 18_400_000;
    for (const frac of [0.3, 0.7, 1.0]) {
      onProgress?.({
        phase: 'downloading',
        downloaded_bytes: Math.round(total * frac),
        total_bytes: total,
      });
      await new Promise((r) => setTimeout(r, 70));
    }
    onProgress?.({ phase: 'installing', downloaded_bytes: total, total_bytes: total });
    await new Promise((r) => setTimeout(r, 60));
    return {
      installed_version: mockUpdateCheckOverride?.latest_version ?? '0.2.1',
      restarting: true,
    };
  },

  getPtyWsUrl(runtime: RuntimeState): string | null {
    if (!runtime.agent_port || !runtime.agent_token) return null;
    return `ws://127.0.0.1:${runtime.agent_port}/v1/pty?token=${encodeURIComponent(runtime.agent_token)}`;
  },

  getNoVncWsUrl(runtime: RuntimeState): string | null {
    if (!runtime.novnc_port) return null;
    return `ws://127.0.0.1:${runtime.novnc_port}`;
  },
};

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function formatBps(bps: number): string {
  return `${formatBytes(bps)}/s`;
}

export function formatUptime(secs: number): string {
  const h = Math.floor(secs / 3600);
  const m = Math.floor((secs % 3600) / 60);
  const s = secs % 60;
  if (h > 0) return `${h}h ${m}m ${s}s`;
  if (m > 0) return `${m}m ${s}s`;
  return `${s}s`;
}

export function makePresetRule(
  preset: 'http' | 'https' | 'ssh' | 'netcat'
): Omit<PortForwardRule, 'id'> {
  const map: Record<typeof preset, { name: string; protocol: Protocol; host_port: number; guest_port: number }> = {
    http: { name: 'HTTP Web Lab', protocol: 'tcp', host_port: 8080, guest_port: 80 },
    https: { name: 'HTTPS TLS Lab', protocol: 'tcp', host_port: 8443, guest_port: 443 },
    ssh: { name: 'OpenSSH Server', protocol: 'tcp', host_port: 2222, guest_port: 22 },
    netcat: { name: 'Netcat Listener', protocol: 'tcp', host_port: 9000, guest_port: 9000 },
  };
  return {
    ...map[preset],
    bind_addr: '127.0.0.1',
    auto_detected: false,
    enabled: true,
  };
}
