import React, { useEffect, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  AlertTriangle,
  Cpu,
  FolderOpen,
  HardDrive,
  Monitor,
  Play,
  RefreshCw,
  Rocket,
  RotateCcw,
  Square,
  Terminal,
  Zap,
} from 'lucide-react';
import type {
  AppSnapshot,
  FailureDiagnosis,
  RemediationAction,
  RemediationActionKind,
} from '../lib/types';
import { formatBytes, formatUptime, ipc } from '../lib/ipc';
import type { TelemetrySample } from '../hooks/useTelemetryHistory';
import { Sparkline } from '../components/Sparkline';
import { HostFootprintCard } from '../components/HostFootprintCard';
import { NetworkMap } from '../components/NetworkMap';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { DiagnosisCard } from '../components/DiagnosisCard';
import type { PageId } from '../components/Sidebar';

interface OverviewPageProps {
  snapshot: AppSnapshot;
  telemetrySamples: TelemetrySample[];
  onRefresh: () => Promise<void>;
  onNavigate: (page: PageId) => void;
}

export const OverviewPage: React.FC<OverviewPageProps> = React.memo(
  ({ snapshot, telemetrySamples, onRefresh, onNavigate }) => {
    const { t } = useTranslation();
    const { config, runtime, health, host, install_drive } = snapshot;

    const [busyAction, setBusyAction] = useState<string | null>(null);
    const [actionError, setActionError] = useState<string | null>(null);
    const [diagnosis, setDiagnosis] = useState<FailureDiagnosis | null>(null);
    const [remediationBusy, setRemediationBusy] = useState<RemediationActionKind | null>(null);
    const [remediationFeedback, setRemediationFeedback] = useState<string | null>(null);
    const [resetConfirmOpen, setResetConfirmOpen] = useState(false);

    const activeError = actionError || runtime.error_message || null;

    useEffect(() => {
      if (!activeError) {
        setDiagnosis(null);
        setRemediationFeedback(null);
        return;
      }
      let cancelled = false;
      void ipc
        .diagnoseFailure(activeError)
        .then((diag) => {
          if (!cancelled) setDiagnosis(diag);
        })
        .catch(() => {
          if (!cancelled) setDiagnosis(null);
        });
      return () => {
        cancelled = true;
      };
    }, [activeError]);

    const running = runtime.state === 'Running';
    const transition =
      runtime.state === 'Starting' ||
      runtime.state === 'Stopping' ||
      runtime.state === 'Downloading' ||
      runtime.state === 'Resetting';
    const uninitialized = runtime.state === 'Uninitialized';

    const activeInstance = useMemo(
      () =>
        config.instances?.find((i) => i.id === config.active_instance_id) ??
        config.instances?.[0],
      [config.instances, config.active_instance_id]
    );
    const activeDistro = runtime.distro ?? activeInstance?.distro ?? 'debian13';

    const cpuHistory = useMemo(() => telemetrySamples.map((s) => s.cpu), [telemetrySamples]);
    const ramHistory = useMemo(() => telemetrySamples.map((s) => s.ramMb), [telemetrySamples]);
    const rxHistory = useMemo(() => telemetrySamples.map((s) => s.rxBps), [telemetrySamples]);
    const txHistory = useMemo(() => telemetrySamples.map((s) => s.txBps), [telemetrySamples]);

    const runAction = async (key: string, fn: () => Promise<unknown>) => {
      setBusyAction(key);
      setActionError(null);
      try {
        await fn();
        await onRefresh();
      } catch (e) {
        setActionError(e instanceof Error ? e.message : String(e));
      } finally {
        setBusyAction(null);
      }
    };

    const handleToggleCapture = () => {
      if (health?.capture_active) {
        void runAction('capture', () => ipc.stopCapture());
      } else {
        void runAction('capture', () => ipc.startCapture());
      }
    };

    const handleOpenInstallDir = () => {
      if (!install_drive?.exe_path) return;
      void ipc.openFolder(install_drive.exe_path).catch((e) => setActionError(String(e)));
    };

    const handleRemediationAction = async (act: RemediationAction) => {
      setRemediationBusy(act.kind);
      setRemediationFeedback(null);
      try {
        switch (act.kind) {
          case 'enable_whpx':
            await ipc.enableWhpx();
            setRemediationFeedback(t('wizard.whpxElevatedOk'));
            break;
          case 'clear_download_cache': {
            const res = await ipc.clearDownloadCache();
            setRemediationFeedback(
              res.removed_files > 0
                ? t('settings.cacheCleaned', {
                    count: res.removed_files,
                    size: formatBytes(res.freed_bytes),
                  })
                : t('settings.cacheAlreadyClean')
            );
            break;
          }
          case 'detect_host_proxy': {
            const det = await ipc.detectHostProxy();
            if (det.detected_port) {
              await ipc.syncHostProxy(det.detected_port);
              setRemediationFeedback(
                t('settings.proxyDetected', {
                  port: det.detected_port,
                  source: det.source ?? 'local',
                })
              );
              await onRefresh();
            } else {
              setRemediationFeedback(t('settings.proxyNotFound'));
            }
            break;
          }
          case 'probe_mirrors':
            onNavigate('wizard');
            break;
          case 'migrate_storage':
            onNavigate('settings');
            break;
          case 'open_install_dir':
            await ipc.openInstallDir();
            break;
          case 'open_wizard':
            onNavigate('wizard');
            break;
          case 'export_diagnostics': {
            const res = await ipc.exportDiagnostics();
            setRemediationFeedback(t('settings.diagExported', { path: res.zip_path }));
            break;
          }
          case 'retry_deploy':
            await runAction('start', () => ipc.startVm());
            break;
        }
      } catch (e) {
        setRemediationFeedback(e instanceof Error ? e.message : String(e));
      } finally {
        setRemediationBusy(null);
      }
    };

    const statusTagCls =
      runtime.state === 'Running'
        ? 'tag tag-ok'
        : runtime.state === 'Error'
        ? 'tag tag-err'
        : transition
        ? 'tag tag-warn'
        : 'tag tag-subtle';

    return (
      <div className="section-gap">
        <div className="page-header">
          <h1 className="page-title">{t('overview.title')}</h1>
          <div className="btn-group">
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => onNavigate('terminal')}
              disabled={!running}
            >
              <Terminal size={14} />
              <span>{t('overview.openTerminal')}</span>
            </button>
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => onNavigate('desktop')}
              disabled={!running}
            >
              <Monitor size={14} />
              <span>{t('overview.openDesktop')}</span>
            </button>
          </div>
        </div>

        {install_drive && !install_drive.on_system_drive && (
          <div className="notice-banner warn" role="status">
            <div style={{ display: 'flex', alignItems: 'flex-start', gap: 10, width: '100%' }}>
              <AlertTriangle size={18} style={{ color: 'var(--status-warn)', flexShrink: 0, marginTop: 2 }} />
              <div style={{ flex: 1 }}>
                <div style={{ fontWeight: 600, marginBottom: 4 }}>
                  {t('drive.warnTitle', {
                    exeDrive: install_drive.exe_drive,
                    systemDrive: install_drive.system_drive,
                  })}
                </div>
                <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginBottom: 4 }}>
                  {t('drive.warnConsequence')}
                </div>
                <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginBottom: 10 }}>
                  {t('drive.warnAction')}
                </div>
                <div className="btn-group">
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={handleOpenInstallDir}
                  >
                    <FolderOpen size={13} />
                    <span>{t('drive.openInstallDir')}</span>
                  </button>
                  <button
                    type="button"
                    className="btn btn-primary btn-sm"
                    onClick={() => onNavigate('settings')}
                  >
                    <span>{t('drive.goSettings')}</span>
                  </button>
                </div>
              </div>
            </div>
          </div>
        )}

        {diagnosis ? (
          <DiagnosisCard
            diagnosis={diagnosis}
            busyAction={remediationBusy}
            feedback={remediationFeedback}
            onAction={handleRemediationAction}
            onDismiss={actionError ? () => setActionError(null) : undefined}
          />
        ) : (
          activeError && (
            <div className="notice-banner error" role="alert">
              {activeError}
            </div>
          )
        )}

        <section className="card hero-strip">
          <div className="hero-meta">
            <div className="hero-state-row">
              <span className="hero-state-title">
                {activeInstance?.name ?? t('instance.unnamed')}
              </span>
              <span className={statusTagCls}>{t(`status.${runtime.state}`)}</span>
              <span className="tag tag-subtle">{t(`distro.${activeDistro}`, { defaultValue: activeDistro })}</span>
            </div>
            <div className="hero-specs">
              <span>{config.vcpus} vCPU</span>
              <span> &middot; </span>
              <span>{config.memory_mb} MB RAM</span>
              <span> &middot; </span>
              <span>
                {t('overview.accelLabel')}: {runtime.accel.toUpperCase()}
              </span>
              {install_drive && (
                <>
                  <span> &middot; </span>
                  <span className="mono">
                    {t('settings.driveSummary', {
                      exeDrive: install_drive.exe_drive,
                      storageDrive: install_drive.storage_drive,
                    })}
                  </span>
                </>
              )}
              {running && runtime.ssh_port && (
                <>
                  <span> &middot; </span>
                  <span className="font-mono-code">SSH 127.0.0.1:{runtime.ssh_port}</span>
                </>
              )}
            </div>
          </div>

          <div className="btn-group">
            {uninitialized ? (
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => onNavigate('wizard')}
              >
                <Rocket size={15} />
                <span>{t('overview.wizard')}</span>
              </button>
            ) : !running ? (
              <button
                type="button"
                className="btn btn-primary"
                disabled={transition || busyAction !== null}
                onClick={() => runAction('start', () => ipc.startVm())}
              >
                <Play size={15} />
                <span>{t('overview.start')}</span>
              </button>
            ) : (
              <>
                <button
                  type="button"
                  className="btn"
                  disabled={transition || busyAction !== null}
                  onClick={() => runAction('stop', () => ipc.stopVm())}
                >
                  <Square size={14} />
                  <span>{t('overview.stop')}</span>
                </button>
                <button
                  type="button"
                  className="btn"
                  disabled={transition || busyAction !== null}
                  onClick={() => runAction('restart', () => ipc.restartVm())}
                >
                  <RefreshCw size={14} />
                  <span>{t('overview.restart')}</span>
                </button>
              </>
            )}

            {!uninitialized && (
              <button
                type="button"
                className="btn btn-danger-outline"
                disabled={transition || busyAction !== null}
                onClick={() => setResetConfirmOpen(true)}
              >
                <RotateCcw size={14} />
                <span>{t('overview.reset')}</span>
              </button>
            )}
          </div>
        </section>

        <div className="metrics-grid">
          <div className="card metric-card">
            <div className="metric-top">
              <span>{t('overview.cpu')}</span>
              <Cpu size={14} />
            </div>
            <div className="metric-value">
              {running && health ? `${health.cpu_percent.toFixed(1)}%` : '--'}
            </div>
            {running && <Sparkline values={cpuHistory} maxVal={100} color="var(--accent-blue)" />}
          </div>

          <div className="card metric-card">
            <div className="metric-top">
              <span>{t('overview.memory')}</span>
              <Zap size={14} />
            </div>
            <div className="metric-value compact">
              {running && health
                ? `${health.ram_used_mb} / ${health.ram_total_mb} MB`
                : `${config.memory_mb} MB`}
            </div>
            {running && (
              <Sparkline
                values={ramHistory}
                maxVal={health?.ram_total_mb ?? config.memory_mb}
                color="var(--status-ok)"
              />
            )}
          </div>

          <div className="card metric-card">
            <div className="metric-top">
              <span>{t('overview.disk')}</span>
              <HardDrive size={14} />
            </div>
            <div className="metric-value compact">
              {running && health
                ? `${health.disk_used_gb.toFixed(1)} / ${health.disk_total_gb.toFixed(0)} GB`
                : '--'}
            </div>
          </div>

          <div className="card metric-card">
            <div className="metric-top">
              <span>{t('overview.uptime')}</span>
              <RefreshCw size={14} />
            </div>
            <div className="metric-value compact">
              {running && health ? formatUptime(health.uptime_secs) : '--'}
            </div>
          </div>
        </div>

        {host && <HostFootprintCard host={host} />}

        <NetworkMap
          running={running}
          health={health}
          portForwards={config.port_forwards}
          rxHistory={rxHistory}
          txHistory={txHistory}
          captureBusy={busyAction === 'capture'}
          onToggleCapture={handleToggleCapture}
          onNavigatePorts={() => onNavigate('ports')}
        />

        <section className="card">
          <div className="row-between" style={{ marginBottom: 12 }}>
            <h2 className="section-label" style={{ margin: 0 }}>{t('overview.activePorts')}</h2>
            <button type="button" className="btn btn-sm btn-ghost" onClick={() => onNavigate('ports')}>
              {t('nav.ports')}
            </button>
          </div>
          {!running || !health || health.listening_ports.length === 0 ? (
            <div style={{ color: 'var(--text-muted)', fontSize: 13 }}>
              {running ? t('overview.noPorts') : t('overview.noData')}
            </div>
          ) : (
            <div className="divider-list">
              {health.listening_ports.slice(0, 6).map((lp, idx) => (
                <div key={`${lp.protocol}-${lp.port}-${idx}`} className="divider-row">
                  <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
                    <span className="tag tag-subtle font-mono-code">{lp.protocol.toUpperCase()}</span>
                    <span className="font-mono-code" style={{ fontWeight: 600 }}>
                      :{lp.port}
                    </span>
                    <span style={{ color: 'var(--text-secondary)', fontSize: 13 }}>
                      {lp.process_name}
                    </span>
                  </div>
                  <span className="font-mono-code" style={{ color: 'var(--text-muted)', fontSize: 12 }}>
                    {lp.bind_addr || '0.0.0.0'}
                  </span>
                </div>
              ))}
            </div>
          )}
        </section>

        <ConfirmDialog
          open={resetConfirmOpen}
          title={t('overview.resetConfirmTitle')}
          description={t('overview.resetConfirmDesc')}
          confirmLabel={t('dialog.confirm')}
          cancelLabel={t('dialog.cancel')}
          tone="danger"
          busy={busyAction === 'reset'}
          onCancel={() => setResetConfirmOpen(false)}
          onConfirm={() => {
            setResetConfirmOpen(false);
            void runAction('reset', () => ipc.resetSystem());
          }}
        />
      </div>
    );
  }
);

OverviewPage.displayName = 'OverviewPage';
