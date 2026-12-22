import React, { useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  Copy,
  Download,
  FolderOpen,
  HardDrive,
  RefreshCw,
  Rocket,
  ShieldCheck,
  Terminal,
  Upload,
  XCircle,
} from 'lucide-react';
import type {
  AppSnapshot,
  DistroId,
  DoctorReport,
  DownloadProgress,
  FailureDiagnosis,
  ImageTier,
  MirrorProbe,
  RemediationAction,
  RemediationActionKind,
  ToolkitId,
} from '../lib/types';
import { formatBytes, formatBps, ipc } from '../lib/ipc';
import { isValidPort } from '../lib/encoding';
import { useSafeTimeout } from '../hooks/useSafeTimeout';
import { useSyncedDraft } from '../hooks/useSyncedDraft';
import { DiagnosisCard } from '../components/DiagnosisCard';
import { ProvisionLogPanel, type LogLineEntry } from '../components/ProvisionLogPanel';
import type { PageId } from '../components/Sidebar';

interface WizardPageProps {
  snapshot: AppSnapshot | null;
  onRefresh: () => Promise<void>;
  onComplete: () => void;
  onNavigate?: (page: PageId) => void;
}

const DISTROS: { id: DistroId; pkgMgr: string }[] = [
  { id: 'debian13', pkgMgr: 'apt' },
  { id: 'ubuntu2404', pkgMgr: 'apt' },
  { id: 'centos_stream9', pkgMgr: 'dnf' },
  { id: 'fedora42', pkgMgr: 'dnf' },
  { id: 'kali', pkgMgr: 'apt' },
];

const TOOLKITS: ToolkitId[] = [
  'net_core',
  'packet_sec',
  'web_lab',
  'dev_build',
  'desktop',
];

function formatElapsed(totalSecs: number): string {
  const m = Math.floor(totalSecs / 60);
  const s = totalSecs % 60;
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

export const WizardPage: React.FC<WizardPageProps> = React.memo(({
  snapshot,
  onRefresh,
  onComplete,
  onNavigate,
}) => {
  const { t } = useTranslation();

  const [doctor, setDoctor] = useState<DoctorReport | null>(null);
  const [doctorBusy, setDoctorBusy] = useState(false);
  const [copiedDism, setCopiedDism] = useState(false);
  const [whpxBusy, setWhpxBusy] = useState(false);
  const [whpxNotice, setWhpxNotice] = useState<string | null>(null);

  const [instanceName, setInstanceName] = useState('');
  const [distro, setDistro] = useState<DistroId>('debian13');
  const [selectedToolkits, setSelectedToolkits] = useState<ToolkitId[]>([
    'net_core',
    'packet_sec',
  ]);
  const [vcpus, setVcpus] = useState(2);
  const [memoryMb, setMemoryMb] = useState(1536);

  const [mirrors, setMirrors] = useState<MirrorProbe[]>([]);
  const [mirrorBusy, setMirrorBusy] = useState(false);
  const { draft: downloadUseProxy, setDraft: setDownloadUseProxy } = useSyncedDraft(
    snapshot?.config.download_use_proxy ?? false
  );
  const { draft: downloadProxyPort, setDraft: setDownloadProxyPort } = useSyncedDraft(
    snapshot?.config.host_proxy_port ? String(snapshot.config.host_proxy_port) : ''
  );
  const [proxyDetectBusy, setProxyDetectBusy] = useState(false);
  const [downloadRouteError, setDownloadRouteError] = useState<string | null>(null);
  const [progress, setProgress] = useState<DownloadProgress | null>(null);
  const [deploying, setDeploying] = useState(false);
  const [deployElapsedSecs, setDeployElapsedSecs] = useState(0);
  const [diagnosis, setDiagnosis] = useState<FailureDiagnosis | null>(null);
  const [diagnosisScope, setDiagnosisScope] = useState<'top' | 'step3'>('top');
  const [remediationBusy, setRemediationBusy] = useState<RemediationActionKind | null>(null);
  const [remediationFeedback, setRemediationFeedback] = useState<string | null>(null);
  const [logEntries, setLogEntries] = useState<LogLineEntry[]>([]);
  const [logsOpen, setLogsOpen] = useState(false);
  const [logsReloading, setLogsReloading] = useState(false);
  const logSeqRef = useRef(0);

  const [localPath, setLocalPath] = useState('');
  const [importing, setImporting] = useState(false);
  const { schedule } = useSafeTimeout();

  useEffect(() => {
    if (!deploying) return;
    const started = Date.now();
    setDeployElapsedSecs(0);
    const id = window.setInterval(() => {
      setDeployElapsedSecs(Math.floor((Date.now() - started) / 1000));
    }, 1000);
    return () => window.clearInterval(id);
  }, [deploying]);

  const reportFailure = useCallback(async (err: unknown, scope: 'top' | 'step3' = 'step3') => {
    const msg = err instanceof Error ? err.message : String(err);
    setRemediationFeedback(null);
    setDiagnosisScope(scope);
    try {
      const diag = await ipc.diagnoseFailure(msg);
      setDiagnosis(diag);
    } catch {
      setDiagnosis({
        code: 'unknown_error',
        severity: 'error',
        title: msg,
        summary: msg,
        detail: msg,
        actions: [{ kind: 'export_diagnostics', label: 'Export Diagnostics', primary: true }],
      });
    }
  }, []);

  const appendLogLines = useCallback((source: string, lines: string[]) => {
    if (lines.length === 0) return;
    setLogEntries((prev) => {
      const next = [
        ...prev,
        ...lines.map((text) => {
          logSeqRef.current += 1;
          return { id: logSeqRef.current, source, text };
        }),
      ];
      return next.length > 600 ? next.slice(next.length - 600) : next;
    });
  }, []);

  const handleLoadLastLog = useCallback(async () => {
    setLogsReloading(true);
    try {
      const lines = await ipc.tailSerialLog(160);
      logSeqRef.current = 0;
      setLogEntries(
        lines.map((text, idx) => {
          logSeqRef.current = idx + 1;
          return { id: idx + 1, source: 'serial', text };
        })
      );
      setLogsOpen(true);
    } finally {
      setLogsReloading(false);
    }
  }, []);

  const runDoctor = useCallback(async () => {
    setDoctorBusy(true);
    try {
      const rep = await ipc.runDoctor();
      setDoctor(rep);
    } catch (e) {
      void reportFailure(e, 'top');
    } finally {
      setDoctorBusy(false);
    }
  }, [reportFailure]);

  useEffect(() => {
    void runDoctor();
  }, [runDoctor]);

  const tier: ImageTier = selectedToolkits.includes('desktop') ? 'desktop' : 'base';

  const handleToggleToolkit = (kit: ToolkitId) => {
    const exists = selectedToolkits.includes(kit);
    const next = exists ? selectedToolkits.filter((k) => k !== kit) : [...selectedToolkits, kit];
    setSelectedToolkits(next);
    if (!exists && kit === 'desktop') {
      setVcpus((c) => Math.max(c, 4));
      setMemoryMb((m) => Math.max(m, 3072));
    }
  };

  const handleSelectDistro = (nextDistro: DistroId) => {
    setDistro(nextDistro);
    setMirrors([]);
  };

  const resolveDownloadProxy = ():
    | { ok: true; useProxy: boolean; port: number | null }
    | { ok: false } => {
    setDownloadRouteError(null);
    if (!downloadUseProxy) {
      return { ok: true, useProxy: false, port: null };
    }
    const trimmed = downloadProxyPort.trim();
    const parsed = Number(trimmed);
    if (!trimmed || !isValidPort(parsed)) {
      setDownloadRouteError(t('wizard.downloadProxyPortInvalid'));
      return { ok: false };
    }
    return { ok: true, useProxy: true, port: parsed };
  };

  const handleDetectDownloadProxy = async () => {
    setProxyDetectBusy(true);
    setDownloadRouteError(null);
    try {
      const det = await ipc.detectHostProxy();
      if (det.detected_port) {
        setDownloadUseProxy(true);
        setDownloadProxyPort(String(det.detected_port));
      } else {
        setDownloadRouteError(t('settings.proxyNotFound'));
      }
    } catch (e) {
      setDownloadRouteError(e instanceof Error ? e.message : String(e));
    } finally {
      setProxyDetectBusy(false);
    }
  };

  const handleProbeMirrors = async () => {
    const route = resolveDownloadProxy();
    if (!route.ok) return;
    setMirrorBusy(true);
    setDiagnosis(null);
    try {
      const list = await ipc.probeMirrors(tier, distro, route.useProxy, route.port);
      setMirrors(list);
    } catch (e) {
      await reportFailure(e);
    } finally {
      setMirrorBusy(false);
    }
  };

  const handleDeploy = async () => {
    if (doctor && !doctor.passed) {
      await reportFailure(t('wizard.deployBlocked'));
      return;
    }
    const route = resolveDownloadProxy();
    if (!route.ok) return;
    setDeploying(true);
    setDiagnosis(null);
    setRemediationFeedback(null);
    setProgress(null);
    setLogEntries([]);
    logSeqRef.current = 0;
    setLogsOpen(true);
    try {
      const targetName = instanceName.trim() || t(`distro.${distro}`);
      await ipc.createInstance(
        targetName,
        distro,
        selectedToolkits,
        vcpus,
        memoryMb,
        (p) => setProgress(p),
        (chunk) => appendLogLines(chunk.source, chunk.lines),
        route.useProxy,
        route.port
      );
      await onRefresh();
    } catch (e) {
      setProgress(null);
      await reportFailure(e, 'step3');
    } finally {
      setDeploying(false);
    }
  };

  const handleEnableWhpx = async () => {
    setWhpxBusy(true);
    setWhpxNotice(null);
    try {
      await ipc.enableWhpx();
      setWhpxNotice(t('wizard.whpxElevatedOk'));
    } catch (e) {
      await reportFailure(e, 'top');
    } finally {
      setWhpxBusy(false);
    }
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
            setDownloadUseProxy(true);
            setDownloadProxyPort(String(det.detected_port));
            setDownloadRouteError(null);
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
          await handleProbeMirrors();
          break;
        case 'migrate_storage':
          onNavigate?.('settings');
          break;
        case 'open_install_dir':
          await ipc.openInstallDir();
          break;
        case 'open_wizard':
          setDiagnosis(null);
          break;
        case 'export_diagnostics': {
          const res = await ipc.exportDiagnostics();
          setRemediationFeedback(t('settings.diagExported', { path: res.zip_path }));
          break;
        }
        case 'retry_deploy':
          await handleDeploy();
          break;
      }
    } catch (e) {
      setRemediationFeedback(e instanceof Error ? e.message : String(e));
    } finally {
      setRemediationBusy(null);
    }
  };

  const handleBrowseLocal = async () => {
    try {
      const picked = await ipc.pickFile(
        t('wizard.importBtn'),
        'QCOW2 Images (*.qcow2)|*.qcow2|All Files (*.*)|*.*'
      );
      if (picked) {
        setLocalPath(picked);
      }
    } catch (e) {
      await reportFailure(e);
    }
  };

  const handleImportLocal = async () => {
    if (!localPath.trim()) return;
    setImporting(true);
    setDiagnosis(null);
    try {
      await ipc.importLocalImage(tier, localPath.trim());
      await onRefresh();
      onComplete();
    } catch (e) {
      await reportFailure(e);
    } finally {
      setImporting(false);
    }
  };

  const handleCopyDism = async () => {
    if (!doctor?.dism_command) return;
    await navigator.clipboard?.writeText(doctor.dism_command).catch(() => {});
    setCopiedDism(true);
    schedule(() => setCopiedDism(false), 1500);
  };

  const progressPct = (() => {
    if (!progress) return 0;
    if (progress.phase === 'done') return 100;
    if (progress.step_index != null && progress.step_total != null && progress.step_total > 0) {
      return Math.round((progress.step_index / progress.step_total) * 100);
    }
    if (progress.total_bytes > 0) {
      return Math.min(100, Math.round((progress.downloaded_bytes / progress.total_bytes) * 100));
    }
    return 10;
  })();

  const installDrive = doctor?.install_drive ?? snapshot?.install_drive;
  const nonSystemDrive = Boolean(installDrive && !installDrive.on_system_drive);
  const doctorHasWarn = Boolean(doctor?.checks.some((c) => c.status === 'warn'));
  const deployBlocked = Boolean(doctor && !doctor.passed);

  return (
    <div className="section-gap">
      <div className="page-header">
        <h1 className="page-title">{t('wizard.title')}</h1>
      </div>

      {diagnosis && diagnosisScope === 'top' && (
        <DiagnosisCard
          diagnosis={diagnosis}
          busyAction={remediationBusy}
          feedback={remediationFeedback}
          onAction={handleRemediationAction}
          onDismiss={() => setDiagnosis(null)}
        />
      )}

      {/* Step 1: Doctor checks + Install location guide */}
      <section className="card">
        <div className="row-between" style={{ marginBottom: 14 }}>
          <h2 className="section-label" style={{ margin: 0 }}>{t('wizard.stepCheck')}</h2>
          <div className="btn-group">
            {doctor && (
              <span className={`tag ${!doctor.passed ? 'tag-err' : doctorHasWarn ? 'tag-warn' : 'tag-ok'}`}>
                {!doctor.passed
                  ? t('wizard.hasFail')
                  : doctorHasWarn
                  ? t('wizard.hasWarn')
                  : t('wizard.allPassed')}
              </span>
            )}
            <button
              type="button"
              className="btn btn-sm"
              onClick={runDoctor}
              disabled={doctorBusy}
            >
              <RefreshCw size={13} />
              <span>{t('wizard.runCheck')}</span>
            </button>
          </div>
        </div>

        {doctor && (
          <div className="divider-list">
            {doctor.checks.map((c) => {
              const Icon =
                c.status === 'pass'
                  ? CheckCircle2
                  : c.status === 'warn'
                  ? AlertTriangle
                  : XCircle;
              const color =
                c.status === 'pass'
                  ? 'var(--status-ok)'
                  : c.status === 'warn'
                  ? 'var(--status-warn)'
                  : 'var(--status-err)';
              return (
                <div key={c.id} className="divider-row">
                  <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
                    <Icon size={16} style={{ color, flexShrink: 0 }} />
                    <div>
                      <div style={{ fontWeight: 600, fontSize: 13 }}>
                        {t(`wizard.checkNames.${c.id}`, { defaultValue: c.name })}
                      </div>
                      <div style={{ fontSize: 12, color: 'var(--text-secondary)' }}>{c.message}</div>
                      {c.remediation && (
                        <div style={{ fontSize: 12, color: 'var(--text-muted)', marginTop: 2 }}>
                          {c.remediation}
                        </div>
                      )}
                    </div>
                  </div>
                  <span
                    className={`tag ${
                      c.status === 'pass' ? 'tag-ok' : c.status === 'warn' ? 'tag-warn' : 'tag-err'
                    }`}
                  >
                    {c.status.toUpperCase()}
                  </span>
                </div>
              );
            })}
          </div>
        )}

        {doctor && !doctor.whpx_available && (
          <div className="notice-banner warn" style={{ marginTop: 12, display: 'block' }}>
            <div style={{ fontSize: 12, fontWeight: 600, marginBottom: 6 }}>{t('wizard.whpxHint')}</div>
            <div style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
              <code className="cheat-code" style={{ margin: 0, flex: 1 }}>
                {doctor.dism_command}
              </code>
              <button
                type="button"
                className="btn btn-primary btn-sm"
                disabled={whpxBusy}
                onClick={() => void handleEnableWhpx()}
              >
                <ShieldCheck size={13} />
                <span>{t('wizard.enableWhpxBtn')}</span>
              </button>
              <button type="button" className="btn btn-sm" onClick={handleCopyDism}>
                {copiedDism ? <Check size={13} /> : <Copy size={13} />}
                <span>{copiedDism ? t('wizard.copied') : t('wizard.copyCmd')}</span>
              </button>
            </div>
            {whpxNotice && (
              <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginTop: 8 }}>
                {whpxNotice}
              </div>
            )}
          </div>
        )}

        {/* C-drive recommendation & explicit pros/cons */}
        <div
          className={`notice-banner ${nonSystemDrive ? 'warn' : ''}`}
          style={{ marginTop: 12, display: 'block' }}
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: 8, marginBottom: 6, fontWeight: 600 }}>
            <HardDrive size={15} style={{ color: nonSystemDrive ? 'var(--status-warn)' : 'var(--accent-blue)' }} />
            <span>{t('drive.wizardTitle')}</span>
          </div>
          {nonSystemDrive && installDrive && (
            <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginBottom: 6 }}>
              {t('drive.warnTitle', {
                exeDrive: installDrive.exe_drive,
                systemDrive: installDrive.system_drive,
              })}
            </div>
          )}
          <div className="two-col" style={{ gap: 12, marginTop: 6 }}>
            <div>
              <div style={{ fontSize: 12, fontWeight: 600, color: 'var(--status-ok-text)', marginBottom: 3 }}>
                {t('drive.wizardProsTitle')}
              </div>
              <div style={{ fontSize: 12, color: 'var(--text-secondary)' }}>{t('drive.wizardPros')}</div>
            </div>
            <div>
              <div style={{ fontSize: 12, fontWeight: 600, color: 'var(--status-warn-text)', marginBottom: 3 }}>
                {t('drive.wizardConsTitle')}
              </div>
              <div style={{ fontSize: 12, color: 'var(--text-secondary)' }}>{t('drive.wizardCons')}</div>
            </div>
          </div>
        </div>
      </section>

      {/* Step 2: Instance name, 5 Linux distros, 5 toolkits, compute */}
      <section className="card">
        <div className="row-between" style={{ marginBottom: 14 }}>
          <h2 className="section-label" style={{ margin: 0 }}>{t('wizard.stepSelect')}</h2>
        </div>

        <div className="section-gap" style={{ gap: 14 }}>
          <div>
            <label className="field-label" htmlFor="wiz-inst-name">
              {t('wizard.instanceName')}
            </label>
            <input
              id="wiz-inst-name"
              type="text"
              className="field-input"
              value={instanceName}
              onChange={(e) => setInstanceName(e.target.value)}
              placeholder={t('wizard.instanceNamePlaceholder')}
            />
          </div>

          <div>
            <div className="field-label">{t('wizard.distroSelect')}</div>
            <div className="distro-grid">
              {DISTROS.map((d) => {
                const selected = distro === d.id;
                return (
                  <button
                    key={d.id}
                    type="button"
                    className={`choice-card${selected ? ' selected' : ''}`}
                    onClick={() => handleSelectDistro(d.id)}
                  >
                    <div style={{ fontWeight: 600, fontSize: 13 }}>{t(`distro.${d.id}`)}</div>
                    <div className="font-mono-code" style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 4 }}>
                      {d.pkgMgr} &middot; cloud-init
                    </div>
                  </button>
                );
              })}
            </div>
          </div>

          <div>
            <div className="field-label">{t('wizard.toolkitSelect')}</div>
            <div className="toolkit-grid">
              {TOOLKITS.map((kit) => {
                const checked = selectedToolkits.includes(kit);
                return (
                  <label key={kit} className="check-row">
                    <input
                      type="checkbox"
                      checked={checked}
                      onChange={() => handleToggleToolkit(kit)}
                    />
                    <div style={{ flex: 1, minWidth: 0 }}>
                      <div style={{ fontWeight: 600, fontSize: 13 }}>{t(`toolkit.${kit}`)}</div>
                      <div className="font-mono-code" style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 2 }}>
                        {t(`toolkit.${kit}_desc`)}
                      </div>
                    </div>
                  </label>
                );
              })}
            </div>
          </div>

          <div className="two-col">
            <div>
              <label className="field-label" htmlFor="wiz-vcpu">
                {t('wizard.cpuCount')}: <strong>{vcpus} vCPU</strong>
              </label>
              <input
                id="wiz-vcpu"
                type="range"
                min={1}
                max={8}
                step={1}
                value={vcpus}
                onChange={(e) => setVcpus(Number(e.target.value))}
              />
            </div>
            <div>
              <label className="field-label" htmlFor="wiz-mem">
                {t('wizard.memorySize')}: <strong>{memoryMb} MB</strong>
              </label>
              <input
                id="wiz-mem"
                type="range"
                min={1024}
                max={8192}
                step={512}
                value={memoryMb}
                onChange={(e) => setMemoryMb(Number(e.target.value))}
              />
            </div>
          </div>
        </div>
      </section>

      {/* Step 3: Mirror probe (USTC/TUNA/Aliyun kept), deploy progress, local import */}
      <section className="card">
        <div className="row-between" style={{ marginBottom: 12 }}>
          <h2 className="section-label" style={{ margin: 0 }}>{t('wizard.stepDownload')}</h2>
          <button
            type="button"
            className="btn btn-sm"
            onClick={handleProbeMirrors}
            disabled={mirrorBusy || deploying}
          >
            <RefreshCw size={13} />
            <span>{t('wizard.probeMirrors')}</span>
          </button>
        </div>

        <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginBottom: 12 }}>
          {t('wizard.mirrorNote')}
        </div>

        <div className="download-net-bar">
          <div className="download-net-group">
            <span className="download-net-label">{t('wizard.downloadNetLabel')}</span>
            <div className="log-filters" role="group" aria-label={t('wizard.downloadNetLabel')}>
              <button
                type="button"
                className={`log-filter-btn${!downloadUseProxy ? ' active' : ''}`}
                aria-pressed={!downloadUseProxy}
                disabled={deploying || mirrorBusy}
                onClick={() => {
                  setDownloadUseProxy(false);
                  setDownloadRouteError(null);
                }}
              >
                {t('wizard.downloadDirect')}
              </button>
              <button
                type="button"
                className={`log-filter-btn${downloadUseProxy ? ' active' : ''}`}
                aria-pressed={downloadUseProxy}
                disabled={deploying || mirrorBusy}
                onClick={() => {
                  setDownloadUseProxy(true);
                  setDownloadRouteError(null);
                }}
              >
                {t('wizard.downloadProxy')}
              </button>
            </div>
          </div>

          {downloadUseProxy ? (
            <div className="download-net-group">
              <span className="download-net-hint font-mono-code">127.0.0.1:</span>
              <input
                type="number"
                min={1}
                max={65535}
                aria-label={t('settings.proxyPort')}
                className="download-proxy-input font-mono-code"
                value={downloadProxyPort}
                disabled={deploying || mirrorBusy}
                onChange={(e) => {
                  setDownloadProxyPort(e.target.value);
                  setDownloadRouteError(null);
                }}
                placeholder="7897"
              />
              <button
                type="button"
                className="btn btn-xs"
                disabled={deploying || mirrorBusy || proxyDetectBusy}
                onClick={() => void handleDetectDownloadProxy()}
              >
                {t('settings.detectProxyBtn')}
              </button>
            </div>
          ) : (
            <span className="download-net-hint">{t('wizard.downloadDirectHint')}</span>
          )}
        </div>

        {downloadRouteError && (
          <div className="field-error" role="alert" style={{ marginTop: -6, marginBottom: 12 }}>
            {downloadRouteError}
          </div>
        )}

        {mirrors.length > 0 && (
          <div className="divider-list" style={{ marginBottom: 14 }}>
            {mirrors.map((m) => (
              <div key={m.name} className="divider-row">
                <div>
                  <span style={{ fontWeight: 600, fontSize: 13 }}>{m.name}</span>
                  <div className="font-mono-code" style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                    {m.url}
                  </div>
                </div>
                <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                  <span className="font-mono-code" style={{ fontSize: 12 }}>
                    {m.latency_ms !== null ? `${m.latency_ms} ms` : 'timeout'}
                  </span>
                  {m.selected && <span className="tag tag-ok">{t('instance.activeTag')}</span>}
                </div>
              </div>
            ))}
          </div>
        )}

        {deployBlocked && (
          <div className="notice-banner error" role="status" style={{ marginBottom: 12 }}>
            {t('wizard.deployBlocked')}
          </div>
        )}

        {diagnosis && diagnosisScope === 'step3' && (
          <div style={{ marginBottom: 12 }}>
            <DiagnosisCard
              diagnosis={diagnosis}
              busyAction={remediationBusy}
              feedback={remediationFeedback}
              onAction={handleRemediationAction}
              onDismiss={() => setDiagnosis(null)}
            />
          </div>
        )}

        <div className="btn-group">
          <button
            type="button"
            className="btn btn-primary"
            onClick={handleDeploy}
            disabled={deploying || importing || deployBlocked}
          >
            <Download size={15} />
            <span>{deploying ? t('wizard.deployProgress') : t('wizard.startDeploy')}</span>
          </button>

          <button
            type="button"
            className="btn"
            onClick={() => {
              if (!logsOpen && logEntries.length === 0) {
                void handleLoadLastLog();
              } else {
                setLogsOpen((v) => !v);
              }
            }}
          >
            <Terminal size={14} />
            <span>{logsOpen ? t('wizard.hideLogs') : t('wizard.showLogs')}</span>
          </button>

          {progress?.phase === 'done' && (
            <button type="button" className="btn" onClick={onComplete}>
              <Rocket size={15} />
              <span>{t('overview.title')}</span>
            </button>
          )}
        </div>

        {progress && (
          <div style={{ marginTop: 14 }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 12, marginBottom: 6 }}>
              <span>
                {formatPhaseLabel(progress, t)}
                {progress.step_index != null && progress.step_total != null
                  ? ` (${progress.step_index}/${progress.step_total})`
                  : ''}
                {progress.stage_message ? ` - ${progress.stage_message}` : ''}
              </span>
              <span className="font-mono-code">
                {progress.total_bytes > 0 && progress.step_total == null
                  ? `${formatBytes(progress.downloaded_bytes)} / ${formatBytes(progress.total_bytes)} (${formatBps(progress.speed_bps)})`
                  : `${progressPct}%`}
                {deploying && deployElapsedSecs > 0 ? ` · ${formatElapsed(deployElapsedSecs)}` : ''}
              </span>
            </div>
            <div className="hairline-track thick stacked">
              <div
                className="hairline-layer"
                style={{
                  transform: `scaleX(${(progressPct / 100).toFixed(4)})`,
                  background: 'var(--accent-primary)',
                }}
              />
            </div>
          </div>
        )}

        {logsOpen && (
          <div style={{ marginTop: 14 }}>
            <ProvisionLogPanel
              entries={logEntries}
              onReload={handleLoadLastLog}
              reloading={logsReloading}
            />
          </div>
        )}

        <div style={{ borderTop: '1px solid var(--border)', marginTop: 18, paddingTop: 14 }}>
          <div className="field-label">{t('wizard.orImport')}</div>
          <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
            <input
              type="text"
              className="field-input"
              style={{ flex: 1, minWidth: 220 }}
              value={localPath}
              onChange={(e) => setLocalPath(e.target.value)}
              placeholder="D:\images\debian13-base-0.1.0.qcow2"
            />
            <button type="button" className="btn" onClick={handleBrowseLocal}>
              <FolderOpen size={14} />
              <span>{t('settings.browseFolder')}</span>
            </button>
            <button
              type="button"
              className="btn"
              disabled={!localPath.trim() || importing || deploying}
              onClick={handleImportLocal}
            >
              <Upload size={14} />
              <span>{importing ? t('wizard.importing') : t('wizard.importBtn')}</span>
            </button>
          </div>
        </div>
      </section>
    </div>
  );
});

WizardPage.displayName = 'WizardPage';
