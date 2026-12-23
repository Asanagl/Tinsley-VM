import React, { useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  Globe,
  Loader2,
  Network,
  Play,
  Plus,
  Shield,
  Square,
  Terminal,
  Trash2,
} from 'lucide-react';
import type { RuntimeState, VmInstance, VmState } from '../lib/types';
import { getEffectiveNetwork } from '../lib/ipc';
import { ConfirmDialog } from './ConfirmDialog';

interface InstanceManagerCardProps {
  instances: VmInstance[];
  activeInstanceId: string;
  instanceStates: Record<string, VmState>;
  runtime: RuntimeState;
  onSwitchInstance: (id: string) => Promise<void>;
  onStartInstance: (id: string) => Promise<void>;
  onStopInstance: (id: string) => Promise<void>;
  onDeleteInstance: (id: string) => Promise<void>;
  onOpenTerminal: (id: string) => Promise<void>;
  onNewInstance: () => void;
}

const DOT_CLASS: Record<VmState, string> = {
  Running: 'status-dot running',
  Starting: 'status-dot busy',
  Stopping: 'status-dot busy',
  Downloading: 'status-dot busy',
  Resetting: 'status-dot busy',
  Stopped: 'status-dot',
  Uninitialized: 'status-dot',
  Error: 'status-dot error',
};

function stateTagClass(state: VmState): string {
  if (state === 'Running') return 'tag tag-ok';
  if (state === 'Error') return 'tag tag-err';
  if (
    state === 'Starting' ||
    state === 'Stopping' ||
    state === 'Downloading' ||
    state === 'Resetting'
  ) {
    return 'tag tag-warn';
  }
  return 'tag tag-subtle';
}

export const InstanceManagerCard: React.FC<InstanceManagerCardProps> = React.memo(
  ({
    instances,
    activeInstanceId,
    instanceStates,
    runtime,
    onSwitchInstance,
    onStartInstance,
    onStopInstance,
    onDeleteInstance,
    onOpenTerminal,
    onNewInstance,
  }) => {
    const { t } = useTranslation();
    const [busyId, setBusyId] = useState<string | null>(null);
    const [deleteTarget, setDeleteTarget] = useState<VmInstance | null>(null);

    const resolveState = (inst: VmInstance): VmState =>
      instanceStates[inst.id] ?? (inst.id === activeInstanceId ? runtime.state : 'Stopped');

    const runningCount = instances.filter((inst) => resolveState(inst) === 'Running').length;

    const runFor = async (id: string, fn: () => Promise<void>) => {
      setBusyId(id);
      try {
        await fn();
      } finally {
        setBusyId(null);
      }
    };

    return (
      <section className="card" aria-label={t('overview.instancesTitle')}>
        <div className="row-between" style={{ marginBottom: 12 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            <h2 className="section-label" style={{ margin: 0 }}>
              {t('overview.instancesTitle')}
            </h2>
            <span className="tag tag-subtle">
              {t('overview.instancesSummary', {
                running: runningCount,
                total: instances.length,
              })}
            </span>
          </div>
          <button type="button" className="btn btn-sm" onClick={onNewInstance}>
            <Plus size={13} />
            <span>{t('instance.newBtn')}</span>
          </button>
        </div>

        {instances.length === 0 ? (
          <div style={{ fontSize: 13, color: 'var(--text-muted)' }}>
            {t('overview.noInstances')}
          </div>
        ) : (
          <div className="divider-list">
            {instances.map((inst) => {
              const st = resolveState(inst);
              const isActive = inst.id === activeInstanceId;
              const isRunning = st === 'Running';
              const isTransition =
                st === 'Starting' ||
                st === 'Stopping' ||
                st === 'Downloading' ||
                st === 'Resetting';
              const rowBusy = busyId === inst.id || isTransition;

              const effNet = getEffectiveNetwork(inst);
              const mode =
                (isActive && isRunning ? runtime.network_mode : undefined) ?? effNet.mode;
              const ip =
                mode === 'custom_lan'
                  ? (isActive && isRunning ? runtime.lan_ip : undefined) || effNet.guest_ip
                  : (isActive && isRunning ? runtime.guest_ip : undefined) || effNet.guest_ip;
              const NetIcon =
                mode === 'sandbox' ? Shield : mode === 'custom_lan' ? Network : Globe;
              const badgeCls =
                mode === 'sandbox'
                  ? 'net-mode-badge net-mode-sandbox'
                  : mode === 'custom_lan'
                  ? 'net-mode-badge net-mode-lan'
                  : 'net-mode-badge net-mode-nat';
              const modeLabel =
                mode === 'sandbox'
                  ? t('settings.netModeSandboxBadge')
                  : mode === 'custom_lan'
                  ? `${t('settings.netModeLanBadge')} (${effNet.lan_segment || 'lab-net-1'})`
                  : t('settings.netModeNatBadge');

              return (
                <div
                  key={inst.id}
                  className={`instance-mgmt-row${isActive ? ' active' : ''}`}
                >
                  <div className="instance-mgmt-main">
                    <div className="instance-mgmt-title-row">
                      <span className={DOT_CLASS[st] ?? 'status-dot'} />
                      <span className="instance-mgmt-name">{inst.name}</span>
                      {isActive && (
                        <span className="tag tag-ok">{t('instance.activeTag')}</span>
                      )}
                      <span className="tag tag-subtle">
                        {t(`distro.${inst.distro}`, { defaultValue: inst.distro })}
                      </span>
                      <span className={stateTagClass(st)}>{t(`status.${st}`)}</span>
                    </div>

                    <div className="instance-mgmt-meta">
                      <span>{inst.vcpus} vCPU</span>
                      <span>&middot;</span>
                      <span>{inst.memory_mb} MB RAM</span>
                      <span>&middot;</span>
                      <span className={badgeCls}>
                        <NetIcon size={11} />
                        <span>{modeLabel}</span>
                        <span className="mono net-mode-ip">{ip}</span>
                      </span>
                    </div>
                  </div>

                  <div className="btn-group">
                    {!isActive && (
                      <button
                        type="button"
                        className="btn btn-sm"
                        disabled={busyId !== null}
                        onClick={() => void runFor(inst.id, () => onSwitchInstance(inst.id))}
                      >
                        <span>{t('overview.switchInstance')}</span>
                      </button>
                    )}

                    {isRunning ? (
                      <button
                        type="button"
                        className="btn btn-sm"
                        disabled={rowBusy}
                        onClick={() => void runFor(inst.id, () => onStopInstance(inst.id))}
                      >
                        {rowBusy ? <Loader2 size={12} className="spin-icon" /> : <Square size={12} />}
                        <span>{rowBusy ? t('status.Stopping') : t('settings.netStopBtn')}</span>
                      </button>
                    ) : (
                      <button
                        type="button"
                        className="btn btn-sm"
                        disabled={rowBusy || st === 'Uninitialized'}
                        onClick={() => void runFor(inst.id, () => onStartInstance(inst.id))}
                      >
                        {rowBusy ? <Loader2 size={12} className="spin-icon" /> : <Play size={12} />}
                        <span>{rowBusy ? t('status.Starting') : t('settings.netStartBtn')}</span>
                      </button>
                    )}

                    {isRunning && (
                      <button
                        type="button"
                        className="btn btn-sm"
                        disabled={busyId !== null}
                        onClick={() => void runFor(inst.id, () => onOpenTerminal(inst.id))}
                      >
                        <Terminal size={12} />
                        <span>{t('nav.terminal')}</span>
                      </button>
                    )}

                    <button
                      type="button"
                      className="btn btn-sm btn-danger-outline"
                      disabled={rowBusy}
                      aria-label={t('instance.deleteBtn')}
                      title={t('instance.deleteBtn')}
                      onClick={() => setDeleteTarget(inst)}
                    >
                      <Trash2 size={12} />
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        )}

        <ConfirmDialog
          open={deleteTarget !== null}
          title={t('instance.deleteBtn')}
          description={
            deleteTarget ? `${deleteTarget.name} — ${t('instance.deleteConfirm')}` : ''
          }
          confirmLabel={t('dialog.confirm')}
          cancelLabel={t('dialog.cancel')}
          tone="danger"
          busy={deleteTarget !== null && busyId === deleteTarget.id}
          onCancel={() => setDeleteTarget(null)}
          onConfirm={() => {
            if (!deleteTarget) return;
            const targetId = deleteTarget.id;
            setDeleteTarget(null);
            void runFor(targetId, () => onDeleteInstance(targetId));
          }}
        />
      </section>
    );
  }
);

InstanceManagerCard.displayName = 'InstanceManagerCard';
