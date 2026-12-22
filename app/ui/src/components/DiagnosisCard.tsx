import React, { useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  AlertTriangle,
  ChevronDown,
  ChevronRight,
  Download,
  FolderOpen,
  Globe,
  HardDrive,
  RefreshCw,
  Rocket,
  ShieldCheck,
  Trash2,
  X,
  XCircle,
} from 'lucide-react';
import type { FailureDiagnosis, RemediationAction, RemediationActionKind } from '../lib/types';

interface DiagnosisCardProps {
  diagnosis: FailureDiagnosis;
  busyAction?: RemediationActionKind | null;
  feedback?: string | null;
  onAction: (action: RemediationAction) => void | Promise<void>;
  onDismiss?: () => void;
}

function ActionIcon({ kind }: { kind: RemediationActionKind }) {
  switch (kind) {
    case 'enable_whpx':
      return <ShieldCheck size={13} />;
    case 'migrate_storage':
      return <HardDrive size={13} />;
    case 'clear_download_cache':
      return <Trash2 size={13} />;
    case 'probe_mirrors':
      return <RefreshCw size={13} />;
    case 'detect_host_proxy':
      return <Globe size={13} />;
    case 'open_install_dir':
      return <FolderOpen size={13} />;
    case 'open_wizard':
      return <Rocket size={13} />;
    case 'export_diagnostics':
      return <Download size={13} />;
    case 'retry_deploy':
      return <RefreshCw size={13} />;
  }
}

export const DiagnosisCard: React.FC<DiagnosisCardProps> = React.memo(
  ({ diagnosis, busyAction = null, feedback = null, onAction, onDismiss }) => {
    const { t } = useTranslation();
    const [detailOpen, setDetailOpen] = useState(false);

    const isWarn = diagnosis.severity === 'warn';
    const title = t(`diagnosis.codes.${diagnosis.code}.title`, { defaultValue: diagnosis.title });
    const summary = t(`diagnosis.codes.${diagnosis.code}.summary`, {
      defaultValue: diagnosis.summary,
    });

    return (
      <section className="diagnosis-card" role="alert">
        <div className="diagnosis-head">
          <div className="diagnosis-title-row">
            {isWarn ? (
              <AlertTriangle size={16} style={{ color: 'var(--status-warn)', flexShrink: 0 }} />
            ) : (
              <XCircle size={16} style={{ color: 'var(--status-err)', flexShrink: 0 }} />
            )}
            <span className="diagnosis-title">{title}</span>
            <span className="tag-subtle font-mono-code">{diagnosis.code}</span>
          </div>
          {onDismiss && (
            <button
              type="button"
              className="icon-btn square"
              onClick={onDismiss}
              aria-label={t('diagnosis.dismiss')}
            >
              <X size={13} />
            </button>
          )}
        </div>

        <p className="diagnosis-summary">{summary}</p>

        {diagnosis.actions.length > 0 && (
          <div className="diagnosis-actions">
            {diagnosis.actions.map((act) => {
              const label = t(`diagnosis.actions.${act.kind}`, { defaultValue: act.label });
              return (
                <button
                  key={act.kind}
                  type="button"
                  className={act.primary ? 'btn btn-primary btn-sm' : 'btn btn-sm'}
                  disabled={busyAction !== null}
                  onClick={() => void onAction(act)}
                >
                  <ActionIcon kind={act.kind} />
                  <span>{label}</span>
                </button>
              );
            })}
          </div>
        )}

        {feedback && (
          <div className="diagnosis-feedback" role="status">
            {feedback}
          </div>
        )}

        {diagnosis.detail && (
          <div>
            <button
              type="button"
              className="diagnosis-toggle"
              aria-expanded={detailOpen}
              onClick={() => setDetailOpen((v) => !v)}
            >
              {detailOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
              <span>{detailOpen ? t('diagnosis.detailsHide') : t('diagnosis.detailsShow')}</span>
            </button>
            {detailOpen && <pre className="diagnosis-detail font-mono-code">{diagnosis.detail}</pre>}
          </div>
        )}
      </section>
    );
  }
);

DiagnosisCard.displayName = 'DiagnosisCard';
