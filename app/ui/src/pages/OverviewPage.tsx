import React, { useEffect, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  AlertTriangle,
  FolderOpen,
  Globe,
  Loader2,
  Monitor,
  Network,
  Play,
  RefreshCw,
  Rocket,
  RotateCcw,
  Shield,
  Square,
  Terminal,
} from 'lucide-react';
import type {
  AppSnapshot,
  FailureDiagnosis,
  RemediationAction,
  RemediationActionKind,
} from '../lib/types';
import { formatBytes, ipc } from '../lib/ipc';
import type { TelemetrySample } from '../hooks/useTelemetryHistory';
import type { DeployQueueController, DeployQueueItem } from '../hooks/useDeployQueue';
import { useToast } from '../hooks/useToast';
import { HostFootprintCard } from '../components/HostFootprintCard';
import { DeployQueuePanel } from '../components/DeployQueuePanel';
import { InstanceManagerCard } from '../components/InstanceManagerCard';
import { NetworkMap } from '../components/NetworkMap';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { DiagnosisCard } from '../components/DiagnosisCard';
import type { PageId } from '../components/Sidebar';

interface OverviewPageProps {
  snapshot: AppSnapshot;
  telemetrySamples: TelemetrySample[];
  deployQueue?: DeployQueueController;
  onSwitchInstance?: (id: string) => Promise<void>;
  onRefresh: () => Promise<void>;
  onNavigate: (page: PageId) => void;
}

export const OverviewPage: React.FC<OverviewPageProps> = React.memo(
  ({ snapshot, telemetrySamples, deployQueue, onSwitchInstance, onRefresh, onNavigate }) => {
    const { t } = useTranslation();
    const toast = useToast();
    const { config, runtime, health, host, install_drive, balloon } = snapshot;
    const instances = config.instances ?? [];
    const instanceStates = snapshot.instance_states ?? {};
    const activeInstanceId = config.active_instance_id ?? instances[0]?.id ?? 'default';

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

    const runAction = async (
      key: string,
      fn: () => Promise<unknown>,
      feedback?: { pending: string; success: string }
    ) => {
      setBusyAction(key);
      setActionError(null);
      try {
        if (feedback) {
          await toast.track(feedback.pending, fn, { success: feedback.success });
        } else {
          await fn();
        }
        await onRefresh();
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        setActionError(msg);
        if (!feedback) {
          toast.error(t('toast.actionFailed', { msg }));
        }
      } finally {
        setBusyAction(null);
      }
    };

    const handleToggleCapture = () => {
      if (health?.capture_active) {
        void runAction('capture', () => ipc.stopCapture(), {
          pending: t('toast.captureStopping'),
          success: t('toast.captureStopped'),
        });
      } else {
        void runAction('capture', () => ipc.startCapture(), {
          pending: t('toast.captureStarting'),
          success: t('toast.captureStarted'),
        });
      }
    };

    const handleOpenInstallDir = () => {
      if (!install_drive?.exe_path) return;
      void ipc.openFolder(install_drive.exe_path).catch((e) => setActionError(String(e)));
    };

    const handleRemediationAction = async (
      act: RemediationAction,
      retryJob?: DeployQueueItem
    ) => {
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
            if (retryJob && deployQueue) {
              deployQueue.retryJob(retryJob.id);
            } else {
              await runAction('start', () => ipc.startVm());
            }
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
              {(() => {
                const mode = (running ? runtime.network_mode : undefined) ?? activeInstance?.network?.mode ?? 'nat';
                const ip =
                  mode === 'custom_lan'
                    ? (running ? runtime.lan_ip : undefined) || activeInstance?.network?.guest_ip || '10.20.0.10'
                    : (running ? runtime.guest_ip : undefined) || activeInstance?.network?.guest_ip || '10.0.2.15';
                const badgeCls =
                  mode === 'sandbox'
                    ? 'net-mode-badge net-mode-sandbox'
                    : mode === 'custom_lan'
                    ? 'net-mode-badge net-mode-lan'
                    : 'net-mode-badge net-mode-nat';
                const NetIcon = mode === 'sandbox' ? Shield : mode === 'custom_lan' ? Network : Globe;
                const modeLabel =
                  mode === 'sandbox'
                    ? t('settings.netModeSandboxBadge')
                    : mode === 'custom_lan'
                    ? `${t('settings.netModeLanBadge')} (${activeInstance?.network?.lan_segment || 'lab-net-1'})`
                    : t('settings.netModeNatBadge');
                return (
                  <>
                    <span> &middot; </span>
                    <span className={badgeCls}>
                      <NetIcon size={12} />
                      <span>{modeLabel}</span>
                      <span className="mono net-mode-ip">{ip}</span>
                    </span>
                  </>
                );
              })()}
            </div>
            {running && typeof runtime.boot_ms === 'number' && (
              <div className="hero-boot-meta">
                {t('overview.bootMeta', {
                  secs: (runtime.boot_ms / 1000).toFixed(1),
                  mode:
                    runtime.boot_mode === 'direct'
                      ? t('overview.bootDirect')
                      : t('overview.bootFirmware'),
                })}
              </div>
            )}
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
                onClick={() =>
                  runAction('start', () => ipc.startVm(), {
                    pending: t('toast.vmStarting'),
                    success: t('toast.vmStarted'),
                  })
                }
              >
                {busyAction === 'start' || runtime.state === 'Starting' ? (
                  <Loader2 size={15} className="spin-icon" />
                ) : (
                  <Play size={15} />
                )}
                <span>
                  {busyAction === 'start' || runtime.state === 'Starting'
                    ? t('status.Starting')
                    : t('overview.start')}
                </span>
              </button>
            ) : (
              <>
                <button
                  type="button"
                  className="btn"
                  disabled={transition || busyAction !== null}
                  onClick={() =>
                    runAction('stop', () => ipc.stopVm(), {
                      pending: t('toast.vmStopping'),
                      success: t('toast.vmStopped'),
                    })
                  }
                >
                  {busyAction === 'stop' || runtime.state === 'Stopping' ? (
                    <Loader2 size={14} className="spin-icon" />
                  ) : (
                    <Square size={14} />
                  )}
                  <span>
                    {busyAction === 'stop' || runtime.state === 'Stopping'
                      ? t('status.Stopping')
                      : t('overview.stop')}
                  </span>
                </button>
                <button
                  type="button"
                  className="btn"
                  disabled={transition || busyAction !== null}
                  onClick={() =>
                    runAction('restart', () => ipc.restartVm(), {
                      pending: t('toast.vmRestarting'),
                      success: t('toast.vmRestarted'),
                    })
                  }
                >
                  <RefreshCw size={14} className={busyAction === 'restart' ? 'spin-icon' : undefined} />
                  <span>
                    {busyAction === 'restart' ? t('toast.vmRestarting') : t('overview.restart')}
                  </span>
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

        {deployQueue && deployQueue.jobs.length > 0 && (
          <DeployQueuePanel
            jobs={deployQueue.jobs}
            nowMs={deployQueue.nowMs}
            defaultExpandLogs={false}
            remediationBusy={remediationBusy}
            remediationFeedback={remediationFeedback}
            onCancel={deployQueue.cancelJob}
            onRetry={deployQueue.retryJob}
            onRemove={deployQueue.removeJob}
            onClearFinished={deployQueue.clearFinished}
            onDismissDiagnosis={deployQueue.dismissDiagnosis}
            onSwitchToInstance={(id) => {
              if (onSwitchInstance) {
                void onSwitchInstance(id);
              } else {
                void runAction(`switch-${id}`, () => ipc.switchInstance(id));
              }
            }}
            onRemediationAction={(act, job) => void handleRemediationAction(act, job)}
          />
        )}

        <HostFootprintCard
          host={host}
          running={running}
          health={health}
          balloon={balloon}
          memoryMb={config.memory_mb}
          accel={runtime.accel}
          bootMode={runtime.boot_mode}
          cpuHistory={cpuHistory}
          ramHistory={ramHistory}
        />

        <InstanceManagerCard
          instances={instances}
          activeInstanceId={activeInstanceId}
          instanceStates={instanceStates}
          runtime={runtime}
          onSwitchInstance={async (id) => {
            if (onSwitchInstance) {
              await onSwitchInstance(id);
            } else {
              await runAction(`switch-${id}`, () => ipc.switchInstance(id));
            }
          }}
          onStartInstance={async (id) => {
            await runAction(`start-${id}`, () => ipc.startInstance(id), {
              pending: t('toast.vmStarting'),
              success: t('toast.vmStarted'),
            });
          }}
          onStopInstance={async (id) => {
            await runAction(`stop-${id}`, () => ipc.stopInstance(id), {
              pending: t('toast.vmStopping'),
              success: t('toast.vmStopped'),
            });
          }}
          onDeleteInstance={async (id) => {
            await runAction(`delete-${id}`, () => ipc.deleteInstance(id), {
              pending: t('toast.vmDeleting'),
              success: t('toast.vmDeleted'),
            });
          }}
          onOpenTerminal={async (id) => {
            if (id !== activeInstanceId) {
              if (onSwitchInstance) {
                await onSwitchInstance(id);
              } else {
                await ipc.switchInstance(id);
                await onRefresh();
              }
            }
            onNavigate('terminal');
          }}
          onNewInstance={() => onNavigate('wizard')}
        />

        <NetworkMap
          running={running}
          health={health}
          portForwards={config.port_forwards}
          rxHistory={rxHistory}
          txHistory={txHistory}
          captureBusy={busyAction === 'capture'}
          network={activeInstance?.network}
          runtime={runtime}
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
            void runAction('reset', () => ipc.resetSystem(), {
              pending: t('toast.vmResetting'),
              success: t('toast.vmResetDone'),
            });
          }}
        />
      </div>
    );
  }
);

OverviewPage.displayName = 'OverviewPage';
