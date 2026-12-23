import React, { useCallback, useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  Copy,
  Download,
  Eye,
  EyeOff,
  FolderOpen,
  HardDrive,
  Plus,
  RefreshCw,
  ShieldCheck,
  SlidersHorizontal,
  Terminal,
  Upload,
  X,
  XCircle,
} from 'lucide-react';
import type {
  AppSnapshot,
  DistroId,
  DoctorReport,
  FailureDiagnosis,
  ImageTier,
  MirrorProbe,
  RemediationAction,
  RemediationActionKind,
  ToolkitId,
  VmInstance,
} from '../lib/types';
import {
  formatBytes,
  getToolkitPackagesForDistro,
  ipc,
  parsePackageInput,
  POPULAR_EXTRA_PACKAGES,
  suggestDefaultGuestUsername,
  suggestDefaultInstanceName,
  validateGuestUsername,
} from '../lib/ipc';
import { isValidPort } from '../lib/encoding';
import { useSafeTimeout } from '../hooks/useSafeTimeout';
import { useSyncedDraft } from '../hooks/useSyncedDraft';
import { useToast } from '../hooks/useToast';
import type { DeployQueueController, DeployQueueItem } from '../hooks/useDeployQueue';
import { DiagnosisCard } from '../components/DiagnosisCard';
import { DeployQueuePanel } from '../components/DeployQueuePanel';
import { ProvisionLogPanel, type LogLineEntry } from '../components/ProvisionLogPanel';
import type { PageId } from '../components/Sidebar';

interface WizardPageProps {
  snapshot: AppSnapshot | null;
  deployQueue?: DeployQueueController;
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

export const WizardPage: React.FC<WizardPageProps> = React.memo(({
  snapshot,
  deployQueue,
  onRefresh,
  onComplete,
  onNavigate,
}) => {
  const { t } = useTranslation();
  const toast = useToast();

  const [doctor, setDoctor] = useState<DoctorReport | null>(null);
  const [doctorBusy, setDoctorBusy] = useState(false);
  const [copiedDism, setCopiedDism] = useState(false);
  const [whpxBusy, setWhpxBusy] = useState(false);
  const [whpxNotice, setWhpxNotice] = useState<string | null>(null);

  const [instanceName, setInstanceName] = useState('');
  const [guestUsername, setGuestUsername] = useState('');
  const [rootPassword, setRootPassword] = useState('');
  const [showRootPassword, setShowRootPassword] = useState(false);
  const [credentialError, setCredentialError] = useState<string | null>(null);
  const [distro, setDistro] = useState<DistroId>('debian13');
  const [selectedToolkits, setSelectedToolkits] = useState<ToolkitId[]>([
    'net_core',
    'packet_sec',
  ]);
  const [advancedPkgsOpen, setAdvancedPkgsOpen] = useState(false);
  const [customPackages, setCustomPackages] = useState<string[]>([]);
  const [customPkgInput, setCustomPkgInput] = useState('');
  const [customPkgError, setCustomPkgError] = useState<string | null>(null);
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
  const [enqueueNotice, setEnqueueNotice] = useState<string | null>(null);
  const [diagnosis, setDiagnosis] = useState<FailureDiagnosis | null>(null);
  const [diagnosisScope, setDiagnosisScope] = useState<'top' | 'step3'>('top');
  const [remediationBusy, setRemediationBusy] = useState<RemediationActionKind | null>(null);
  const [remediationFeedback, setRemediationFeedback] = useState<string | null>(null);
  const [logEntries, setLogEntries] = useState<LogLineEntry[]>([]);
  const [logsOpen, setLogsOpen] = useState(false);
  const [logsReloading, setLogsReloading] = useState(false);

  const [localPath, setLocalPath] = useState('');
  const [importing, setImporting] = useState(false);
  const { schedule } = useSafeTimeout();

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

  const handleLoadLastLog = useCallback(async () => {
    setLogsReloading(true);
    try {
      const lines = await ipc.tailSerialLog(160);
      setLogEntries(lines.map((text, idx) => ({ id: idx + 1, source: 'serial', text })));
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

  const handleToggleSingleTool = (kit: ToolkitId, pkg: string) => {
    if (selectedToolkits.includes(kit)) {
      const siblings = getToolkitPackagesForDistro(distro, kit).filter((p) => p !== pkg);
      setSelectedToolkits((prev) => prev.filter((k) => k !== kit));
      setCustomPackages((prev) => Array.from(new Set([...prev, ...siblings])));
      return;
    }
    setCustomPackages((prev) =>
      prev.includes(pkg) ? prev.filter((p) => p !== pkg) : [...prev, pkg]
    );
  };

  const handleAddCustomPackages = (raw: string = customPkgInput) => {
    const { valid, invalid } = parsePackageInput(raw);
    if (invalid.length > 0) {
      setCustomPkgError(t('wizard.customPkgInvalid', { names: invalid.join(', ') }));
      return;
    }
    if (valid.length === 0) return;
    setCustomPkgError(null);
    setCustomPackages((prev) => Array.from(new Set([...prev, ...valid])).slice(0, 64));
    if (raw === customPkgInput) setCustomPkgInput('');
  };

  const handleRemoveCustomPackage = (pkg: string) => {
    setCustomPackages((prev) => prev.filter((p) => p !== pkg));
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
      const list = await toast.track(
        t('toast.mirrorProbing'),
        () => ipc.probeMirrors(tier, distro, route.useProxy, route.port),
        { success: t('toast.mirrorProbed') }
      );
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
    const userErr = validateGuestUsername(guestUsername);
    if (userErr === 'invalid_format') {
      setCredentialError(t('wizard.guestUsernameInvalid'));
      return;
    }
    if (userErr === 'reserved') {
      setCredentialError(t('wizard.guestUsernameReserved'));
      return;
    }
    if (rootPassword.length > 128 || /[\0\r\n\u0085\u2028\u2029]/.test(rootPassword)) {
      setCredentialError(t('wizard.rootPasswordInvalid'));
      return;
    }
    setCredentialError(null);
    setDiagnosis(null);
    setRemediationFeedback(null);
    const targetName = instanceName.trim();
    const displayName = targetName || defaultInstanceName;

    if (deployQueue) {
      deployQueue.enqueue({
        name: targetName,
        displayName,
        distro,
        toolkits: selectedToolkits,
        vcpus,
        memoryMb,
        useProxy: route.useProxy,
        proxyPort: route.port,
        guestUsername: guestUsername.trim() || null,
        rootPassword: rootPassword || null,
        customPackages,
      });
      setInstanceName('');
      setRootPassword('');
      const notice = t('queue.enqueuedNotice', { name: displayName });
      setEnqueueNotice(notice);
      toast.info(notice);
      schedule(() => setEnqueueNotice(null), 3500);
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

  const handleRemediationAction = async (
    act: RemediationAction,
    job?: DeployQueueItem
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
          if (job && deployQueue) {
            deployQueue.retryJob(job.id);
          } else {
            await handleDeploy();
          }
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
      await toast.track(
        t('toast.importingImage'),
        () => ipc.importLocalImage(tier, localPath.trim()),
        { success: t('toast.imageImported') }
      );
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

  const existingInstances = snapshot?.config.instances ?? [];
  const queuedPlaceholders: VmInstance[] = (deployQueue?.jobs ?? [])
    .filter((j) => j.status === 'queued' || j.status === 'running')
    .map((j) => ({
      id: j.id,
      name: j.params.displayName,
      distro: j.params.distro,
      tier: j.params.toolkits.includes('desktop') ? 'desktop' : 'base',
      toolkits: j.params.toolkits,
      vcpus: j.params.vcpus,
      memory_mb: j.params.memoryMb,
      provisioned: false,
      legacy_prebuilt: false,
      created_at: '',
    }));
  const allKnownInstances = [...existingInstances, ...queuedPlaceholders];
  const defaultInstanceName = suggestDefaultInstanceName(distro, allKnownInstances);
  const defaultGuestUsername = suggestDefaultGuestUsername(distro, allKnownInstances);
  const queueBusy = Boolean(deployQueue && deployQueue.runningCount > 0);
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
              placeholder={defaultInstanceName}
            />
          </div>

          <div className="two-col">
            <div>
              <label className="field-label" htmlFor="wiz-guest-user">
                {t('wizard.guestUsername')}
              </label>
              <input
                id="wiz-guest-user"
                type="text"
                className="field-input font-mono-code"
                autoComplete="off"
                value={guestUsername}
                onChange={(e) => {
                  setGuestUsername(e.target.value);
                  setCredentialError(null);
                }}
                placeholder={defaultGuestUsername}
              />
              <div style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 4 }}>
                {t('wizard.guestUsernameHint', { user: defaultGuestUsername })}
              </div>
            </div>
            <div>
              <label className="field-label" htmlFor="wiz-root-pass">
                {t('wizard.rootPassword')}
              </label>
              <div style={{ display: 'flex', gap: 6, alignItems: 'center' }}>
                <input
                  id="wiz-root-pass"
                  type={showRootPassword ? 'text' : 'password'}
                  className="field-input font-mono-code"
                  style={{ flex: 1, minWidth: 0 }}
                  autoComplete="new-password"
                  value={rootPassword}
                  onChange={(e) => {
                    setRootPassword(e.target.value);
                    setCredentialError(null);
                  }}
                  placeholder={t('wizard.rootPasswordPlaceholder')}
                />
                <button
                  type="button"
                  className="btn btn-sm"
                  aria-label={showRootPassword ? t('wizard.hidePassword') : t('wizard.showPassword')}
                  onClick={() => setShowRootPassword((s) => !s)}
                >
                  {showRootPassword ? <EyeOff size={14} /> : <Eye size={14} />}
                </button>
              </div>
              <div style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 4 }}>
                {t('wizard.rootPasswordHint')}
              </div>
            </div>
          </div>

          {credentialError && (
            <div className="field-error" role="alert" style={{ marginTop: -6 }}>
              {credentialError}
            </div>
          )}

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
            <div className="row-between" style={{ marginBottom: 8 }}>
              <div className="field-label" style={{ margin: 0 }}>{t('wizard.toolkitSelect')}</div>
              <button
                type="button"
                className={`btn btn-sm ${advancedPkgsOpen ? 'btn-primary' : ''}`}
                aria-expanded={advancedPkgsOpen}
                onClick={() => setAdvancedPkgsOpen((v) => !v)}
              >
                <SlidersHorizontal size={13} />
                <span>
                  {customPackages.length > 0
                    ? `${t('wizard.advancedPkgsBtn')} (${customPackages.length})`
                    : t('wizard.advancedPkgsBtn')}
                </span>
              </button>
            </div>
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

            {advancedPkgsOpen && (
              <div className="advanced-pkg-panel">
                <div className="field-label" style={{ marginBottom: 6 }}>
                  {t('wizard.advancedSingleTitle')}
                </div>
                <div style={{ fontSize: 11, color: 'var(--text-muted)', marginBottom: 10 }}>
                  {t('wizard.advancedSingleHint')}
                </div>
                <div className="section-gap" style={{ gap: 10 }}>
                  {TOOLKITS.filter((k) => k !== 'desktop').map((kit) => {
                    const kitChecked = selectedToolkits.includes(kit);
                    return (
                      <div key={kit}>
                        <div style={{ fontSize: 12, fontWeight: 600, marginBottom: 5 }}>
                          {t(`toolkit.${kit}`)}
                        </div>
                        <div className="pkg-chip-grid">
                          {getToolkitPackagesForDistro(distro, kit).map((pkg) => {
                            const active = kitChecked || customPackages.includes(pkg);
                            return (
                              <button
                                key={`${kit}-${pkg}`}
                                type="button"
                                className={`pkg-chip font-mono-code${active ? ' selected' : ''}`}
                                aria-pressed={active}
                                onClick={() => handleToggleSingleTool(kit, pkg)}
                              >
                                {pkg}
                              </button>
                            );
                          })}
                        </div>
                      </div>
                    );
                  })}
                </div>

                <div style={{ marginTop: 14, paddingTop: 12, borderTop: '1px solid var(--border)' }}>
                  <label className="field-label" htmlFor="wiz-custom-pkgs">
                    {t('wizard.customPkgLabel', {
                      mgr: distro === 'centos_stream9' || distro === 'fedora42' ? 'dnf' : 'apt',
                    })}
                  </label>
                  <div style={{ display: 'flex', gap: 8, alignItems: 'center' }}>
                    <input
                      id="wiz-custom-pkgs"
                      type="text"
                      className="field-input font-mono-code"
                      style={{ flex: 1, minWidth: 0 }}
                      value={customPkgInput}
                      onChange={(e) => {
                        setCustomPkgInput(e.target.value);
                        setCustomPkgError(null);
                      }}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter') {
                          e.preventDefault();
                          handleAddCustomPackages();
                        }
                      }}
                      placeholder={t('wizard.customPkgPlaceholder')}
                    />
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => handleAddCustomPackages()}
                    >
                      <Plus size={13} />
                      <span>{t('wizard.customPkgAdd')}</span>
                    </button>
                  </div>
                  {customPkgError && (
                    <div className="field-error" role="alert" style={{ marginTop: 6 }}>
                      {customPkgError}
                    </div>
                  )}
                  <div className="pkg-chip-grid" style={{ marginTop: 8 }}>
                    {POPULAR_EXTRA_PACKAGES.map((pkg) => {
                      const added = customPackages.includes(pkg);
                      return (
                        <button
                          key={`pop-${pkg}`}
                          type="button"
                          className={`pkg-chip font-mono-code${added ? ' selected' : ''}`}
                          onClick={() =>
                            added
                              ? handleRemoveCustomPackage(pkg)
                              : handleAddCustomPackages(pkg)
                          }
                        >
                          + {pkg}
                        </button>
                      );
                    })}
                  </div>
                  {customPackages.length > 0 && (
                    <div style={{ marginTop: 10 }}>
                      <div style={{ fontSize: 11, color: 'var(--text-secondary)', marginBottom: 6 }}>
                        {t('wizard.customPkgQueued', { count: customPackages.length })}
                      </div>
                      <div className="pkg-chip-grid">
                        {customPackages.map((pkg) => (
                          <button
                            key={`q-${pkg}`}
                            type="button"
                            className="pkg-chip font-mono-code selected"
                            aria-label={`${t('ports.deleteBtn')} ${pkg}`}
                            onClick={() => handleRemoveCustomPackage(pkg)}
                          >
                            <span>{pkg}</span>
                            <X size={11} />
                          </button>
                        ))}
                      </div>
                    </div>
                  )}
                </div>
              </div>
            )}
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
            disabled={mirrorBusy}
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
                disabled={mirrorBusy}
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
                disabled={mirrorBusy}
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
                disabled={mirrorBusy}
                onChange={(e) => {
                  setDownloadProxyPort(e.target.value);
                  setDownloadRouteError(null);
                }}
                placeholder="7897"
              />
              <button
                type="button"
                className="btn btn-xs"
                disabled={mirrorBusy || proxyDetectBusy}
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
            disabled={importing || deployBlocked}
          >
            <Download size={15} />
            <span>{t('wizard.startDeploy')}</span>
          </button>

          {(!deployQueue || deployQueue.jobs.length === 0) && (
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
          )}
        </div>

        {enqueueNotice && (
          <div className="notice-banner" role="status" style={{ marginTop: 12 }}>
            {enqueueNotice}
          </div>
        )}

        {deployQueue && deployQueue.jobs.length > 0 && (
          <div style={{ marginTop: 14 }}>
            <DeployQueuePanel
              jobs={deployQueue.jobs}
              nowMs={deployQueue.nowMs}
              defaultExpandLogs
              remediationBusy={remediationBusy}
              remediationFeedback={remediationFeedback}
              onCancel={deployQueue.cancelJob}
              onRetry={deployQueue.retryJob}
              onRemove={deployQueue.removeJob}
              onClearFinished={deployQueue.clearFinished}
              onDismissDiagnosis={deployQueue.dismissDiagnosis}
              onSwitchToInstance={(id) => {
                void ipc.switchInstance(id).then(() => onRefresh()).then(() => onComplete());
              }}
              onOpenOverview={onComplete}
              onRemediationAction={(act, job) => void handleRemediationAction(act, job)}
              onReloadSerialLog={handleLoadLastLog}
            />
          </div>
        )}

        {(!deployQueue || deployQueue.jobs.length === 0) && logsOpen && (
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
              disabled={!localPath.trim() || importing || queueBusy}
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
