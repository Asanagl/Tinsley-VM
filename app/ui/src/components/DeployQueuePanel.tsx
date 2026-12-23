import React, { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  Ban,
  CheckCircle2,
  Clock,
  Download,
  Rocket,
  RotateCcw,
  Terminal,
  Trash2,
  X,
  XCircle,
} from 'lucide-react';
import type {
  DownloadProgress,
  RemediationAction,
  RemediationActionKind,
} from '../lib/types';
import { formatBps, formatBytes } from '../lib/ipc';
import type { DeployJobStatus, DeployQueueItem } from '../hooks/useDeployQueue';
import { DiagnosisCard } from './DiagnosisCard';
import { ProvisionLogPanel } from './ProvisionLogPanel';

interface DeployQueuePanelProps {
  jobs: DeployQueueItem[];
  nowMs: number;
  defaultExpandLogs?: boolean;
  remediationBusy?: RemediationActionKind | null;
  remediationFeedback?: string | null;
  onCancel: (id: string) => void;
  onRetry: (id: string) => void;
  onRemove: (id: string) => void;
  onClearFinished: () => void;
  onDismissDiagnosis?: (id: string) => void;
  onSwitchToInstance?: (instanceId: string) => void;
  onOpenOverview?: () => void;
  onRemediationAction?: (act: RemediationAction, job: DeployQueueItem) => void;
  onReloadSerialLog?: () => Promise<void>;
}

function formatElapsed(totalSecs: number): string {
  const safe = Math.max(0, totalSecs);
  const m = Math.floor(safe / 60);
  const s = safe % 60;
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

function formatPhaseLabel(p: DownloadProgress, t: (key: string) => string): string {
  switch (p.phase) {
    case 'probing':
      return t('wizard.phaseProbing');
    case 'downloading':
      return t('wizard.phaseDownloading');
    case 'verifying':
      return t('wizard.phaseVerifying');
    case 'extracting':
      return t('wizard.phaseExtracting');
    case 'initializing':
      return t('wizard.phaseInitializing');
    case 'provisioning':
      return t('wizard.phaseProvisioning');
    case 'done':
      return t('wizard.phaseDone');
    case 'error':
      return p.error || 'Error';
    default:
      return p.phase;
  }
}

function computeProgressPct(progress: DownloadProgress | null): number {
  if (!progress) return 0;
  if (progress.phase === 'done') return 100;
  if (progress.step_index != null && progress.step_total != null && progress.step_total > 0) {
    return Math.round((progress.step_index / progress.step_total) * 100);
  }
  if (progress.total_bytes > 0) {
    return Math.min(100, Math.round((progress.downloaded_bytes / progress.total_bytes) * 100));
  }
  return 10;
}

function statusTagClass(status: DeployJobStatus): string {
  switch (status) {
    case 'completed':
      return 'tag tag-ok';
    case 'running':
      return 'tag tag-warn';
    case 'failed':
      return 'tag tag-err';
    default:
      return 'tag tag-subtle';
  }
}

function statusLabelKey(status: DeployJobStatus): string {
  switch (status) {
    case 'queued':
      return 'queue.queued';
    case 'running':
      return 'queue.running';
    case 'completed':
      return 'queue.completed';
    case 'failed':
      return 'queue.failed';
    case 'cancelled':
      return 'queue.cancelled';
  }
}

export const DeployQueuePanel: React.FC<DeployQueuePanelProps> = React.memo(
  ({
    jobs,
    nowMs,
    defaultExpandLogs = false,
    remediationBusy = null,
    remediationFeedback = null,
    onCancel,
    onRetry,
    onRemove,
    onClearFinished,
    onDismissDiagnosis,
    onSwitchToInstance,
    onOpenOverview,
    onRemediationAction,
    onReloadSerialLog,
  }) => {
    const { t } = useTranslation();
    const [logOpenMap, setLogOpenMap] = useState<Record<string, boolean>>({});
    const [reloadingId, setReloadingId] = useState<string | null>(null);

    // In Wizard mode (defaultExpandLogs), auto-open logs for the active running or latest completed job
    useEffect(() => {
      if (!defaultExpandLogs) return;
      const target =
        jobs.find((j) => j.status === 'running') ??
        [...jobs].reverse().find((j) => j.status === 'completed' || j.status === 'failed');
      if (!target) return;
      setLogOpenMap((prev) => {
        if (Object.prototype.hasOwnProperty.call(prev, target.id)) return prev;
        return { ...prev, [target.id]: true };
      });
    }, [defaultExpandLogs, jobs]);

    if (jobs.length === 0) return null;

    const runningCount = jobs.filter((j) => j.status === 'running').length;
    const queuedCount = jobs.filter((j) => j.status === 'queued').length;
    const hasFinished = jobs.some((j) => j.status === 'completed' || j.status === 'cancelled');

    const toggleLog = (id: string) => {
      setLogOpenMap((prev) => ({ ...prev, [id]: !prev[id] }));
    };

    const handleReload = async (id: string) => {
      if (!onReloadSerialLog) return;
      setReloadingId(id);
      try {
        await onReloadSerialLog();
      } finally {
        setReloadingId(null);
      }
    };

    return (
      <section className="card" aria-label={t('queue.title')}>
        <div className="row-between" style={{ marginBottom: 12 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            <Download size={15} style={{ color: 'var(--accent-blue)' }} />
            <h2 className="section-label" style={{ margin: 0 }}>
              {t('queue.title')}
            </h2>
            {runningCount + queuedCount > 0 && (
              <span className="tag tag-warn">
                {t('queue.summaryActive', { running: runningCount, queued: queuedCount })}
              </span>
            )}
          </div>
          {hasFinished && (
            <button type="button" className="btn btn-sm btn-ghost" onClick={onClearFinished}>
              <Trash2 size={13} />
              <span>{t('queue.clearFinished')}</span>
            </button>
          )}
        </div>

        <div className="queue-list">
          {jobs.map((job) => {
            const name = job.createdInstance?.name || job.params.displayName;
            const pct = computeProgressPct(job.progress);
            const logsOpen = Boolean(logOpenMap[job.id]);
            const canToggleLogs =
              job.logs.length > 0 ||
              job.status === 'running' ||
              job.status === 'completed' ||
              job.status === 'failed';
            const endRef = job.finishedAt ?? nowMs;
            const elapsedSecs =
              job.startedAt != null ? Math.floor((endRef - job.startedAt) / 1000) : 0;

            const StatusIcon =
              job.status === 'completed'
                ? CheckCircle2
                : job.status === 'running'
                ? Download
                : job.status === 'failed'
                ? XCircle
                : job.status === 'cancelled'
                ? Ban
                : Clock;

            const iconColor =
              job.status === 'completed'
                ? 'var(--status-ok)'
                : job.status === 'running'
                ? 'var(--accent-blue)'
                : job.status === 'failed'
                ? 'var(--status-err)'
                : 'var(--text-muted)';

            return (
              <div key={job.id} className="queue-item">
                <div className="queue-item-head">
                  <div className="queue-item-title">
                    <StatusIcon size={15} style={{ color: iconColor, flexShrink: 0 }} />
                    <span style={{ fontWeight: 600, fontSize: 13 }}>{name}</span>
                    <span className="tag tag-subtle">
                      {t(`distro.${job.params.distro}`, { defaultValue: job.params.distro })}
                    </span>
                    <span className={statusTagClass(job.status)}>{t(statusLabelKey(job.status))}</span>
                  </div>

                  <div className="btn-group">
                    {canToggleLogs && (
                      <button
                        type="button"
                        className="btn btn-xs"
                        onClick={() => toggleLog(job.id)}
                      >
                        <Terminal size={12} />
                        <span>{logsOpen ? t('wizard.hideLogs') : t('wizard.showLogs')}</span>
                      </button>
                    )}

                    {job.status === 'queued' && (
                      <button
                        type="button"
                        className="btn btn-xs"
                        onClick={() => onCancel(job.id)}
                      >
                        <X size={12} />
                        <span>{t('queue.cancel')}</span>
                      </button>
                    )}

                    {(job.status === 'failed' || job.status === 'cancelled') && (
                      <>
                        <button
                          type="button"
                          className="btn btn-xs"
                          onClick={() => onRetry(job.id)}
                        >
                          <RotateCcw size={12} />
                          <span>{t('queue.retry')}</span>
                        </button>
                        <button
                          type="button"
                          className="btn btn-xs btn-ghost"
                          aria-label={t('queue.remove')}
                          onClick={() => onRemove(job.id)}
                        >
                          <Trash2 size={12} />
                        </button>
                      </>
                    )}

                    {job.status === 'completed' && (
                      <>
                        {job.createdInstance && onSwitchToInstance ? (
                          <button
                            type="button"
                            className="btn btn-xs"
                            onClick={() => onSwitchToInstance(job.createdInstance!.id)}
                          >
                            <Rocket size={12} />
                            <span>{t('queue.openInstance')}</span>
                          </button>
                        ) : (
                          onOpenOverview && (
                            <button type="button" className="btn btn-xs" onClick={onOpenOverview}>
                              <Rocket size={12} />
                              <span>{t('overview.title')}</span>
                            </button>
                          )
                        )}
                        <button
                          type="button"
                          className="btn btn-xs btn-ghost"
                          aria-label={t('queue.remove')}
                          onClick={() => onRemove(job.id)}
                        >
                          <Trash2 size={12} />
                        </button>
                      </>
                    )}
                  </div>
                </div>

                <div className="queue-item-meta">
                  <span>{job.params.vcpus} vCPU</span>
                  <span>&middot;</span>
                  <span>{job.params.memoryMb} MB RAM</span>
                  {job.status === 'queued' && (
                    <>
                      <span>&middot;</span>
                      <span>{t('queue.waitingTurn')}</span>
                    </>
                  )}
                  {job.status === 'running' && elapsedSecs > 0 && (
                    <>
                      <span>&middot;</span>
                      <span className="mono">{formatElapsed(elapsedSecs)}</span>
                    </>
                  )}
                  {job.status === 'completed' && elapsedSecs > 0 && (
                    <>
                      <span>&middot;</span>
                      <span className="mono">{formatElapsed(elapsedSecs)}</span>
                    </>
                  )}
                </div>

                {(job.status === 'running' || job.status === 'completed') && job.progress && (
                  <div className="queue-progress">
                    <div className="queue-progress-head">
                      <span>
                        {formatPhaseLabel(job.progress, t)}
                        {job.progress.step_index != null && job.progress.step_total != null
                          ? ` (${job.progress.step_index}/${job.progress.step_total})`
                          : ''}
                        {job.progress.stage_message ? ` - ${job.progress.stage_message}` : ''}
                      </span>
                      <span className="font-mono-code">
                        {job.progress.total_bytes > 0 && job.progress.step_total == null
                          ? `${formatBytes(job.progress.downloaded_bytes)} / ${formatBytes(
                              job.progress.total_bytes
                            )} (${formatBps(job.progress.speed_bps)})`
                          : `${pct}%`}
                      </span>
                    </div>
                    <div className="res-bar-track" role="progressbar" aria-valuenow={pct} aria-valuemin={0} aria-valuemax={100}>
                      <div
                        className={`res-bar-seg ${
                          job.status === 'completed' ? 'seg-done' : 'seg-qemu-cpu'
                        }`}
                        style={{ width: `${pct}%` }}
                      />
                    </div>
                  </div>
                )}

                {job.status === 'failed' && job.diagnosis && (
                  <div style={{ marginTop: 10 }}>
                    <DiagnosisCard
                      diagnosis={job.diagnosis}
                      busyAction={remediationBusy}
                      feedback={remediationFeedback}
                      onAction={(act) =>
                        onRemediationAction
                          ? onRemediationAction(act, job)
                          : Promise.resolve()
                      }
                      onDismiss={onDismissDiagnosis ? () => onDismissDiagnosis(job.id) : undefined}
                    />
                  </div>
                )}

                {logsOpen && (
                  <div style={{ marginTop: 10 }}>
                    <ProvisionLogPanel
                      entries={job.logs}
                      onReload={onReloadSerialLog ? () => handleReload(job.id) : undefined}
                      reloading={reloadingId === job.id}
                    />
                  </div>
                )}
              </div>
            );
          })}
        </div>
      </section>
    );
  }
);

DeployQueuePanel.displayName = 'DeployQueuePanel';
