import React, { useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  Check,
  Copy,
  Download,
  ExternalLink,
  Globe,
  KeyRound,
  Maximize2,
  Minimize2,
  Monitor,
  Play,
  RefreshCw,
  Rocket,
  Search,
  Square,
  Terminal,
} from 'lucide-react';
import type { AppSnapshot, DesktopCredentials, DownloadProgress } from '../lib/types';
import { formatBytes, ipc } from '../lib/ipc';
import { DESKTOP_ENV_PACKAGE_SET } from '../lib/toolCatalog';
import { useSafeTimeout } from '../hooks/useSafeTimeout';
import { useToast } from '../hooks/useToast';
import { NoVncCanvas, type NoVncCanvasHandle } from '../components/NoVncCanvas';
import type { PageId } from '../components/Sidebar';

interface DesktopPageProps {
  snapshot: AppSnapshot;
  onRefresh: () => Promise<void>;
  onNavigate: (page: PageId) => void;
}

export const DesktopPage: React.FC<DesktopPageProps> = React.memo(({
  snapshot,
  onRefresh,
  onNavigate,
}) => {
  const { t } = useTranslation();
  const toast = useToast();
  const { config, runtime, health } = snapshot;

  const activeInstanceId = config.active_instance_id ?? runtime.instance_id ?? 'default';
  const activeInstance =
    config.instances?.find((i) => i.id === activeInstanceId) ?? config.instances?.[0];
  const hasDesktopToolkit =
    config.tier === 'desktop' ||
    activeInstance?.tier === 'desktop' ||
    Boolean(activeInstance?.toolkits?.includes('desktop')) ||
    Boolean(activeInstance?.custom_packages?.some((p) => DESKTOP_ENV_PACKAGE_SET.has(p)));

  const running = runtime.state === 'Running';
  const vncActive = Boolean(health?.desktop_running && health.desktop_mode === 'vnc');
  const rdpActive = Boolean(health?.desktop_running && health.desktop_mode === 'rdp');
  const sessionActive = vncActive || rdpActive;

  const vncStageWrapRef = useRef<HTMLDivElement | null>(null);
  const vncRef = useRef<NoVncCanvasHandle | null>(null);
  const { schedule } = useSafeTimeout();

  const [busy, setBusy] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [vncError, setVncError] = useState<string | null>(null);
  const [scaleViewport] = useState(true);
  const [isFullscreen, setIsFullscreen] = useState(false);
  const [reconnectKey, setReconnectKey] = useState(0);
  const [creds, setCreds] = useState<DesktopCredentials | null>(null);
  const [showCreds, setShowCreds] = useState(false);
  const [copiedKey, setCopiedKey] = useState<'rdp' | 'vnc' | 'root' | null>(null);
  const [upgradeProgress, setUpgradeProgress] = useState<DownloadProgress | null>(null);

  const loadCredentials = useCallback(async () => {
    try {
      const c = await ipc.getDesktopCredentials();
      setCreds(c);
      return c;
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
      return null;
    }
  }, []);

  useEffect(() => {
    setCreds(null);
    setShowCreds(false);
    setVncError(null);
    setErrorMsg(null);
    setUpgradeProgress(null);
  }, [activeInstanceId, config.storage_dir]);

  useEffect(() => {
    const onFsChange = () => {
      setIsFullscreen(Boolean(document.fullscreenElement));
    };
    document.addEventListener('fullscreenchange', onFsChange);
    return () => document.removeEventListener('fullscreenchange', onFsChange);
  }, []);

  useEffect(() => {
    if (running && hasDesktopToolkit && !creds) {
      void loadCredentials();
    }
  }, [running, hasDesktopToolkit, creds, loadCredentials]);

  const handleStartVnc = async () => {
    setBusy(true);
    setErrorMsg(null);
    setVncError(null);
    try {
      await loadCredentials();
      await toast.track(
        t('toast.desktopStarting'),
        () => ipc.startDesktop('vnc'),
        { success: t('toast.desktopStarted') }
      );
      setReconnectKey((k) => k + 1);
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleOpenRdp = async () => {
    setBusy(true);
    setErrorMsg(null);
    try {
      await loadCredentials();
      await toast.track(
        t('toast.desktopStarting'),
        () => ipc.openNativeRdp(),
        { success: t('toast.desktopRdpOpened') }
      );
      setShowCreds(true);
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleStopDesktop = async () => {
    setBusy(true);
    setErrorMsg(null);
    try {
      await toast.track(
        t('toast.desktopStopping'),
        () => ipc.stopDesktop(),
        { success: t('toast.desktopStopped') }
      );
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleQuickLaunch = async (app: 'firefox' | 'wireshark' | 'xfce4-terminal') => {
    if (!sessionActive) return;
    setErrorMsg(null);
    const displayPrefix = vncActive
      ? 'DISPLAY=:1'
      : 'DISPLAY=$(ls /tmp/.X11-unix 2>/dev/null | sed -n "s/^X/:/p" | head -n 1); DISPLAY=${DISPLAY:-:10}';
    const cmd =
      app === 'firefox'
        ? `${displayPrefix}; export DISPLAY; if command -v firefox-esr >/dev/null 2>&1; then nohup firefox-esr >/dev/null 2>&1 & else nohup firefox >/dev/null 2>&1 & fi`
        : app === 'wireshark'
        ? `${displayPrefix}; export DISPLAY; nohup wireshark >/dev/null 2>&1 &`
        : `${displayPrefix}; export DISPLAY; nohup xfce4-terminal >/dev/null 2>&1 &`;
    try {
      await ipc.execInGuest(cmd);
      toast.success(t('toast.desktopLaunched', { app }));
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      setErrorMsg(msg);
      toast.error(t('toast.actionFailed', { msg }));
    }
  };

  const handleUpgrade = async () => {
    setBusy(true);
    setErrorMsg(null);
    setUpgradeProgress(null);
    try {
      await toast.track(
        t('toast.desktopUpgrading'),
        () => ipc.upgradeToDesktop((p) => setUpgradeProgress(p)),
        { success: t('toast.desktopUpgraded') }
      );
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleToggleFullscreen = async () => {
    const el = vncStageWrapRef.current;
    if (!el) return;
    if (!document.fullscreenElement) {
      await el.requestFullscreen?.().catch(() => {});
    } else {
      await document.exitFullscreen?.().catch(() => {});
    }
  };

  const handleCopyPassword = async (which: 'rdp' | 'vnc' | 'root', val: string) => {
    await navigator.clipboard?.writeText(val).catch(() => {});
    setCopiedKey(which);
    schedule(() => setCopiedKey(null), 1500);
  };

  if (!hasDesktopToolkit) {
    const pct =
      upgradeProgress && upgradeProgress.total_bytes > 0
        ? Math.round((upgradeProgress.downloaded_bytes / upgradeProgress.total_bytes) * 100)
        : 0;
    const needsStartFirst = Boolean(!running && activeInstance && !activeInstance.legacy_prebuilt);
    return (
      <div className="section-gap">
        <div className="page-header">
          <h1 className="page-title">{t('desktop.title')}</h1>
        </div>
        {errorMsg && (
          <div className="notice-banner error" role="alert">
            {errorMsg}
          </div>
        )}
        <section className="card" style={{ padding: 24 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 10, marginBottom: 8 }}>
            <Monitor size={18} style={{ color: 'var(--accent-blue)' }} />
            <h2 className="section-label" style={{ margin: 0 }}>{t('desktop.upgradeRequired')}</h2>
          </div>
          <p className="section-desc" style={{ marginBottom: 14 }}>
            {needsStartFirst ? t('desktop.upgradeStartFirst') : t('desktop.upgradeDesc')}
          </p>
          <div className="btn-group">
            {needsStartFirst ? (
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => onNavigate('overview')}
              >
                <Rocket size={15} />
                <span>{t('terminal.goOverview')}</span>
              </button>
            ) : (
              <button
                type="button"
                className="btn btn-primary"
                disabled={busy}
                onClick={handleUpgrade}
              >
                <Download size={15} />
                <span>{busy ? t('desktop.upgrading') : t('desktop.upgradeBtn')}</span>
              </button>
            )}
          </div>
          {upgradeProgress && (
            <div style={{ marginTop: 14 }}>
              <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 12, marginBottom: 6 }}>
                <span>{upgradeProgress.stage_message || upgradeProgress.phase}</span>
                <span className="font-mono-code">
                  {upgradeProgress.total_bytes > 0
                    ? `${formatBytes(upgradeProgress.downloaded_bytes)} / ${formatBytes(upgradeProgress.total_bytes)}`
                    : `${pct}%`}
                </span>
              </div>
              <div className="hairline-track thick stacked">
                <div
                  className="hairline-layer"
                  style={{
                    transform: `scaleX(${(pct / 100).toFixed(4)})`,
                    background: 'var(--accent-primary)',
                  }}
                />
              </div>
            </div>
          )}
        </section>
      </div>
    );
  }

  if (!running) {
    return (
      <div className="section-gap">
        <div className="page-header">
          <h1 className="page-title">{t('desktop.title')}</h1>
        </div>
        <div className="card" style={{ padding: 24 }}>
          <div style={{ fontSize: 13, color: 'var(--text-secondary)', marginBottom: 12 }}>
            {t('desktop.notRunning')}
          </div>
          <button type="button" className="btn btn-primary btn-sm" onClick={() => onNavigate('overview')}>
            <Rocket size={14} />
            <span>{t('terminal.goOverview')}</span>
          </button>
        </div>
      </div>
    );
  }

  const wsUrl = ipc.getNoVncWsUrl(runtime);

  return (
    <div className="section-gap">
      <div className="page-header">
        <h1 className="page-title">{t('desktop.title')}</h1>
        <div className="btn-group">
          {!vncActive && (
            <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={busy}
              onClick={handleStartVnc}
            >
              <Play size={14} />
              <span>{t('desktop.startVnc')}</span>
            </button>
          )}
          <button
            type="button"
            className="btn btn-sm"
            disabled={busy}
            onClick={handleOpenRdp}
          >
            <ExternalLink size={14} />
            <span>{t('desktop.openRdpClient')}</span>
          </button>
          {sessionActive && (
            <button
              type="button"
              className="btn btn-danger-outline btn-sm"
              disabled={busy}
              onClick={handleStopDesktop}
            >
              <Square size={13} />
              <span>{t('desktop.stopDesktop')}</span>
            </button>
          )}
          <button
            type="button"
            className="btn btn-sm"
            onClick={async () => {
              if (!creds) await loadCredentials();
              setShowCreds((s) => !s);
            }}
          >
            <KeyRound size={13} />
            <span>{t('desktop.refreshCreds')}</span>
          </button>
          <button
            type="button"
            className="btn btn-sm"
            disabled={!sessionActive}
            onClick={() => handleQuickLaunch('firefox')}
          >
            <Globe size={13} />
            <span>{t('desktop.launchFirefox')}</span>
          </button>
          <button
            type="button"
            className="btn btn-sm"
            disabled={!sessionActive}
            onClick={() => handleQuickLaunch('wireshark')}
          >
            <Search size={13} />
            <span>{t('desktop.launchWireshark')}</span>
          </button>
          <button
            type="button"
            className="btn btn-sm"
            disabled={!sessionActive}
            onClick={() => handleQuickLaunch('xfce4-terminal')}
          >
            <Terminal size={13} />
            <span>{t('desktop.launchTerminal')}</span>
          </button>
          {vncActive && (
            <>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => {
                  setVncError(null);
                  setReconnectKey((k) => k + 1);
                }}
              >
                <RefreshCw size={13} />
                <span>{t('desktop.reconnect')}</span>
              </button>
              <button
                type="button"
                className="btn btn-sm"
                onClick={handleToggleFullscreen}
              >
                {isFullscreen ? <Minimize2 size={13} /> : <Maximize2 size={13} />}
                <span>{isFullscreen ? t('desktop.exitFullscreen') : t('desktop.fullscreen')}</span>
              </button>
            </>
          )}
        </div>
      </div>

      {(errorMsg || vncError) && (
        <div className="notice-banner error" role="alert">
          {errorMsg || vncError || t('desktop.vncError')}
        </div>
      )}

      {(showCreds || rdpActive) && creds && (
        <section className="card">
          <div className="row-between" style={{ marginBottom: 12 }}>
            <h2 className="section-label" style={{ margin: 0 }}>{t('desktop.rdpCredsTitle')}</h2>
            {rdpActive && <span className="tag-subtle tag-ok">{t('desktop.statusRdp')}</span>}
          </div>
          <div className="divider-list">
            <div className="divider-row">
              <span style={{ fontSize: 12, color: 'var(--text-secondary)' }}>{t('desktop.rdpAddr')}</span>
              <span className="font-mono-code">127.0.0.1:{runtime.rdp_port ?? 13389}</span>
            </div>
            <div className="divider-row">
              <span style={{ fontSize: 12, color: 'var(--text-secondary)' }}>{t('desktop.rdpUser')}</span>
              <span className="font-mono-code">{creds.username}</span>
            </div>
            <div className="divider-row">
              <span style={{ fontSize: 12, color: 'var(--text-secondary)' }}>{t('desktop.rdpPass')}</span>
              <div className="btn-group">
                <span className="font-mono-code">{creds.rdp_password}</span>
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => handleCopyPassword('rdp', creds.rdp_password)}
                >
                  {copiedKey === 'rdp' ? <Check size={13} /> : <Copy size={13} />}
                  <span>{copiedKey === 'rdp' ? t('wizard.copied') : t('desktop.copyPass')}</span>
                </button>
              </div>
            </div>
            <div className="divider-row">
              <span style={{ fontSize: 12, color: 'var(--text-secondary)' }}>{t('desktop.vncPass')}</span>
              <div className="btn-group">
                <span className="font-mono-code">{creds.vnc_password}</span>
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => handleCopyPassword('vnc', creds.vnc_password)}
                >
                  {copiedKey === 'vnc' ? <Check size={13} /> : <Copy size={13} />}
                  <span>{copiedKey === 'vnc' ? t('wizard.copied') : t('desktop.copyPass')}</span>
                </button>
              </div>
            </div>
            {creds.root_password && (
              <div className="divider-row">
                <span style={{ fontSize: 12, color: 'var(--text-secondary)' }}>{t('desktop.rootPass')}</span>
                <div className="btn-group">
                  <span className="font-mono-code">{creds.root_password}</span>
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => handleCopyPassword('root', creds.root_password!)}
                  >
                    {copiedKey === 'root' ? <Check size={13} /> : <Copy size={13} />}
                    <span>{copiedKey === 'root' ? t('wizard.copied') : t('desktop.copyPass')}</span>
                  </button>
                </div>
              </div>
            )}
          </div>
        </section>
      )}

      <div ref={vncStageWrapRef} className="workspace-frame" style={{ minHeight: 540 }}>
        <NoVncCanvas
          ref={vncRef}
          wsUrl={wsUrl}
          password={creds?.vnc_password}
          reconnectKey={reconnectKey}
          connected={vncActive}
          scaleViewport={scaleViewport}
          onError={setVncError}
        />
      </div>
    </div>
  );
});

DesktopPage.displayName = 'DesktopPage';
