import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, renderHook, screen, waitFor, within } from '@testing-library/react';
import '../i18n';
import { setAppLanguage } from '../i18n';
import { useSafeTimeout } from '../hooks/useSafeTimeout';
import { useSyncedDraft } from '../hooks/useSyncedDraft';
import { useVmSnapshot } from '../hooks/useVmSnapshot';
import { bytesToBase64, isValidPort } from '../lib/encoding';
import {
  formatBytes,
  formatUptime,
  ipc,
  makePresetRule,
  resetMockState,
} from '../lib/ipc';
import { reconcileSnapshot } from '../lib/snapshot';
import { applyTheme, THEME_STORAGE_KEY } from '../lib/theme';
import App, { computePollIntervalMs } from '../App';
import { Sidebar } from '../components/Sidebar';

const tsxSources = import.meta.glob<string>(
  ['../App.tsx', '../components/*.tsx', '../pages/*.tsx'],
  { query: '?raw', import: 'default', eager: true }
);

describe('NtscVM-Cage v0.2.0 UI, Hooks & IPC Suite', () => {
  beforeEach(() => {
    window.localStorage.clear();
    applyTheme('light');
    setAppLanguage('en-US');
    resetMockState();
    vi.restoreAllMocks();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('builds valid Agent PTY / noVNC WebSocket URLs, presets, encoding and snapshot sharing', () => {
    const ptyUrl = ipc.getPtyWsUrl({
      state: 'Running',
      tier: 'base',
      accel: 'whpx',
      agent_port: 17700,
      agent_token: 'tok+123',
      novnc_port: 16080,
      rdp_port: 13389,
      ssh_port: 2222,
      qmp_port: 14444,
    });
    expect(ptyUrl).toBe('ws://127.0.0.1:17700/v1/pty?token=tok%2B123');

    const vncUrl = ipc.getNoVncWsUrl({
      state: 'Running',
      tier: 'desktop',
      accel: 'whpx',
      agent_port: 17700,
      agent_token: 'abc',
      novnc_port: 16080,
      rdp_port: 13389,
      ssh_port: 2222,
      qmp_port: 14444,
    });
    expect(vncUrl).toBe('ws://127.0.0.1:16080');

    expect(makePresetRule('http')).toMatchObject({
      protocol: 'tcp',
      host_port: 8080,
      guest_port: 80,
      bind_addr: '127.0.0.1',
    });
    expect(formatBytes(1536)).toBe('1.5 KB');
    expect(formatUptime(3665)).toBe('1h 1m 5s');

    const payload = new Uint8Array(70_000);
    for (let i = 0; i < payload.length; i++) payload[i] = i & 0xff;
    const encoded = bytesToBase64(payload);
    expect(atob(encoded).length).toBe(payload.length);
    expect(atob(encoded).charCodeAt(65_537)).toBe(65_537 & 0xff);

    expect(isValidPort(1)).toBe(true);
    expect(isValidPort(65535)).toBe(true);
    expect(isValidPort(0)).toBe(false);
    expect(isValidPort(65536)).toBe(false);
    expect(isValidPort(80.5)).toBe(false);
    expect(isValidPort(Number.NaN)).toBe(false);
  });

  it('preserves identity in reconcileSnapshot and detects install_drive updates', async () => {
    const snap = await ipc.getSnapshot();
    const clone = JSON.parse(JSON.stringify(snap));
    expect(reconcileSnapshot(snap, clone)).toBe(snap);

    const moved = {
      ...clone,
      install_drive: {
        ...clone.install_drive,
        exe_drive: 'D:',
        on_system_drive: false,
      },
    };
    const reconciled = reconcileSnapshot(snap, moved);
    expect(reconciled).not.toBe(snap);
    expect(reconciled.install_drive?.on_system_drive).toBe(false);
  });

  it('renders BrandLogo, collapsible sidebar, instance switcher, and Light/Dark theme toggle', async () => {
    resetMockState({
      config: {
        active_instance_id: 'default',
        instances: [
          {
            id: 'default',
            name: 'Debian Lab',
            distro: 'debian13',
            tier: 'base',
            toolkits: ['net_core'],
            vcpus: 2,
            memory_mb: 1536,
            provisioned: true,
            legacy_prebuilt: true,
            created_at: '2026-12-15T00:00:00Z',
          },
          {
            id: 'ubuntu-1',
            name: 'Ubuntu Lab',
            distro: 'ubuntu2404',
            tier: 'base',
            toolkits: ['net_core', 'web_lab'],
            vcpus: 2,
            memory_mb: 2048,
            provisioned: true,
            legacy_prebuilt: false,
            created_at: '2026-12-15T01:00:00Z',
          },
        ],
      },
      runtime: { state: 'Stopped' },
    });

    const switchSpy = vi.spyOn(ipc, 'switchInstance');
    render(<App />);

    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Overview' })).toBeInTheDocument();
    });

    const logo = screen.getByTestId('brand-logo-sm');
    expect(logo.querySelector('svg')).toHaveAttribute('viewBox', '0 0 128 128');

    const sidebar = screen.getByRole('complementary', { name: 'NtscVM Cage' });
    expect(sidebar).toHaveAttribute('data-collapsed', 'false');

    const instSelect = screen.getByLabelText('Switch VM instance') as HTMLSelectElement;
    fireEvent.change(instSelect, { target: { value: 'ubuntu-1' } });
    await waitFor(() => {
      expect(switchSpy).toHaveBeenCalledWith('ubuntu-1');
    });

    fireEvent.click(screen.getByRole('button', { name: 'Toggle theme' }));
    await waitFor(() => {
      expect(document.documentElement.dataset.theme).toBe('dark');
      expect(window.localStorage.getItem(THEME_STORAGE_KEY)).toBe('dark');
    });

    fireEvent.click(screen.getByRole('button', { name: 'Collapse sidebar' }));
    expect(sidebar).toHaveAttribute('data-collapsed', 'true');
  });

  it('shows non-C drive warning banner with consequences and renders Overview telemetry & Reset dialog', async () => {
    resetMockState({
      install_drive: {
        exe_path: 'E:\\Tools\\NtscVM-Cage\\NtscVM-Cage.exe',
        exe_drive: 'E:',
        system_drive: 'C:',
        on_system_drive: false,
        storage_drive: 'E:',
      },
      health: { disk_total_gb: 64.0, primary_interface: 'enp0s3' },
      host: {
        logical_cores: 16,
        cpu_total_percent: 25.0,
        qemu_cpu_percent: 4.5,
        ram_total_mb: 32_768,
        ram_used_mb: 10_000,
        qemu_ram_mb: 1024,
      },
    });
    const confirmSpy = vi.spyOn(window, 'confirm');

    render(<App />);

    await waitFor(() => {
      expect(screen.getByText(/Running from non-system drive \(E:\)/)).toBeInTheDocument();
    });
    expect(screen.getByText(/NTFS ACL inheritance/i)).toBeInTheDocument();
    expect(screen.getByText(/enp0s3/)).toBeInTheDocument();
    expect(screen.getByText(/2\.4 \/ 64 GB/)).toBeInTheDocument();
    expect(screen.getByText(/QEMU: 4\.5%/)).toBeInTheDocument();

    // Reset button works while Running and opens custom ConfirmDialog
    fireEvent.click(screen.getByRole('button', { name: /Reset System Disk/i }));
    const dialog = await screen.findByRole('alertdialog');
    expect(confirmSpy).not.toHaveBeenCalled();
    expect(within(dialog).getByText(/Stops the VM if running/i)).toBeInTheDocument();

    fireEvent.keyDown(document, { key: 'Escape' });
    await waitFor(() => {
      expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    });
  });

  it('renders PortsPage with toggle enable/disable, open URL, strict validation, and LAN confirm', async () => {
    const toggleSpy = vi.spyOn(ipc, 'togglePortForward');
    const openUrlSpy = vi.spyOn(ipc, 'openUrl').mockResolvedValue();
    const addSpy = vi.spyOn(ipc, 'addPortForward');

    render(<App initialPage="ports" />);

    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Port Forwarding' })).toBeInTheDocument();
    });

    const toggleButtons = screen.getAllByRole('button', { name: /Disable/i });
    fireEvent.click(toggleButtons[0]);
    await waitFor(() => {
      expect(toggleSpy).toHaveBeenCalledWith('pf-http-8080', false);
    });
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Add Rule/i })).not.toBeDisabled();
    });

    const openBtns = screen.getAllByRole('button', { name: /Open URL/i });
    fireEvent.click(openBtns[0]);
    await waitFor(() => {
      expect(openUrlSpy).toHaveBeenCalled();
    });

    // Invalid port blocks submission
    fireEvent.change(screen.getByLabelText(/Host Port/i), { target: { value: '70000' } });
    fireEvent.click(screen.getByRole('button', { name: /Add Rule/i }));
    expect(addSpy).not.toHaveBeenCalled();
    await waitFor(() => {
      expect(screen.getByText(/Port must be between 1 and 65535/i)).toBeInTheDocument();
    });

    // Valid LAN 0.0.0.0 opens confirmation dialog
    fireEvent.change(screen.getByLabelText(/Host Port/i), { target: { value: '9090' } });
    fireEvent.change(screen.getByLabelText(/Bind Address/i), { target: { value: '0.0.0.0' } });
    fireEvent.click(screen.getByRole('button', { name: /Add Rule/i }));

    await waitFor(() => {
      expect(screen.getByRole('alertdialog')).toBeInTheDocument();
    });
  });

  it('renders DesktopPage upgrade view and shows copyable RDP/VNC credentials when enabled', async () => {
    resetMockState({ config: { tier: 'base' }, runtime: { tier: 'base', state: 'Running' } });
    render(<App initialPage="desktop" />);

    await waitFor(() => {
      expect(screen.getByText(/Desktop toolkit is not installed on this instance/i)).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Install Desktop Toolkit/i }));

    await waitFor(
      () => {
        expect(screen.getByRole('button', { name: /Start Embedded Desktop/i })).toBeInTheDocument();
      },
      { timeout: 3000 }
    );

    fireEvent.click(screen.getByRole('button', { name: /Show Credentials/i }));
    await waitFor(() => {
      expect(screen.getByText('mock-rdp-password')).toBeInTheDocument();
      expect(screen.getByText('mock-vnc-password')).toBeInTheDocument();
    });
  });

  it('renders ToolsPage with guest distro, USTC/TUNA/Aliyun mirror note, and installs selected toolkit', async () => {
    const installSpy = vi.spyOn(ipc, 'installPackages');
    render(<App initialPage="tools" />);

    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Toolkits' })).toBeInTheDocument();
      expect(screen.getByText(/USTC \/ TUNA \/ Aliyun/)).toBeInTheDocument();
    });

    const webCheckbox = await screen.findByLabelText(/Web & Vuln Lab/i);
    fireEvent.click(webCheckbox);
    fireEvent.click(screen.getByRole('button', { name: /Install Selected Toolkits/i }));

    await waitFor(() => {
      expect(installSpy).toHaveBeenCalledWith(['web_lab']);
      expect(screen.getByText(/Installed toolkits: web_lab/)).toBeInTheDocument();
    });
  });

  it('renders TerminalPage with localized CheatSheetDrawer and offline state in FilesPage', async () => {
    render(<App initialPage="terminal" />);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Cheat Sheet/i })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Cheat Sheet/i }));
    await waitFor(() => {
      expect(screen.getByText(/Command Cheat Sheet/i)).toBeInTheDocument();
      expect(screen.getByText(/nc -lvnp 9000/)).toBeInTheDocument();
    });

    resetMockState({ runtime: { state: 'Stopped' } });
    render(<App initialPage="files" />);
    await waitFor(() => {
      expect(screen.getByText(/Start the VM to browse and transfer files/i)).toBeInTheDocument();
    });
  });

  it('renders SettingsPage with v0.2.0 version, SSH host key import toggle, and Factory Reset dialog', async () => {
    const sshSpy = vi.spyOn(ipc, 'updateSshSettings');
    render(<App initialPage="settings" />);

    await waitFor(() => {
      expect(screen.getAllByText(/v0\.2\.0/).length).toBeGreaterThan(0);
    });

    await waitFor(() => {
      expect(screen.getByText(/ssh-ed25519/)).toBeInTheDocument();
    });

    const toggle = screen.getByRole('switch', { name: /Auto-import host public keys/i });
    expect(toggle).toHaveAttribute('aria-checked', 'true');
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute('aria-checked', 'false');

    fireEvent.click(screen.getByRole('button', { name: /Save SSH Settings/i }));
    await waitFor(() => {
      expect(sshSpy).toHaveBeenCalledWith(false, []);
    });

    fireEvent.click(screen.getByRole('button', { name: /Factory Reset/i }));
    const dialog = await screen.findByRole('alertdialog');
    expect(within(dialog).getByText(/Factory Reset\?/i)).toBeInTheDocument();
  });

  it('renders WizardPage with C-drive pros/cons, 5 distros (no Arch), USTC/TUNA/Aliyun mirrors, and deploy flow', async () => {
    render(<App initialPage="wizard" />);

    await waitFor(() => {
      expect(screen.getByText(/Windows OS Version/i)).toBeInTheDocument();
      expect(screen.getByText(/Pros of installing app binary on C:/i)).toBeInTheDocument();
      expect(screen.getByText(/Risks of running from a non-C: drive/i)).toBeInTheDocument();
    });

    expect(screen.getByText('Debian 13 (Trixie)')).toBeInTheDocument();
    expect(screen.getByText('Ubuntu 24.04 LTS')).toBeInTheDocument();
    expect(screen.getByText('CentOS Stream 9')).toBeInTheDocument();
    expect(screen.getByText('Fedora Cloud 42')).toBeInTheDocument();
    expect(screen.getByText('Kali Linux')).toBeInTheDocument();
    expect(screen.queryByText(/Arch/i)).not.toBeInTheDocument();
    expect(screen.getByText(/USTC \/ TUNA \/ Aliyun/)).toBeInTheDocument();

    fireEvent.click(screen.getByText('Ubuntu 24.04 LTS'));
    fireEvent.click(screen.getByRole('button', { name: /Probe Mirrors/i }));
    await waitFor(() => {
      expect(screen.getByText(/22 ms/)).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Create Instance & Deploy/i }));
    await waitFor(
      () => {
        expect(screen.getByText(/Instance ready/i)).toBeInTheDocument();
        expect(screen.getByText(/Live Provisioning Log/i)).toBeInTheDocument();
        expect(screen.getByText(/Guest provisioning completed cleanly/i)).toBeInTheDocument();
      },
      { timeout: 3000 }
    );
  });

  it('renders structured DiagnosisCard on Wizard deploy failure with one-click proxy & cache remediation', async () => {
    vi.spyOn(ipc, 'createInstance').mockRejectedValueOnce(
      new Error('error sending request: mirror download timed out')
    );
    const proxySpy = vi.spyOn(ipc, 'syncHostProxy');
    const cacheSpy = vi.spyOn(ipc, 'clearDownloadCache');

    render(<App initialPage="wizard" />);
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Create Instance & Deploy/i })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Create Instance & Deploy/i }));

    await waitFor(() => {
      expect(screen.getByText(/Mirror Timeout or Checksum Error/i)).toBeInTheDocument();
      expect(screen.getByText('mirror_timeout')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Detect & Sync Proxy/i }));
    await waitFor(() => {
      expect(proxySpy).toHaveBeenCalledWith(7897);
      expect(screen.getByText(/7897/)).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Clean Temp Cache/i }));
    await waitFor(() => {
      expect(cacheSpy).toHaveBeenCalled();
    });

    fireEvent.click(screen.getByRole('button', { name: /Show Raw Log/i }));
    expect(screen.getByText(/mirror download timed out/i)).toBeInTheDocument();
  });

  it('supports SettingsPage software updates, proxy auto-detect, cache cleanup, and serial log viewer', async () => {
    resetMockState({
      updateCheck: {
        status: 'available',
        current_version: '0.2.0',
        latest_version: '0.2.1',
        notes: 'Reliability fixes and updated cloud manifests.',
        pub_date: '2026-12-22T00:00:00Z',
      },
    });
    const installSpy = vi.spyOn(ipc, 'installUpdate');

    render(<App initialPage="settings" />);
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Check for Updates/i })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Check for Updates/i }));
    await waitFor(() => {
      expect(screen.getByText(/Update available: v0\.2\.1/i)).toBeInTheDocument();
      expect(screen.getByText(/Reliability fixes/i)).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Download & Install/i }));
    await waitFor(() => {
      expect(installSpy).toHaveBeenCalled();
      expect(screen.getByText(/Update installed; restarting application/i)).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Auto-Detect/i }));
    await waitFor(() => {
      expect((screen.getByLabelText(/Host Proxy Port/i) as HTMLInputElement).value).toBe('7897');
    });

    fireEvent.click(screen.getByRole('button', { name: /View Serial Log/i }));
    await waitFor(() => {
      expect(screen.getByText(/Instance Serial Log/i)).toBeInTheDocument();
      expect(screen.getByText(/listening on 0\.0\.0\.0:7700/i)).toBeInTheDocument();
    });
  });

  it('renders structured DiagnosisCard on OverviewPage when runtime reports an error', async () => {
    resetMockState({
      runtime: {
        state: 'Error',
        error_message: 'Smart App Control blocked qemu-system-x86_64.exe (OS Error 4551)',
      },
    });
    render(<App initialPage="overview" />);
    await waitFor(() => {
      expect(screen.getByText(/QEMU Runtime Blocked or Missing/i)).toBeInTheDocument();
      expect(screen.getByText('qemu_blocked')).toBeInTheDocument();
      expect(screen.getByRole('button', { name: /Open Install Dir/i })).toBeInTheDocument();
    });
  });

  it('pauses useVmSnapshot polling while document.hidden and refreshes on visibility resume', async () => {
    vi.useFakeTimers();
    const snapSpy = vi.spyOn(ipc, 'getSnapshot');
    const hiddenGetter = vi.spyOn(document, 'hidden', 'get');
    hiddenGetter.mockReturnValue(false);

    renderHook(() => useVmSnapshot(2000));
    await act(async () => {
      await Promise.resolve();
    });
    expect(snapSpy).toHaveBeenCalledTimes(1);

    hiddenGetter.mockReturnValue(true);
    await act(async () => {
      vi.advanceTimersByTime(5000);
      await Promise.resolve();
    });
    expect(snapSpy).toHaveBeenCalledTimes(1);

    hiddenGetter.mockReturnValue(false);
    await act(async () => {
      document.dispatchEvent(new Event('visibilitychange'));
      await Promise.resolve();
    });
    expect(snapSpy).toHaveBeenCalledTimes(2);
  });

  it('verifies every custom CSS class referenced in TSX exists in index.css (0 orphaned classes)', async () => {
    const fsMod = (await import(/* @vite-ignore */ 'node:fs')) as unknown as {
      readFileSync: (path: string, enc: string) => string;
    };
    const indexCssRaw = fsMod.readFileSync('src/index.css', 'utf-8');
    const cssClasses = new Set<string>();
    const cssNoComments = indexCssRaw.replace(/\/\*[\s\S]*?\*\//g, '');
    for (const m of cssNoComments.matchAll(/\.([a-zA-Z_-][a-zA-Z0-9_-]*)/g)) {
      cssClasses.add(m[1]);
    }
    const missing: string[] = [];
    for (const [filePath, src] of Object.entries(tsxSources)) {
      const staticAttrs = [...src.matchAll(/className="([^"]+)"/g)];
      const exprAttrs = [...src.matchAll(/className=\{`([^`]+)`\}/g)];
      const tokens: string[] = [];
      for (const m of staticAttrs) {
        tokens.push(...m[1].split(/\s+/));
      }
      for (const m of exprAttrs) {
        const cleaned = m[1].replace(/\$\{[^}]+\}/g, ' ');
        tokens.push(...cleaned.split(/\s+/));
        for (const interp of m[1].matchAll(/\$\{([^}]+)\}/g)) {
          // Only inspect strings after '?' in ternary expressions so comparison operands like === 'pass' aren't treated as class names
          const branchPart = interp[1].includes('?') ? interp[1].split('?').slice(1).join('?') : interp[1];
          for (const lit of branchPart.matchAll(/'([^']+)'/g)) {
            tokens.push(...lit[1].split(/\s+/));
          }
        }
      }
      for (const tok of tokens) {
        const name = tok.trim();
        if (!name) continue;
        if (!cssClasses.has(name)) {
          missing.push(`${filePath}: .${name}`);
        }
      }
    }
    expect(missing).toEqual([]);
  });

  it('routes Tauri IPC calls via __TAURI_INTERNALS__.invoke when running inside Tauri', async () => {
    const invokeMock = vi.fn().mockResolvedValueOnce({ passed: true, whpx_available: true, recommended_accel: 'whpx', checks: [], dism_command: '' });
    const prev = window.__TAURI_INTERNALS__;
    window.__TAURI_INTERNALS__ = { invoke: invokeMock };
    try {
      const doc = await ipc.runDoctor();
      expect(doc.passed).toBe(true);
      expect(invokeMock).toHaveBeenCalledWith('cmd_doctor', {}, undefined);

      invokeMock.mockResolvedValueOnce({ id: 'pf-1' });
      await ipc.addPortForward(
        {
          name: 'Test',
          protocol: 'tcp',
          bind_addr: '0.0.0.0',
          host_port: 8088,
          guest_port: 80,
          auto_detected: false,
          enabled: true,
        },
        true
      );
      expect(invokeMock).toHaveBeenCalledWith(
        'cmd_port_add',
        { rule: expect.objectContaining({ bind_addr: '0.0.0.0', host_port: 8088, confirm_lan: true }) },
        undefined
      );
    } finally {
      window.__TAURI_INTERNALS__ = prev;
    }
  });

  it('validates useSyncedDraft dirty isolation and useSafeTimeout unmount cancellation', () => {
    vi.useFakeTimers();
    const { result, rerender } = renderHook(
      ({ server }: { server: string }) => useSyncedDraft(server),
      { initialProps: { server: 'v1' } }
    );
    expect(result.current.draft).toBe('v1');
    act(() => result.current.setDraft('edited'));
    rerender({ server: 'v2' });
    expect(result.current.draft).toBe('edited'); // dirty draft preserved across polling
    act(() => result.current.markSaved());
    rerender({ server: 'v3' });
    expect(result.current.draft).toBe('v3');

    const fired = vi.fn();
    const { result: timerHook, unmount } = renderHook(() => useSafeTimeout());
    act(() => timerHook.current.schedule(fired, 500));
    unmount();
    act(() => vi.advanceTimersByTime(1000));
    expect(fired).not.toHaveBeenCalled();
  });

  it('supports FilesPage upload, download, and resetMockState clearing uploaded files', async () => {
    const uploadSpy = vi.spyOn(ipc, 'uploadFile');
    const downloadSpy = vi.spyOn(ipc, 'downloadFile');
    render(<App initialPage="files" />);

    await waitFor(() => {
      expect(screen.getByText('http_lab.py')).toBeInTheDocument();
    });

    const input = document.querySelector('input[type="file"]') as HTMLInputElement;
    expect(input).not.toBeNull();
    const file = new File([new Uint8Array([1, 2, 3, 4])], 'exploit.py', { type: 'text/plain' });
    Object.defineProperty(file, 'arrayBuffer', {
      value: async () => new Uint8Array([1, 2, 3, 4]).buffer,
    });
    fireEvent.change(input, { target: { files: [file] } });

    await waitFor(() => {
      expect(uploadSpy).toHaveBeenCalledWith('/home/ntsc', 'exploit.py', 'AQIDBA==');
      expect(screen.getByText('exploit.py')).toBeInTheDocument();
    });

    const dlBtns = screen.getAllByRole('button', { name: /^Download$/i });
    fireEvent.click(dlBtns[0]);
    await waitFor(() => {
      expect(downloadSpy).toHaveBeenCalledWith('/home/ntsc/exploit.py', undefined);
    });

    resetMockState();
    const cleanList = await ipc.listFiles('/home/ntsc');
    expect(cleanList.some((e) => e.name === 'exploit.py')).toBe(false);
  });

  it('isolates Sidebar from telemetry-only snapshot updates while Overview updates live metrics', async () => {
    const base = await ipc.getSnapshot();
    let current = base;

    for (let i = 1; i <= 5; i++) {
      const next = JSON.parse(JSON.stringify(current)) as typeof base;
      if (next.health) {
        next.health.cpu_percent = 10 + i * 7;
        next.health.rx_bps = i * 2048;
      }
      if (next.host) {
        next.host.cpu_total_percent = 20 + i;
      }
      const reconciled = reconcileSnapshot(current, next);
      expect(reconciled).not.toBe(current);
      expect(reconciled.config).toBe(current.config);
      expect(reconciled.config.instances).toBe(current.config.instances);
      expect(reconciled.runtime).toBe(current.runtime);
      current = reconciled;
    }

    // End-to-end check inside <App>: real polling tick updates Overview RAM metric without mutating Sidebar DOM
    expect((Sidebar as unknown as { $$typeof?: symbol }).$$typeof).toBe(Symbol.for('react.memo'));
    vi.useFakeTimers();
    resetMockState({ runtime: { state: 'Running' }, health: { ram_used_mb: 777 } });
    render(<App initialPage="overview" />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(50);
    });
    expect(screen.getByText(/777 \/ 1536 MB/)).toBeInTheDocument();

    const sidebar = screen.getByRole('complementary', { name: 'NtscVM Cage' });
    let sidebarMutations = 0;
    const observer = new MutationObserver((records) => {
      sidebarMutations += records.length;
    });
    observer.observe(sidebar, { childList: true, subtree: true, attributes: true, characterData: true });

    resetMockState({ runtime: { state: 'Running' }, health: { ram_used_mb: 888 } });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(2100);
    });
    expect(screen.getByText(/888 \/ 1536 MB/)).toBeInTheDocument();
    await Promise.resolve();
    observer.disconnect();
    expect(sidebarMutations).toBe(0);
  });

  it('uses adaptive polling intervals and defers lazy Terminal/Desktop mounting until visited', async () => {
    expect(computePollIntervalMs('Starting', 'overview')).toBe(1500);
    expect(computePollIntervalMs('Running', 'overview')).toBe(2000);
    expect(computePollIntervalMs('Running', 'ports')).toBe(2000);
    expect(computePollIntervalMs('Running', 'settings')).toBe(5000);
    expect(computePollIntervalMs('Stopped', 'overview')).toBe(8000);

    const resolver = vi.fn((snap: Awaited<ReturnType<typeof ipc.getSnapshot>> | null) =>
      computePollIntervalMs(snap?.runtime.state, 'overview')
    );
    const snapSpy = vi.spyOn(ipc, 'getSnapshot');
    const { unmount } = renderHook(() => useVmSnapshot(resolver));
    await waitFor(() => {
      expect(snapSpy).toHaveBeenCalledTimes(1);
      expect(resolver).toHaveBeenCalled();
    });
    unmount();

    resetMockState({ runtime: { state: 'Running' } });
    render(<App initialPage="overview" />);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Overview' })).toBeInTheDocument();
    });
    expect(document.querySelector('.xterm-host')).toBeNull();
    expect(document.querySelector('.novnc-stage')).toBeNull();

    const sidebar = screen.getByRole('complementary', { name: 'NtscVM Cage' });
    fireEvent.click(within(sidebar).getByRole('button', { name: 'Terminal' }));
    await waitFor(() => {
      expect(document.querySelector('.xterm-host')).not.toBeNull();
    });
  });

  it('lets users choose Direct vs Proxy download route in Wizard and Settings', async () => {
    const probeSpy = vi.spyOn(ipc, 'probeMirrors');
    const createSpy = vi.spyOn(ipc, 'createInstance');
    const updateProxySpy = vi.spyOn(ipc, 'updateDownloadProxy');

    const { unmount } = render(<App initialPage="wizard" />);
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Direct' })).toHaveAttribute('aria-pressed', 'true');
    });

    // Switch to Proxy with empty port -> validation blocks probe
    fireEvent.click(screen.getByRole('button', { name: 'Use Proxy' }));
    fireEvent.click(screen.getByRole('button', { name: /Probe Mirrors/i }));
    expect(probeSpy).not.toHaveBeenCalled();
    expect(screen.getByText(/valid local proxy port/i)).toBeInTheDocument();

    // Auto-detect fills 7897 and forwards (true, 7897)
    fireEvent.click(screen.getByRole('button', { name: /Auto-Detect/i }));
    await waitFor(() => {
      expect((screen.getByLabelText(/Host Proxy Port/i) as HTMLInputElement).value).toBe('7897');
    });

    fireEvent.click(screen.getByRole('button', { name: /Probe Mirrors/i }));
    await waitFor(() => {
      expect(probeSpy).toHaveBeenCalledWith('base', 'debian13', true, 7897);
    });

    fireEvent.click(screen.getByRole('button', { name: /Create Instance & Deploy/i }));
    await waitFor(() => {
      expect(createSpy).toHaveBeenCalledWith(
        expect.any(String),
        'debian13',
        expect.any(Array),
        2,
        1536,
        expect.any(Function),
        expect.any(Function),
        true,
        7897
      );
    });
    unmount();

    resetMockState({ config: { download_use_proxy: false, host_proxy_port: 7890 } });
    render(<App initialPage="settings" />);
    await waitFor(() => {
      expect(screen.getByRole('switch', { name: /Use host proxy for image probing/i })).toHaveAttribute(
        'aria-checked',
        'false'
      );
    });
    fireEvent.click(screen.getByRole('switch', { name: /Use host proxy for image probing/i }));
    await waitFor(() => {
      expect(updateProxySpy).toHaveBeenCalledWith(true, 7890);
    });
  });

  it('routes unprovisioned_image diagnosis action to Deploy Wizard from Overview', async () => {
    resetMockState({
      runtime: {
        state: 'Error',
        error_message: 'VM booted but ntscvm-agent did not become ready within 60s',
      },
    });
    render(<App initialPage="overview" />);
    await waitFor(() => {
      expect(screen.getByText('unprovisioned_image')).toBeInTheDocument();
      expect(screen.getByRole('button', { name: /Open Deploy Wizard/i })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Open Deploy Wizard/i }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Deploy Wizard' })).toBeInTheDocument();
    });
  });
});
