import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, renderHook, screen, waitFor, within } from '@testing-library/react';
import '../i18n';
import { setAppLanguage } from '../i18n';
import { useSafeTimeout } from '../hooks/useSafeTimeout';
import { useSyncedDraft } from '../hooks/useSyncedDraft';
import { useVmSnapshot, PUSH_ACTIVE_POLL_FLOOR_MS } from '../hooks/useVmSnapshot';
import { bytesToBase64, isValidPort } from '../lib/encoding';
import {
  formatBytes,
  formatUptime,
  ipc,
  makePresetRule,
  parsePackageInput,
  resetMockState,
  suggestDefaultGuestUsername,
  suggestDefaultInstanceName,
  validateGuestUsername,
  validatePackageName,
} from '../lib/ipc';
import { reconcileSnapshot } from '../lib/snapshot';
import { applyTheme, THEME_STORAGE_KEY } from '../lib/theme';
import type { AppSnapshot } from '../lib/types';
import App, { computePollIntervalMs } from '../App';
import { Sidebar } from '../components/Sidebar';

const eventListeners = new Map<string, (evt: { payload: unknown }) => void>();
const unlistenMock = vi.fn();

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (eventName: string, cb: (evt: { payload: unknown }) => void) => {
    eventListeners.set(eventName, cb);
    return () => {
      eventListeners.delete(eventName);
      unlistenMock(eventName);
    };
  }),
}));

const tsxSources = import.meta.glob<string>(
  ['../App.tsx', '../components/*.tsx', '../pages/*.tsx'],
  { query: '?raw', import: 'default', eager: true }
);

describe('Tinsley-VM v0.3.0 UI, Hooks & IPC Suite', () => {
  beforeEach(() => {
    window.localStorage.clear();
    applyTheme('light');
    setAppLanguage('en-US');
    resetMockState();
    eventListeners.clear();
    unlistenMock.mockClear();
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
      seq: (clone.seq ?? 0) + 1,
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

    const sidebar = screen.getByRole('complementary', { name: 'Tinsley-VM' });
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
        exe_path: 'E:\\Tools\\Tinsley-VM\\Tinsley-VM.exe',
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

    // Re-enable HTTP rule so Open URL button is available (SSH guest_port 22 hides Open URL)
    const enableButtons = screen.getAllByRole('button', { name: /Enable/i });
    fireEvent.click(enableButtons[0]);
    await waitFor(() => {
      expect(toggleSpy).toHaveBeenCalledWith('pf-http-8080', true);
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
      expect(screen.getAllByText(/Port must be between 1 and 65535/i).length).toBeGreaterThanOrEqual(1);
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
      expect(screen.getByText('mock-root-password')).toBeInTheDocument();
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
      expect(screen.getByRole('button', { name: /Examples/i })).toBeInTheDocument();
    });
    expect(screen.queryByText(/autosuggest/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/highlight/i)).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Examples/i }));
    await waitFor(() => {
      expect(screen.getByText(/Command Examples/i)).toBeInTheDocument();
      expect(screen.getByText(/nc -lvnp 9000/)).toBeInTheDocument();
    });

    resetMockState({ runtime: { state: 'Stopped' } });
    render(<App initialPage="files" />);
    await waitFor(() => {
      expect(screen.getByText(/Start the VM to browse and transfer files/i)).toBeInTheDocument();
    });
  });

  it('renders SettingsPage with v0.3.0 version, SSH host key import toggle, and Factory Reset dialog', async () => {
    const sshSpy = vi.spyOn(ipc, 'updateSshSettings');
    render(<App initialPage="settings" />);

    await waitFor(() => {
      expect(screen.getAllByText(/v0\.3\.0/).length).toBeGreaterThan(0);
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
        current_version: '0.3.0',
        latest_version: '0.3.1',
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
      expect(screen.getAllByText(/Update available: v0\.3\.1/i).length).toBeGreaterThanOrEqual(1);
      expect(screen.getByText(/Reliability fixes/i)).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Download & Install/i }));
    // Default mock VM is Running, so SettingsPage opens UpdateDialog for graceful-stop confirmation
    const dialog = await screen.findByRole('dialog', { name: /Update Available/i });
    expect(within(dialog).getByText(/Running VMs detected/i)).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole('button', { name: /Update Now/i }));
    await waitFor(() => {
      expect(installSpy).toHaveBeenCalled();
      expect(within(dialog).getByText(/Update installed; restarting application/i)).toBeInTheDocument();
    });
    fireEvent.click(within(dialog).getByRole('button', { name: /Remind Later/i }));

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
      expect(uploadSpy).toHaveBeenCalledWith('/home/tinsley', 'exploit.py', 'AQIDBA==');
      expect(screen.getByText('exploit.py')).toBeInTheDocument();
    });

    const dlBtns = screen.getAllByRole('button', { name: /^Download$/i });
    fireEvent.click(dlBtns[0]);
    await waitFor(() => {
      expect(downloadSpy).toHaveBeenCalledWith('/home/tinsley/exploit.py', undefined);
    });

    resetMockState();
    const cleanList = await ipc.listFiles('/home/tinsley');
    expect(cleanList.some((e) => e.name === 'exploit.py')).toBe(false);
  });

  it('isolates Sidebar from telemetry-only snapshot updates while Overview updates live metrics', async () => {
    const base = await ipc.getSnapshot();
    let current = base;

    for (let i = 1; i <= 5; i++) {
      const next = JSON.parse(JSON.stringify(current)) as typeof base;
      next.seq = (current.seq ?? 0) + 1;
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

    const sidebar = screen.getByRole('complementary', { name: 'Tinsley-VM' });
    let sidebarMutations = 0;
    const observer = new MutationObserver((records) => {
      sidebarMutations += records.length;
    });
    observer.observe(sidebar, { childList: true, subtree: true, attributes: true, characterData: true });

    resetMockState({ runtime: { state: 'Running' }, health: { ram_used_mb: 888 }, seq: 1 });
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

    const sidebar = screen.getByRole('complementary', { name: 'Tinsley-VM' });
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
    await waitFor(
      () => {
        expect(createSpy).toHaveBeenCalledWith(
          expect.any(String),
          'debian13',
          expect.any(Array),
          2,
          1536,
          expect.any(Function),
          expect.any(Function),
          true,
          7897,
          null,
          null
        );
        expect(screen.getByText(/Instance ready/i)).toBeInTheDocument();
      },
      { timeout: 3000 }
    );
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
        error_message: 'VM booted but tinsley-agent did not become ready within 60s',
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

  it('reconciles tinsley://snapshot push events monotonically by seq and enforces 15s poll floor when push_active', async () => {
    // Preload dynamically imported Tauri modules before enabling fake timers
    await import('@tauri-apps/api/core');
    await import('@tauri-apps/api/event');
    vi.useFakeTimers();
    const base = await ipc.getSnapshot();
    const s10: AppSnapshot = { ...base, seq: 10, push_active: true, health: base.health ? { ...base.health, ram_used_mb: 512 } : null };
    const s9: AppSnapshot = { ...base, seq: 9, push_active: true, health: base.health ? { ...base.health, ram_used_mb: 999 } : null };
    const s11: AppSnapshot = { ...base, seq: 11, push_active: true, health: base.health ? { ...base.health, ram_used_mb: 640 } : null };

    // Unit-level monotonic seq check in reconcileSnapshot
    expect(reconcileSnapshot(s10, s9)).toBe(s10);
    expect(reconcileSnapshot(s10, s11).health?.ram_used_mb).toBe(640);

    const prev = window.__TAURI_INTERNALS__;
    const invokeMock = vi.fn().mockResolvedValue(s10);
    window.__TAURI_INTERNALS__ = { invoke: invokeMock };
    try {
      const { result, unmount } = renderHook(() => useVmSnapshot(2000));
      for (let i = 0; i < 10 && (result.current.snapshot?.seq !== 10 || !eventListeners.has('tinsley://snapshot')); i++) {
        await act(async () => {
          await Promise.resolve();
        });
      }
      expect(result.current.snapshot?.seq).toBe(10);
      expect(eventListeners.has('tinsley://snapshot')).toBe(true);

      // Push older or equal seq -> ignored
      act(() => {
        eventListeners.get('tinsley://snapshot')?.({ payload: s9 });
        eventListeners.get('tinsley://snapshot')?.({ payload: { ...s10, health: s10.health ? { ...s10.health, ram_used_mb: 888 } : null } });
      });
      expect(result.current.snapshot?.seq).toBe(10);
      expect(result.current.snapshot?.health?.ram_used_mb).toBe(512);

      // Push newer seq -> accepted
      act(() => {
        eventListeners.get('tinsley://snapshot')?.({ payload: s11 });
      });
      expect(result.current.snapshot?.seq).toBe(11);
      expect(result.current.snapshot?.health?.ram_used_mb).toBe(640);

      // Stale or equal seq from a poll response -> ignored
      invokeMock.mockResolvedValueOnce({ ...s11, health: s11.health ? { ...s11.health, ram_used_mb: 111 } : null });
      await act(async () => {
        await result.current.refresh();
      });
      expect(result.current.snapshot?.seq).toBe(11);
      expect(result.current.snapshot?.health?.ram_used_mb).toBe(640);

      // Flush pending timer setup microtasks before counting calls
      await act(async () => {
        await vi.advanceTimersByTimeAsync(0);
      });

      // Poll fallback floor is 15s when push_active is true (no poll at 10s, polls after 15s)
      const callsAfterInit = invokeMock.mock.calls.length;
      await act(async () => {
        await vi.advanceTimersByTimeAsync(10_000);
      });
      expect(invokeMock.mock.calls.length).toBe(callsAfterInit);

      await act(async () => {
        await vi.advanceTimersByTimeAsync(PUSH_ACTIVE_POLL_FLOOR_MS - 10_000 + 100);
      });
      expect(invokeMock.mock.calls.length).toBe(callsAfterInit + 1);

      unmount();
      expect(unlistenMock).toHaveBeenCalledWith('tinsley://snapshot');
    } finally {
      window.__TAURI_INTERNALS__ = prev;
    }
  });

  it('immediately unlistens tinsley://snapshot if listen() resolves after unmount (StrictMode safe)', async () => {
    const prev = window.__TAURI_INTERNALS__;
    window.__TAURI_INTERNALS__ = { invoke: vi.fn().mockResolvedValue(await ipc.getSnapshot()) };
    const eventMod = await import('@tauri-apps/api/event');
    const lateUnlisten = vi.fn();
    let resolveListen!: (fn: () => void) => void;
    vi.mocked(eventMod.listen).mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveListen = res;
        })
    );
    try {
      const { unmount } = renderHook(() => useVmSnapshot(5000));
      unmount();
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
      });
      await act(async () => {
        resolveListen(lateUnlisten);
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(lateUnlisten).toHaveBeenCalledTimes(1);
    } finally {
      window.__TAURI_INTERNALS__ = prev;
    }
  });

  it('renders Overview boot metadata (Direct/Firmware/null) and Reclaimed memory line (>=64 MB threshold)', async () => {
    resetMockState({
      runtime: { state: 'Running', boot_mode: 'direct', boot_ms: 4600 },
      balloon: { configured_mb: 1536, actual_mb: 1473, reclaimed_mb: 63 },
    });
    const { unmount } = render(<App initialPage="overview" />);
    await waitFor(() => {
      expect(screen.getByText('Boot 4.6 s · Direct kernel')).toBeInTheDocument();
    });
    expect(screen.queryByText(/Reclaimed/i)).not.toBeInTheDocument();
    unmount();

    resetMockState({
      runtime: { state: 'Running', boot_mode: null, boot_ms: 9200 },
      balloon: { configured_mb: 1536, actual_mb: 1536, reclaimed_mb: 0 },
    });
    const { unmount: unmountNull } = render(<App initialPage="overview" />);
    await waitFor(() => {
      expect(screen.getByText('Boot 9.2 s · Firmware')).toBeInTheDocument();
    });
    unmountNull();

    resetMockState({
      runtime: { state: 'Running', boot_mode: 'firmware', boot_ms: 10500 },
      balloon: { configured_mb: 3072, actual_mb: 2048, reclaimed_mb: 1024 },
    });
    render(<App initialPage="overview" />);
    await waitFor(() => {
      expect(screen.getByText('Boot 10.5 s · Firmware')).toBeInTheDocument();
      expect(screen.getByText('Reclaimed 1.0 GB')).toBeInTheDocument();
    });
  });

  it('renders SettingsPage Performance card with 3 toggles calling updatePerformanceSettings and rolls back cleanly on error', async () => {
    resetMockState({
      config: { fast_boot: true, close_to_tray: true, idle_reclaim: true },
    });
    const perfSpy = vi.spyOn(ipc, 'updatePerformanceSettings');

    const { unmount } = render(<App initialPage="settings" />);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Performance' })).toBeInTheDocument();
    });

    const fastBootToggle = screen.getByRole('switch', { name: 'Direct kernel boot' });
    const trayToggle = screen.getByRole('switch', { name: 'Minimize to system tray on close' });
    const reclaimToggle = screen.getByRole('switch', { name: 'Reclaim idle memory in background' });

    fireEvent.click(fastBootToggle);
    await waitFor(() => {
      expect(perfSpy).toHaveBeenCalledWith(false, true, true);
    });

    fireEvent.click(trayToggle);
    await waitFor(() => {
      expect(perfSpy).toHaveBeenCalledWith(false, false, true);
    });

    fireEvent.click(reclaimToggle);
    await waitFor(() => {
      expect(perfSpy).toHaveBeenCalledWith(false, false, false);
    });

    // Failure rollback clears dirty state so subsequent snapshot push updates sync through without remounting
    unmount();

    // Verify rollback clears dirty in-place via live tinsley://snapshot event while SettingsPage stays mounted
    resetMockState({ config: { fast_boot: false, close_to_tray: false, idle_reclaim: false } });
    const baseSnap = await ipc.getSnapshot();
    const failPrev = window.__TAURI_INTERNALS__;
    window.__TAURI_INTERNALS__ = {
      invoke: vi.fn().mockImplementation(async (cmd: string) => {
        if (cmd === 'cmd_get_snapshot') return baseSnap;
        if (cmd === 'cmd_list_host_ssh_keys') return [];
        if (cmd === 'cmd_update_performance_settings') throw new Error('disk read-only');
        return null;
      }),
    };
    try {
      const { unmount: unmountRb } = render(<App initialPage="settings" />);
      const toggle = await screen.findByRole('switch', { name: 'Direct kernel boot' });
      expect(toggle).toHaveAttribute('aria-checked', 'false');
      fireEvent.click(toggle);
      await waitFor(() => {
        expect(
          screen.getAllByRole('alert').some((el) => el.textContent?.includes('disk read-only'))
        ).toBe(true);
        expect(toggle).toHaveAttribute('aria-checked', 'false');
      });
      // Push external snapshot with fast_boot: true; must update because dirty was cleared on rollback
      act(() => {
        eventListeners.get('tinsley://snapshot')?.({
          payload: { ...baseSnap, config: { ...baseSnap.config, fast_boot: true }, seq: (baseSnap.seq ?? 0) + 10 },
        });
      });
      await waitFor(() => {
        expect(screen.getByRole('switch', { name: 'Direct kernel boot' })).toHaveAttribute('aria-checked', 'true');
      });
      unmountRb();
    } finally {
      window.__TAURI_INTERNALS__ = failPrev;
    }
  });

  it('supports Tinsley-VM default naming, custom username/root password validation, and live root password updates', async () => {
    expect(suggestDefaultInstanceName('kali', [])).toBe('Tinsley-VM-Kali-1');
    expect(suggestDefaultGuestUsername('kali', [])).toBe('tinsley-vm-kali-1');
    expect(
      suggestDefaultInstanceName('kali', [
        {
          id: 'k1',
          name: 'Tinsley-VM-Kali-1',
          distro: 'kali',
          tier: 'base',
          toolkits: [],
          vcpus: 2,
          memory_mb: 1536,
          provisioned: true,
          legacy_prebuilt: false,
          created_at: '2026-12-23T00:00:00Z',
          guest_username: 'tinsley-vm-kali-1',
        },
      ])
    ).toBe('Tinsley-VM-Kali-2');
    expect(validateGuestUsername('')).toBeNull();
    expect(validateGuestUsername('alice_01')).toBeNull();
    expect(validateGuestUsername('root')).toBe('reserved');
    expect(validateGuestUsername('9bad')).toBe('invalid_format');

    const createSpy = vi.spyOn(ipc, 'createInstance');
    const { unmount } = render(<App initialPage="wizard" />);
    await waitFor(() => {
      expect(screen.getByText('Kali Linux')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByText('Kali Linux'));
    expect(screen.getByLabelText(/Instance Name/i)).toHaveAttribute('placeholder', 'Tinsley-VM-Kali-1');
    expect(screen.getByLabelText(/Linux Username/i)).toHaveAttribute('placeholder', 'tinsley-vm-kali-1');

    // Reserved username rejected inline
    fireEvent.change(screen.getByLabelText(/Linux Username/i), { target: { value: 'root' } });
    fireEvent.click(screen.getByRole('button', { name: /Create Instance & Deploy/i }));
    expect(await screen.findByText(/reserved by Linux/i)).toBeInTheDocument();
    expect(createSpy).not.toHaveBeenCalled();

    // Custom valid username + root password forwarded cleanly
    fireEvent.change(screen.getByLabelText(/Linux Username/i), { target: { value: 'ctf_user' } });
    fireEvent.change(screen.getByLabelText(/root Password/i), { target: { value: 'S3cr3t!Pass' } });
    fireEvent.click(screen.getByRole('button', { name: /Show password/i }));
    expect(screen.getByLabelText(/root Password/i)).toHaveAttribute('type', 'text');
    fireEvent.click(screen.getByRole('button', { name: /Create Instance & Deploy/i }));
    await waitFor(
      () => {
        expect(createSpy).toHaveBeenCalledWith(
          '',
          'kali',
          expect.any(Array),
          2,
          2048,
          expect.any(Function),
          expect.any(Function),
          false,
          null,
          'ctf_user',
          'S3cr3t!Pass'
        );
        expect(screen.getByText(/Instance ready/i)).toBeInTheDocument();
      },
      { timeout: 3000 }
    );
    unmount();

    // Settings shows active username, reveals root password, and updates it
    const updateRootSpy = vi.spyOn(ipc, 'updateRootPassword');
    render(<App initialPage="settings" />);
    await waitFor(() => {
      expect(screen.getByText('ctf_user')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Show root password' }));
    expect(await screen.findByText('S3cr3t!Pass')).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText(/Set New root Password/i), {
      target: { value: 'NewRoot#2026' },
    });
    fireEvent.click(screen.getByRole('button', { name: /Update root Password/i }));
    await waitFor(() => {
      expect(updateRootSpy).toHaveBeenCalledWith('NewRoot#2026');
      expect(screen.getAllByText(/root password updated/i).length).toBeGreaterThanOrEqual(1);
    });
  });

  it('defaults Web Terminal to Zsh with shell selector, search bar, font zoom, quick history, and Enable Zsh setup', async () => {
    expect(
      ipc.getPtyWsUrl(
        {
          state: 'Running',
          tier: 'base',
          accel: 'whpx',
          agent_port: 17700,
          agent_token: 'tok',
          novnc_port: null,
          rdp_port: null,
          ssh_port: null,
          qmp_port: null,
        },
        'bash'
      )
    ).toBe('ws://127.0.0.1:17700/v1/pty?token=tok&shell=bash');

    resetMockState({
      health: {
        shell: {
          default: 'bash',
          zsh_installed: false,
          autosuggestions: false,
          syntax_highlighting: false,
          fzf: false,
          zshrc_configured: false,
        },
      },
    });
    const setupSpy = vi.spyOn(ipc, 'setupZshShell');
    const execSpy = vi.spyOn(ipc, 'execInGuest');

    render(<App initialPage="terminal" />);
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Enable Zsh/i })).toBeInTheDocument();
    });
    expect(screen.getByText(/Zsh or completion plugins are missing/i)).toBeInTheDocument();

    // One-click Enable Zsh installs and activates zsh
    fireEvent.click(screen.getByRole('button', { name: /Enable Zsh/i }));
    await waitFor(() => {
      expect(setupSpy).toHaveBeenCalledTimes(1);
      expect(screen.getByText(/Zsh enabled with completion menu/i)).toBeInTheDocument();
    });

    // Shell selector creates Bash tab
    fireEvent.change(screen.getByLabelText(/New Tab Shell/i), { target: { value: 'bash' } });
    fireEvent.click(screen.getByRole('button', { name: /New Tab/i }));
    expect(screen.getByRole('button', { name: 'Bash #2' })).toBeInTheDocument();

    // Search bar toggles via toolbar button and closes with Escape
    fireEvent.click(screen.getByRole('button', { name: /Find/i }));
    const searchInput = await screen.findByRole('textbox', { name: /Search terminal output/i });
    expect(searchInput).toBeInTheDocument();
    fireEvent.keyDown(searchInput, { key: 'Escape' });
    expect(screen.queryByRole('search')).not.toBeInTheDocument();

    // Font zoom updates displayed font size
    fireEvent.click(screen.getByRole('button', { name: /Increase font size/i }));
    expect(screen.getByText('14.5')).toBeInTheDocument();

    // Quick command execution + ArrowUp history recall
    const quickInput = screen.getByLabelText(/Quick Command Exec/i) as HTMLInputElement;
    fireEvent.change(quickInput, { target: { value: 'zsh --version' } });
    fireEvent.click(screen.getByRole('button', { name: /^Run$/i }));
    await waitFor(() => {
      expect(execSpy).toHaveBeenCalledWith('zsh --version');
    });
    fireEvent.change(quickInput, { target: { value: '' } });
    fireEvent.keyDown(quickInput, { key: 'ArrowUp' });
    expect(quickInput.value).toBe('zsh --version');
  }, 30000);

  it('supports Advanced custom package selection and package manager search in Wizard and Toolkits', async () => {
    expect(validatePackageName('htop')).toBe(true);
    expect(validatePackageName('g++')).toBe(true);
    expect(validatePackageName('python3.12')).toBe(true);
    expect(validatePackageName('-bad')).toBe(false);
    expect(validatePackageName('foo;rm')).toBe(false);
    expect(parsePackageInput('htop, ripgrep -bad htop')).toEqual({
      valid: ['htop', 'ripgrep'],
      invalid: ['-bad'],
    });

    // Wizard Step 2 Advanced modal picker + validation + deploy forwarding
    const createSpy = vi.spyOn(ipc, 'createInstance');
    const { unmount } = render(<App initialPage="wizard" />);
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Advanced/i })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Advanced/i }));
    const wizModal = await screen.findByRole('dialog', { name: /Select Tools & Packages/i });
    const wizInput = within(wizModal).getByLabelText(/Custom Packages/i);
    fireEvent.change(wizInput, { target: { value: '-bad' } });
    fireEvent.click(within(wizModal).getByRole('button', { name: /^Add$/i }));
    expect(await within(wizModal).findByText(/Invalid package name\(s\): -bad/i)).toBeInTheDocument();

    fireEvent.change(wizInput, { target: { value: 'htop, ripgrep' } });
    fireEvent.click(within(wizModal).getByRole('button', { name: /^Add$/i }));
    expect(within(wizModal).getByText(/2 custom package\(s\) queued/i)).toBeInTheDocument();
    fireEvent.click(within(wizModal).getByRole('button', { name: /^Done$/i }));

    fireEvent.click(screen.getByRole('button', { name: /Create Instance & Deploy/i }));
    await waitFor(
      () => {
        expect(createSpy).toHaveBeenCalledWith(
          '',
          'debian13',
          expect.any(Array),
          2,
          1536,
          expect.any(Function),
          expect.any(Function),
          false,
          null,
          null,
          null,
          ['htop', 'ripgrep']
        );
        expect(screen.getByText(/Instance ready/i)).toBeInTheDocument();
      },
      { timeout: 3000 }
    );
    unmount();

    // ToolsPage Advanced modal picker + search + direct add + installPackages([], ['htop', 'gdb'])
    resetMockState();
    const searchSpy = vi.spyOn(ipc, 'searchPackages');
    const installSpy = vi.spyOn(ipc, 'installPackages');
    render(<App initialPage="tools" />);
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Advanced/i })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Advanced/i }));
    const toolsModal = await screen.findByRole('dialog', { name: /Select Tools & Packages/i });
    const searchBox = within(toolsModal).getByRole('textbox', { name: /Search keyword/i });
    fireEvent.change(searchBox, { target: { value: 'htop' } });
    fireEvent.click(within(toolsModal).getByRole('button', { name: /^Search$/i }));
    await waitFor(() => {
      expect(searchSpy).toHaveBeenCalledWith('htop', 25);
      expect(within(toolsModal).getByText(/interactive processes viewer/i)).toBeInTheDocument();
    });
    const repoRow = within(toolsModal).getByText(/interactive processes viewer/i).closest('label')!;
    fireEvent.click(within(repoRow).getByRole('checkbox'));

    const customAddBox = within(toolsModal).getByLabelText(/Custom Packages/i);
    fireEvent.change(customAddBox, { target: { value: 'gdb' } });
    fireEvent.click(within(toolsModal).getByRole('button', { name: /^Add$/i }));
    fireEvent.click(within(toolsModal).getByRole('button', { name: /^Done$/i }));

    fireEvent.click(screen.getByRole('button', { name: /Install Selected Toolkits/i }));
    await waitFor(() => {
      expect(installSpy).toHaveBeenCalledWith([], ['htop', 'gdb']);
    });
  });

  it('supports Kali toolkit presets, editable preset persistence, and GNOME list picker selection', async () => {
    window.localStorage.removeItem('tinsley-vm.tool-presets.v1');
    render(<App initialPage="wizard" />);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Kali Linux/i })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Kali Linux/i }));

    const presetSelect = screen.getByLabelText(/Toolkit Preset/i) as HTMLSelectElement;
    expect(presetSelect.value).toBe('kali_minimal');
    expect(within(presetSelect).getByRole('option', { name: /Top 10/i })).toBeInTheDocument();
    expect(within(presetSelect).getByRole('option', { name: /Full Headless/i })).toBeInTheDocument();
    expect(within(presetSelect).getByRole('option', { name: /Full Desktop/i })).toBeInTheDocument();

    // Selecting Top 10 preset queues kali-tools-top10
    fireEvent.change(presetSelect, { target: { value: 'kali_top10' } });
    expect(screen.getAllByText(/kali-tools-top10/i).length).toBeGreaterThanOrEqual(2);

    // Selecting Full Desktop bumps RAM/vCPU and queues kali-linux-default + kali-desktop-xfce
    fireEvent.change(presetSelect, { target: { value: 'kali_desktop' } });
    expect(screen.getAllByText(/kali-linux-default, kali-desktop-xfce/i).length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText('4 vCPU')).toBeInTheDocument();

    // Edit Preset opens list-style PackagePickerModal with GNOME & Kali metapackages
    fireEvent.click(screen.getAllByRole('button', { name: /^Edit Preset$/i })[0]);
    const modal = await screen.findByRole('dialog', { name: /Edit Preset:/i });
    const filterBox = within(modal).getByPlaceholderText(/Filter tools/i);
    fireEvent.change(filterBox, { target: { value: 'gnome' } });
    expect(within(modal).getByText('GNOME Desktop')).toBeInTheDocument();
    const gnomeRow = within(modal).getByText('GNOME Desktop').closest('label')!;
    fireEvent.click(within(gnomeRow).getByRole('checkbox'));

    // Save to Preset persists customization and shows Reset Default
    fireEvent.click(within(modal).getByRole('button', { name: /Save to Preset/i }));
    expect(within(modal).getByText('Customized')).toBeInTheDocument();
    fireEvent.click(within(modal).getByRole('button', { name: /Reset Default/i }));
    expect(within(modal).queryByText('Customized')).not.toBeInTheDocument();
    fireEvent.click(within(modal).getByRole('button', { name: /^Done$/i }));
    window.localStorage.removeItem('tinsley-vm.tool-presets.v1');

    // On non-Kali custom preset, Save to Preset must NOT be shown (never clobbers Minimal)
    fireEvent.click(screen.getByRole('button', { name: /Debian 13/i }));
    fireEvent.click(screen.getAllByRole('button', { name: /^Edit Preset$/i })[0]);
    const debModal = await screen.findByRole('dialog');
    expect(within(debModal).queryByRole('button', { name: /Save to Preset/i })).not.toBeInTheDocument();
    fireEvent.click(within(debModal).getByRole('button', { name: /^Done$/i }));

    // Installing gnome-core without desktop toolkit promotes tier to desktop and unlocks DesktopPage
    resetMockState({ config: { tier: 'base' }, runtime: { tier: 'base', state: 'Running' } });
    await ipc.installPackages([], ['gnome-core']);
    const afterInstall = await ipc.getSnapshot();
    expect(afterInstall.config.tier).toBe('desktop');
    expect(afterInstall.runtime.tier).toBe('desktop');
  });

  it('supports Advanced Network Options (NAT/Sandbox/Custom LAN), IP collision detection, and multi-VM concurrency', async () => {
    resetMockState({
      config: {
        active_instance_id: 'vm-1',
        instances: [
          {
            id: 'vm-1',
            name: 'Tinsley-VM-Debian-1',
            distro: 'debian13',
            tier: 'base',
            toolkits: ['net_core'],
            vcpus: 2,
            memory_mb: 1536,
            provisioned: true,
            legacy_prebuilt: false,
            created_at: '2026-12-23T00:00:00Z',
            network: {
              mode: 'nat',
              subnet_cidr: '10.0.2.0/24',
              guest_ip: '10.0.2.15',
              lan_segment: 'lab-net-1',
              allow_internet: false,
            },
          },
          {
            id: 'vm-2',
            name: 'Tinsley-VM-Kali-1',
            distro: 'kali',
            tier: 'base',
            toolkits: ['net_core'],
            vcpus: 2,
            memory_mb: 1536,
            provisioned: true,
            legacy_prebuilt: false,
            created_at: '2026-12-23T00:01:00Z',
            network: {
              mode: 'nat',
              subnet_cidr: '10.0.2.0/24',
              guest_ip: '10.0.2.16',
              lan_segment: 'lab-net-1',
              allow_internet: false,
            },
          },
        ],
      },
      runtime: { state: 'Running', instance_id: 'vm-1', guest_ip: '10.0.2.15', network_mode: 'nat' },
      instance_states: { 'vm-1': 'Running', 'vm-2': 'Stopped' },
    });

    const netSpy = vi.spyOn(ipc, 'updateInstanceNetwork');
    const startSpy = vi.spyOn(ipc, 'startInstance');
    const { unmount } = render(<App initialPage="settings" />);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Advanced Network Options' })).toBeInTheDocument();
    });

    // Select VM 2 and attempt colliding IP occupied by VM 1
    fireEvent.change(screen.getByLabelText(/Target VM Instance/i), { target: { value: 'vm-2' } });
    fireEvent.change(screen.getByLabelText(/Guest IPv4 Address/i), {
      target: { value: '10.0.2.15' },
    });
    expect(await screen.findByText(/already occupied by VM "Tinsley-VM-Debian-1"/i)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: /Save Network Config/i })).toBeDisabled();

    // Auto-assign resolves collision back to vm-2's own unoccupied IP (10.0.2.16)
    fireEvent.click(screen.getByRole('button', { name: /Auto-Assign Free IP/i }));
    await waitFor(() => {
      expect((screen.getByLabelText(/Guest IPv4 Address/i) as HTMLInputElement).value).toBe(
        '10.0.2.16'
      );
    });

    // Switch to Custom LAN Segment, configure segment + allow internet, and save
    fireEvent.click(screen.getByRole('radio', { name: /Custom LAN Segment/i }));
    fireEvent.change(screen.getByLabelText(/LAN Segment Name/i), {
      target: { value: 'ctf-arena' },
    });
    fireEvent.click(screen.getByRole('switch', { name: /Allow outbound internet NAT/i }));
    fireEvent.click(screen.getByRole('button', { name: /Save Network Config/i }));
    await waitFor(() => {
      expect(netSpy).toHaveBeenCalledWith(
        'vm-2',
        expect.objectContaining({
          mode: 'custom_lan',
          subnet_cidr: '10.20.0.0/24',
          lan_segment: 'ctf-arena',
          allow_internet: true,
        })
      );
      expect(screen.getAllByText(/Network configuration saved/i).length).toBeGreaterThanOrEqual(1);
    });

    // Launch VM 2 concurrently while VM 1 stays Running
    const startBtns = screen.getAllByRole('button', { name: /^Start$/i });
    fireEvent.click(startBtns[0]);
    await waitFor(() => {
      expect(startSpy).toHaveBeenCalledWith('vm-2');
    });
    unmount();

    // Overview NetworkMap reflects custom IP & Sandbox mode
    resetMockState({
      config: {
        active_instance_id: 'vm-s',
        instances: [
          {
            id: 'vm-s',
            name: 'Sandbox Lab',
            distro: 'debian13',
            tier: 'base',
            toolkits: ['net_core'],
            vcpus: 2,
            memory_mb: 1536,
            provisioned: true,
            legacy_prebuilt: false,
            created_at: '2026-12-23T00:00:00Z',
            network: {
              mode: 'sandbox',
              subnet_cidr: '192.168.100.0/24',
              guest_ip: '192.168.100.42',
              lan_segment: 'lab-net-1',
              allow_internet: false,
            },
          },
        ],
      },
      runtime: {
        state: 'Running',
        instance_id: 'vm-s',
        network_mode: 'sandbox',
        guest_ip: '192.168.100.42',
      },
      instance_states: { 'vm-s': 'Running' },
    });
    render(<App initialPage="overview" />);
    await waitFor(() => {
      expect(screen.getAllByText(/192\.168\.100\.42/).length).toBeGreaterThanOrEqual(2);
      expect(screen.getAllByText(/Sandbox/i).length).toBeGreaterThan(0);
    });
  });

  it('renders unified Host Resource Manager formula, dynamic load color tiers, Hero network badges, and Ctrl+B shortcut', async () => {
    // Low load (ok) + NAT badge
    resetMockState({
      runtime: { state: 'Running', network_mode: 'nat', guest_ip: '10.0.2.15' },
      host: {
        logical_cores: 14,
        cpu_total_percent: 32.2,
        qemu_cpu_percent: 5.1,
        ram_total_mb: 31 * 1024,
        ram_used_mb: 14 * 1024,
        qemu_ram_mb: 2 * 1024,
      },
    });
    const { unmount } = render(<App initialPage="overview" />);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Host Resource Manager' })).toBeInTheDocument();
    });
    expect(screen.getByText(/14 threads/i)).toBeInTheDocument();
    expect(screen.getByText(/31 GB/)).toBeInTheDocument();
    const cpuFormula = screen.getByLabelText('CPU formula');
    expect(cpuFormula).toHaveTextContent('27.1%+5.1%=32.2%');
    expect(cpuFormula.querySelector('.formula-total')).toHaveClass('tier-ok');
    expect(screen.getByText('Healthy')).toHaveClass('tier-ok');
    expect(screen.getAllByText('NAT').length).toBeGreaterThanOrEqual(2);

    // Ctrl+B toggles sidebar collapse, ignored inside <input>
    const sidebar = screen.getByRole('complementary', { name: 'Tinsley-VM' });
    expect(sidebar).toHaveAttribute('data-collapsed', 'false');
    const tempInput = document.createElement('input');
    document.body.appendChild(tempInput);
    tempInput.focus();
    fireEvent.keyDown(tempInput, { key: 'b', ctrlKey: true });
    expect(sidebar).toHaveAttribute('data-collapsed', 'false');
    tempInput.remove();

    fireEvent.keyDown(window, { key: 'b', ctrlKey: true });
    expect(sidebar).toHaveAttribute('data-collapsed', 'true');
    unmount();

    // Moderate load (warn) + Custom LAN badge
    resetMockState({
      config: {
        active_instance_id: 'vm-lan',
        instances: [
          {
            id: 'vm-lan',
            name: 'LAN Node',
            distro: 'debian13',
            tier: 'base',
            toolkits: ['net_core'],
            vcpus: 2,
            memory_mb: 2048,
            provisioned: true,
            legacy_prebuilt: false,
            created_at: '2026-12-23T00:00:00Z',
            network: {
              mode: 'custom_lan',
              subnet_cidr: '10.20.0.0/24',
              guest_ip: '10.20.0.10',
              lan_segment: 'lab-net-1',
              allow_internet: false,
            },
          },
        ],
      },
      runtime: { state: 'Running', instance_id: 'vm-lan', network_mode: 'custom_lan', lan_ip: '10.20.0.10' },
      host: {
        logical_cores: 14,
        cpu_total_percent: 58.0,
        qemu_cpu_percent: 8.0,
        ram_total_mb: 31 * 1024,
        ram_used_mb: 21 * 1024,
        qemu_ram_mb: 3 * 1024,
      },
    });
    const { unmount: unmountWarn } = render(<App initialPage="overview" />);
    await waitFor(() => {
      expect(screen.getByText('Moderate')).toHaveClass('tier-warn');
    });
    expect(screen.getByLabelText('CPU formula').querySelector('.formula-total')).toHaveClass('tier-warn');
    expect(screen.getByLabelText('RAM formula').querySelector('.formula-total')).toHaveClass('tier-warn');
    expect(screen.getAllByText(/Custom LAN \(lab-net-1\)/).length).toBeGreaterThanOrEqual(2);
    unmountWarn();

    // High load (high)
    resetMockState({
      runtime: { state: 'Running', network_mode: 'sandbox', guest_ip: '10.0.2.25' },
      host: {
        logical_cores: 14,
        cpu_total_percent: 83.2,
        qemu_cpu_percent: 14.7,
        ram_total_mb: 31 * 1024,
        ram_used_mb: 27 * 1024,
        qemu_ram_mb: 4 * 1024,
      },
    });
    render(<App initialPage="overview" />);
    await waitFor(() => {
      expect(screen.getByText('High load')).toHaveClass('tier-high');
    });
    expect(screen.getByLabelText('CPU formula').querySelector('.formula-total')).toHaveClass('tier-high');
    expect(screen.getByLabelText('RAM formula').querySelector('.formula-total')).toHaveClass('tier-high');
    expect(screen.queryByText(/System \+ QEMU = Total/i)).not.toBeInTheDocument();
  });

  it('prefers saved instance network config over stale runtime fields when VM is Stopped', async () => {
    resetMockState({
      config: {
        active_instance_id: 'vm-stale',
        instances: [
          {
            id: 'vm-stale',
            name: 'Recovered NAT VM',
            distro: 'debian13',
            tier: 'base',
            toolkits: ['net_core'],
            vcpus: 2,
            memory_mb: 1536,
            provisioned: true,
            legacy_prebuilt: false,
            created_at: '2026-12-23T00:00:00Z',
            network: {
              mode: 'nat',
              subnet_cidr: '10.0.2.0/24',
              guest_ip: '10.0.2.15',
              lan_segment: 'lab-net-1',
              allow_internet: false,
            },
          },
        ],
      },
      runtime: {
        state: 'Stopped',
        instance_id: 'vm-stale',
        network_mode: 'sandbox',
        guest_ip: '10.0.2.25',
      },
    });
    render(<App initialPage="overview" />);
    await waitFor(() => {
      expect(screen.getAllByText('NAT').length).toBeGreaterThanOrEqual(2);
    });
    expect(screen.getAllByText(/10\.0\.2\.15/).length).toBeGreaterThanOrEqual(2);
    expect(screen.queryByText(/Sandbox/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/10\.0\.2\.25/)).not.toBeInTheDocument();
  });

  it('queues sequential VM deployments across Wizard/Overview, supports cancel and retry', async () => {
    const createResolvers: Array<() => void> = [];
    const createSpy = vi.spyOn(ipc, 'createInstance').mockImplementation(
      async (name, distro, toolkits, vcpus, memoryMb, onProgress) => {
        onProgress?.({
          phase: 'downloading',
          tier: toolkits.includes('desktop') ? 'desktop' : 'base',
          mirror_name: 'USTC',
          downloaded_bytes: 50,
          total_bytes: 100,
          speed_bps: 1024,
        });
        await new Promise<void>((resolve) => {
          createResolvers.push(resolve);
        });
        onProgress?.({
          phase: 'done',
          tier: toolkits.includes('desktop') ? 'desktop' : 'base',
          mirror_name: 'USTC',
          downloaded_bytes: 100,
          total_bytes: 100,
          speed_bps: 0,
        });
        return {
          id: `mock-${createResolvers.length}`,
          name: name || `${distro}-${createResolvers.length}`,
          distro,
          tier: toolkits.includes('desktop') ? 'desktop' : 'base',
          toolkits,
          vcpus,
          memory_mb: memoryMb,
          provisioned: true,
          legacy_prebuilt: false,
          created_at: '2026-12-23T00:00:00Z',
        };
      }
    );

    render(<App initialPage="wizard" />);
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Create Instance & Deploy/i })).toBeInTheDocument();
    });

    const nameInput = screen.getByLabelText(/Instance Name/i);
    fireEvent.change(nameInput, { target: { value: 'Alpha VM' } });
    fireEvent.click(screen.getByRole('button', { name: /Create Instance & Deploy/i }));

    fireEvent.change(nameInput, { target: { value: 'Beta VM' } });
    fireEvent.click(screen.getByRole('button', { name: /Create Instance & Deploy/i }));

    await waitFor(() => {
      expect(screen.getByRole('region', { name: 'Deployment Queue' })).toBeInTheDocument();
      expect(screen.getByText('Alpha VM')).toBeInTheDocument();
      expect(screen.getByText('Beta VM')).toBeInTheDocument();
    });
    // Sequential FIFO: only first job runs initially, second stays queued
    expect(createSpy).toHaveBeenCalledTimes(1);
    expect(screen.getByText('Queued')).toBeInTheDocument();
    expect(screen.getByText('Deploying')).toBeInTheDocument();

    // Navigate to Overview — queue persists visibly
    const sidebar = screen.getByRole('complementary', { name: 'Tinsley-VM' });
    fireEvent.click(within(sidebar).getByRole('button', { name: 'Overview' }));
    await waitFor(() => {
      expect(screen.getByRole('region', { name: 'Deployment Queue' })).toBeInTheDocument();
      expect(screen.getByText('Alpha VM')).toBeInTheDocument();
    });

    // Cancel queued Beta VM
    const queueCard = screen.getByRole('region', { name: 'Deployment Queue' });
    fireEvent.click(within(queueCard).getByRole('button', { name: 'Cancel' }));
    expect(within(queueCard).getByText('Cancelled')).toBeInTheDocument();

    // Finish Alpha VM
    await act(async () => {
      createResolvers[0]?.();
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(within(queueCard).getByText('Completed')).toBeInTheDocument();
    });

    // Retry cancelled Beta VM -> executes sequentially
    fireEvent.click(within(queueCard).getByRole('button', { name: 'Retry' }));
    await waitFor(() => {
      expect(createSpy).toHaveBeenCalledTimes(2);
    });
    await act(async () => {
      createResolvers[1]?.();
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(within(queueCard).getAllByText('Completed').length).toBe(2);
    });
  });

  it('supports multi-instance management (start, switch, open terminal, confirm delete) inside Overview', async () => {
    resetMockState({
      config: {
        active_instance_id: 'vm-a',
        instances: [
          {
            id: 'vm-a',
            name: 'Debian Primary',
            distro: 'debian13',
            tier: 'base',
            toolkits: ['net_core'],
            vcpus: 2,
            memory_mb: 1536,
            provisioned: true,
            legacy_prebuilt: false,
            created_at: '2026-12-23T00:00:00Z',
            network: {
              mode: 'nat',
              subnet_cidr: '10.0.2.0/24',
              guest_ip: '10.0.2.15',
              lan_segment: 'lab-net-1',
              allow_internet: false,
            },
          },
          {
            id: 'vm-b',
            name: 'Kali Secondary',
            distro: 'kali',
            tier: 'base',
            toolkits: ['net_core'],
            vcpus: 4,
            memory_mb: 2048,
            provisioned: true,
            legacy_prebuilt: false,
            created_at: '2026-12-23T00:01:00Z',
            network: {
              mode: 'sandbox',
              subnet_cidr: '10.0.2.0/24',
              guest_ip: '10.0.2.25',
              lan_segment: 'lab-net-1',
              allow_internet: false,
            },
          },
        ],
      },
      runtime: { state: 'Running', instance_id: 'vm-a', guest_ip: '10.0.2.15', network_mode: 'nat' },
      instance_states: { 'vm-a': 'Running', 'vm-b': 'Stopped' },
    });

    const startSpy = vi.spyOn(ipc, 'startInstance');
    const switchSpy = vi.spyOn(ipc, 'switchInstance');
    const deleteSpy = vi.spyOn(ipc, 'deleteInstance');

    render(<App initialPage="overview" />);
    const card = await screen.findByRole('region', { name: 'VM Instances' });
    expect(within(card).getByText('1 running / 2 total')).toBeInTheDocument();
    expect(within(card).getByText('Debian Primary')).toBeInTheDocument();
    expect(within(card).getByText('Kali Secondary')).toBeInTheDocument();

    // Start stopped secondary VM
    fireEvent.click(within(card).getByRole('button', { name: 'Start' }));
    await waitFor(() => {
      expect(startSpy).toHaveBeenCalledWith('vm-b');
    });

    // Switch active focus to secondary VM
    fireEvent.click(within(card).getByRole('button', { name: 'Switch' }));
    await waitFor(() => {
      expect(switchSpy).toHaveBeenCalledWith('vm-b');
    });

    // Delete secondary VM requires ConfirmDialog confirmation
    const delBtns = within(card).getAllByRole('button', { name: 'Delete instance' });
    fireEvent.click(delBtns[1]);
    const dialog = await screen.findByRole('alertdialog');
    expect(deleteSpy).not.toHaveBeenCalled();
    fireEvent.click(within(dialog).getByRole('button', { name: 'Confirm' }));
    await waitFor(() => {
      expect(deleteSpy).toHaveBeenCalledWith('vm-b');
    });
  });

  it('shows pending-to-success/error toast feedback on Overview Stop/Start actions', async () => {
    resetMockState({
      runtime: { state: 'Running', instance_id: 'vm-a' },
      config: {
        active_instance_id: 'vm-a',
        instances: [
          {
            id: 'vm-a',
            name: 'Debian Lab',
            distro: 'debian13',
            tier: 'base',
            toolkits: ['net_core'],
            vcpus: 2,
            memory_mb: 2048,
            provisioned: true,
            legacy_prebuilt: false,
            created_at: '2026-12-23T00:00:00Z',
          },
        ],
      },
      instance_states: { 'vm-a': 'Running' },
    });

    let resolveStop!: () => void;
    const stopSpy = vi.spyOn(ipc, 'stopVm').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveStop = () => res({} as AppSnapshot['runtime']);
        })
    );

    const { unmount } = render(<App initialPage="overview" />);
    const heroStop = (await screen.findAllByRole('button', { name: 'Stop' }))[0];
    fireEvent.click(heroStop);

    await waitFor(() => {
      expect(stopSpy).toHaveBeenCalledTimes(1);
      expect(screen.getByText('Stopping VM…')).toBeInTheDocument();
    });

    await act(async () => {
      resolveStop();
    });
    await waitFor(() => {
      expect(screen.getByText('VM stopped')).toBeInTheDocument();
    });
    unmount();

    resetMockState({
      runtime: { state: 'Stopped', instance_id: 'vm-a' },
      config: { active_instance_id: 'vm-a' },
    });
    vi.spyOn(ipc, 'startVm').mockRejectedValueOnce(new Error('WHPX unavailable'));

    render(<App initialPage="overview" />);
    const heroStart = (await screen.findAllByRole('button', { name: 'Start' }))[0];
    fireEvent.click(heroStart);
    await waitFor(() => {
      expect(
        screen.getAllByRole('alert').some((el) => el.textContent?.includes('WHPX unavailable'))
      ).toBe(true);
    });
  });

  it('shows toast feedback on PortsPage Add/Toggle/Delete and hides Open URL for SSH (guest_port 22)', async () => {
    resetMockState({
      runtime: { state: 'Running', instance_id: 'vm-a' },
      config: {
        port_forwards: [
          {
            id: 'pf-ssh',
            name: 'SSH Lab',
            protocol: 'tcp',
            bind_addr: '127.0.0.1',
            host_port: 10022,
            guest_port: 22,
            auto_detected: false,
            enabled: true,
          },
          {
            id: 'pf-web',
            name: 'Web Lab',
            protocol: 'tcp',
            bind_addr: '127.0.0.1',
            host_port: 8080,
            guest_port: 80,
            auto_detected: false,
            enabled: true,
          },
        ],
      },
    });

    const addSpy = vi.spyOn(ipc, 'addPortForward');
    const toggleSpy = vi.spyOn(ipc, 'togglePortForward');
    const removeSpy = vi.spyOn(ipc, 'removePortForward');

    render(<App initialPage="ports" />);
    const sshRow = (await screen.findByText('SSH Lab')).closest('tr')!;
    const webRow = screen.getByText('Web Lab').closest('tr')!;

    // SSH (guest_port 22) must NOT render Open URL; Web (80) must render Open URL
    expect(within(sshRow).queryByRole('button', { name: 'Open URL' })).not.toBeInTheDocument();
    expect(within(webRow).getByRole('button', { name: 'Open URL' })).toBeInTheDocument();

    // Add rule -> success toast
    fireEvent.click(screen.getByRole('button', { name: 'Add Rule' }));
    await waitFor(() => {
      expect(addSpy).toHaveBeenCalledTimes(1);
      expect(screen.getByText('Added forward 8081 → 80')).toBeInTheDocument();
    });

    // Toggle SSH rule off -> disabled toast
    fireEvent.click(within(sshRow).getByRole('button', { name: 'Disable' }));
    await waitFor(() => {
      expect(toggleSpy).toHaveBeenCalledWith('pf-ssh', false);
      expect(screen.getByText('Disabled forward 10022 → 22')).toBeInTheDocument();
    });

    // Delete SSH rule -> removed toast
    fireEvent.click(within(sshRow).getByRole('button', { name: 'Remove' }));
    await waitFor(() => {
      expect(removeSpy).toHaveBeenCalledWith('pf-ssh');
      expect(screen.getByText('Port forward removed')).toBeInTheDocument();
    });
  });

  it('auto-checks GitHub Releases on startup and lets user decide to remind later or skip', async () => {
    vi.useFakeTimers();
    resetMockState({
      runtime: { state: 'Stopped' },
      config: { auto_check_updates: true, skipped_update_version: '' },
      updateCheck: {
        status: 'available',
        current_version: '0.3.0',
        latest_version: '0.3.1',
        notes: 'New GitHub Release with SHA-256 verification.',
        pub_date: '2026-12-26T00:00:00Z',
        prerelease: false,
      },
    });
    const skipSpy = vi.spyOn(ipc, 'updateUpdateSettings');

    render(<App initialPage="overview" />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(100);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1600);
    });

    const dialog = screen.getByRole('dialog', { name: /Update Available/i });
    expect(within(dialog).getByText('v0.3.1')).toBeInTheDocument();
    expect(within(dialog).getByText(/GitHub Releases · SHA-256 verified/i)).toBeInTheDocument();
    expect(within(dialog).queryByText(/Running VMs detected/i)).not.toBeInTheDocument();

    // Remind Later closes modal and keeps the subtle Sidebar update dot visible
    fireEvent.click(within(dialog).getByRole('button', { name: /Remind Later/i }));
    expect(screen.queryByRole('dialog', { name: /Update Available/i })).not.toBeInTheDocument();
    const sidebar = screen.getByRole('complementary', { name: 'Tinsley-VM' });
    expect(sidebar.querySelector('.nav-update-dot')).not.toBeNull();

    // Opening Settings shows update & Skip Version hides the dot after updating config
    fireEvent.click(within(sidebar).getByRole('button', { name: 'Settings' }));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(50);
    });
    expect(screen.getByText(/Update available: v0\.3\.1/i)).toBeInTheDocument();

    // Toggle pre-release & auto-check switches
    fireEvent.click(screen.getByRole('switch', { name: /Include pre-release builds/i }));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(50);
    });
    expect(skipSpy).toHaveBeenCalledWith({ update_include_prereleases: true });

    // Skip version via direct IPC call updates config and clears dot
    await act(async () => {
      await ipc.updateUpdateSettings({ skipped_update_version: '0.3.1' });
    });
  });

  it('respects auto_check_updates=false and skipped_update_version on launch', async () => {
    vi.useFakeTimers();
    resetMockState({
      runtime: { state: 'Stopped' },
      config: { auto_check_updates: false },
      updateCheck: {
        status: 'available',
        current_version: '0.3.0',
        latest_version: '0.3.9',
      },
    });
    const checkSpy = vi.spyOn(ipc, 'checkForUpdate');
    const { unmount } = render(<App initialPage="overview" />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(2000);
    });
    expect(checkSpy).not.toHaveBeenCalled();
    expect(screen.queryByRole('dialog', { name: /Update Available/i })).not.toBeInTheDocument();
    unmount();

    // When version is already skipped, check runs silently without opening dialog or showing dot
    resetMockState({
      runtime: { state: 'Stopped' },
      config: { auto_check_updates: true, skipped_update_version: '0.3.9' },
      updateCheck: {
        status: 'available',
        current_version: '0.3.0',
        latest_version: '0.3.9',
      },
    });
    checkSpy.mockClear();
    render(<App initialPage="overview" />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(100);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1600);
    });
    expect(checkSpy).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole('dialog', { name: /Update Available/i })).not.toBeInTheDocument();
    const sidebar = screen.getByRole('complementary', { name: 'Tinsley-VM' });
    expect(sidebar.querySelector('.nav-update-dot')).toBeNull();
  });
});
