import React, { useEffect, useId, useRef } from 'react';
import { useTranslation } from 'react-i18next';
import {
  AlertTriangle,
  ArrowUpCircle,
  Download,
  ExternalLink,
  ShieldCheck,
} from 'lucide-react';
import type { UpdateCheckResult, UpdateProgressEvent } from '../lib/types';
import { formatBytes, ipc } from '../lib/ipc';

interface UpdateDialogProps {
  open: boolean;
  result: UpdateCheckResult | null;
  installing: boolean;
  progress: UpdateProgressEvent | null;
  error: string | null;
  hasRunningVms: boolean;
  onInstall: () => void;
  onDismiss: () => void;
  onSkip: (version: string) => void;
}

export const UpdateDialog: React.FC<UpdateDialogProps> = React.memo(
  ({
    open,
    result,
    installing,
    progress,
    error,
    hasRunningVms,
    onInstall,
    onDismiss,
    onSkip,
  }) => {
    const { t } = useTranslation();
    const titleId = useId();
    const descId = useId();
    const dismissRef = useRef<HTMLButtonElement | null>(null);

    useEffect(() => {
      if (!open) return;
      dismissRef.current?.focus();
      const onKeyDown = (e: KeyboardEvent) => {
        if (e.key === 'Escape' && !installing) {
          e.preventDefault();
          onDismiss();
        }
      };
      document.addEventListener('keydown', onKeyDown);
      return () => document.removeEventListener('keydown', onKeyDown);
    }, [open, installing, onDismiss]);

    if (!open || !result || result.status !== 'available' || !result.latest_version) {
      return null;
    }

    const canInstall = result.can_install !== false;
    const isSigned = result.install_strategy === 'signed_tauri';
    const progressLabel =
      progress?.phase === 'verifying'
        ? t('settings.updateVerifying')
        : progress?.phase === 'stopping_vms'
        ? t('settings.updateStoppingVms')
        : progress?.phase === 'installing'
        ? t('settings.updateInstalling')
        : progress?.phase === 'done'
        ? t('settings.updateRestarting')
        : t('settings.updateDownloading');

    const progressScale =
      progress &&
      (progress.phase === 'done' ||
        progress.phase === 'installing' ||
        progress.phase === 'stopping_vms' ||
        progress.phase === 'verifying')
        ? '1.0000'
        : progress?.total_bytes && progress.total_bytes > 0
        ? Math.min(1, progress.downloaded_bytes / progress.total_bytes).toFixed(4)
        : '0.2000';

    return (
      <div
        className="modal-backdrop"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={descId}
        onClick={(e) => {
          if (e.target === e.currentTarget && !installing) {
            onDismiss();
          }
        }}
      >
        <div className="modal-panel update-dialog-panel">
          <div className="row-between" style={{ marginBottom: 10 }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
              <ArrowUpCircle size={18} style={{ color: 'var(--accent-blue)', flexShrink: 0 }} />
              <h3 id={titleId} className="modal-title" style={{ margin: 0 }}>
                {t('updateDialog.title')}
              </h3>
            </div>
            {result.prerelease && (
              <span className="tag tag-warn">{t('settings.updatePrereleaseBadge')}</span>
            )}
          </div>

          <div id={descId} className="update-version-row">
            <span className="tag-subtle font-mono-code">v{result.current_version}</span>
            <span style={{ color: 'var(--text-muted)', fontSize: 12 }}>→</span>
            <span className="tag tag-ok font-mono-code">v{result.latest_version}</span>
            {result.pub_date && (
              <span className="tag-subtle font-mono-code">{result.pub_date.slice(0, 10)}</span>
            )}
            {result.asset_size != null && result.asset_size > 0 && (
              <span className="tag-subtle font-mono-code">{formatBytes(result.asset_size)}</span>
            )}
          </div>

          <div className="update-channel-row">
            <ShieldCheck size={13} style={{ color: 'var(--status-ok)', flexShrink: 0 }} />
            <span>
              {isSigned
                ? t('settings.updateVerifySigned')
                : canInstall
                ? t('settings.updateVerifySha256')
                : t('settings.updateManualOnly')}
            </span>
          </div>

          {result.notes && <div className="update-notes update-notes-scroll">{result.notes}</div>}

          {hasRunningVms && !installing && (
            <div className="update-vm-warn" role="note">
              <AlertTriangle size={14} style={{ flexShrink: 0 }} />
              <span>{t('updateDialog.runningVmNotice')}</span>
            </div>
          )}

          {error && (
            <div className="notice-banner error" role="alert" style={{ marginTop: 10 }}>
              {error}
            </div>
          )}

          {progress && (
            <div style={{ marginTop: 12 }}>
              <div
                style={{
                  display: 'flex',
                  justifyContent: 'space-between',
                  fontSize: 12,
                  marginBottom: 6,
                  color: 'var(--text-secondary)',
                }}
              >
                <span>{progressLabel}</span>
                {progress.phase === 'downloading' &&
                  progress.total_bytes != null &&
                  progress.total_bytes > 0 && (
                    <span className="font-mono-code">
                      {formatBytes(progress.downloaded_bytes)} /{' '}
                      {formatBytes(progress.total_bytes)}
                    </span>
                  )}
              </div>
              <div className="hairline-track thick stacked">
                <div
                  className="hairline-layer"
                  style={{
                    transform: `scaleX(${progressScale})`,
                    background: 'var(--accent-primary)',
                  }}
                />
              </div>
            </div>
          )}

          <div className="update-modal-footer">
            <div className="btn-group">
              <button
                type="button"
                className="btn btn-sm btn-ghost"
                disabled={installing}
                onClick={() => onSkip(result.latest_version!)}
              >
                {t('updateDialog.skipVersionBtn')}
              </button>
              <button
                type="button"
                className="btn btn-sm btn-ghost"
                onClick={() => void ipc.openReleasesPage(result.release_url ?? undefined)}
              >
                <ExternalLink size={12} />
                <span>{t('updateDialog.viewNotesBtn')}</span>
              </button>
            </div>
            <div className="btn-group">
              <button
                ref={dismissRef}
                type="button"
                className="btn"
                disabled={installing}
                onClick={onDismiss}
              >
                {t('updateDialog.laterBtn')}
              </button>
              {canInstall ? (
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={installing || progress?.phase === 'done'}
                  onClick={onInstall}
                >
                  <Download size={13} />
                  <span>
                    {installing ? t('settings.updateDownloading') : t('updateDialog.updateNowBtn')}
                  </span>
                </button>
              ) : (
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => void ipc.openReleasesPage(result.release_url ?? undefined)}
                >
                  <ExternalLink size={13} />
                  <span>{t('settings.openReleasesBtn')}</span>
                </button>
              )}
            </div>
          </div>
        </div>
      </div>
    );
  }
);

UpdateDialog.displayName = 'UpdateDialog';
