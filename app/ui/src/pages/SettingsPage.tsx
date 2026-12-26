import React, { useCallback, useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  AlertTriangle,
  ArrowUpCircle,
  Check,
  Copy,
  Cpu,
  Download,
  ExternalLink,
  Eye,
  EyeOff,
  FolderOpen,
  Gauge,
  Globe,
  HardDrive,
  KeyRound,
  Network,
  Play,
  RefreshCw,
  RotateCcw,
  Shield,
  Square,
  Terminal,
  Trash2,
} from 'lucide-react';
import type {
  AppSnapshot,
  DesktopCredentials,
  NetworkMode,
  VmInstance,
  VmNetworkConfig,
} from '../lib/types';
import { isValidPort } from '../lib/encoding';
import {
  NETWORK_SUBNET_PRESETS,
  deriveSubnetGatewayDns,
  formatBytes,
  getEffectiveNetwork,
  ipc,
  suggestAvailableIpLocal,
  validateNetworkDraft,
} from '../lib/ipc';
import { useSyncedDraft } from '../hooks/useSyncedDraft';
import { useSafeTimeout } from '../hooks/useSafeTimeout';
import { useToast } from '../hooks/useToast';
import type { AppUpdaterState } from '../hooks/useAppUpdater';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { ProvisionLogPanel, type LogLineEntry } from '../components/ProvisionLogPanel';
import type { PageId } from '../components/Sidebar';

interface SettingsPageProps {
  snapshot: AppSnapshot;
  updater: AppUpdaterState;
  onRefresh: () => Promise<void>;
  onNavigate?: (page: PageId) => void;
}

export const SettingsPage: React.FC<SettingsPageProps> = React.memo(
  ({ snapshot, updater, onRefresh }) => {
  const { t } = useTranslation();
  const toast = useToast();
  const { config, runtime, install_drive } = snapshot;
  const activeInstanceId = config.active_instance_id ?? runtime.instance_id ?? 'default';

  const { draft: vcpus, setDraft: setVcpus, markSaved: resetVcpusDirty } = useSyncedDraft(config.vcpus);
  const { draft: memoryMb, setDraft: setMemoryMb, markSaved: resetMemDirty } = useSyncedDraft(config.memory_mb);
  const { draft: storageDir, setDraft: setStorageDir, markSaved: resetStorageDirty } = useSyncedDraft(config.storage_dir);
  const { draft: proxyPort, setDraft: setProxyPort, markSaved: resetProxyDirty } = useSyncedDraft(
    config.host_proxy_port ? String(config.host_proxy_port) : ''
  );
  const {
    draft: downloadUseProxy,
    setDraft: setDownloadUseProxy,
    markSaved: resetDownloadUseProxyDirty,
  } = useSyncedDraft(config.download_use_proxy ?? false);
  const {
    draft: fastBoot,
    setDraft: setFastBoot,
    markSaved: resetFastBootDirty,
  } = useSyncedDraft(config.fast_boot ?? true);
  const {
    draft: closeToTray,
    setDraft: setCloseToTray,
    markSaved: resetCloseToTrayDirty,
  } = useSyncedDraft(config.close_to_tray ?? true);
  const {
    draft: idleReclaim,
    setDraft: setIdleReclaim,
    markSaved: resetIdleReclaimDirty,
  } = useSyncedDraft(config.idle_reclaim ?? true);

  const {
    draft: importHostKeys,
    setDraft: setImportHostKeys,
    markSaved: resetImportHostDirty,
  } = useSyncedDraft(config.import_host_ssh_keys ?? true);
  const { draft: customKeysText, setDraft: setCustomKeysText, markSaved: resetCustomKeysDirty } = useSyncedDraft(
    (config.custom_ssh_public_keys ?? []).join('\n')
  );
  const [hostKeys, setHostKeys] = useState<string[]>([]);
  const [accountCreds, setAccountCreds] = useState<DesktopCredentials | null>(null);
  const [showRootPass, setShowRootPass] = useState(false);
  const [copiedRootPass, setCopiedRootPass] = useState(false);
  const [newRootPass, setNewRootPass] = useState('');
  const [showNewRootPass, setShowNewRootPass] = useState(false);
  const { schedule } = useSafeTimeout();

  const [busy, setBusy] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [factoryConfirmOpen, setFactoryConfirmOpen] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<VmInstance | null>(null);
  const [serialLogOpen, setSerialLogOpen] = useState(false);
  const [serialLogEntries, setSerialLogEntries] = useState<LogLineEntry[]>([]);
  const [netTargetId, setNetTargetId] = useState<string>(activeInstanceId);
  const [netDraft, setNetDraft] = useState<VmNetworkConfig>(() => {
    const inst =
      (config.instances ?? []).find((i) => i.id === activeInstanceId) ?? config.instances?.[0];
    return getEffectiveNetwork(inst);
  });
  const [netDirty, setNetDirty] = useState(false);

  useEffect(() => {
    const list = config.instances ?? [];
    if (list.length === 0) return;
    if (!list.some((i) => i.id === netTargetId)) {
      const fallback = list.find((i) => i.id === activeInstanceId) ?? list[0];
      setNetTargetId(fallback.id);
      setNetDraft(getEffectiveNetwork(fallback));
      setNetDirty(false);
    } else if (!netDirty) {
      const current = list.find((i) => i.id === netTargetId);
      if (current) {
        setNetDraft(getEffectiveNetwork(current));
      }
    }
  }, [config.instances, activeInstanceId, netTargetId, netDirty]);

  useEffect(() => {
    resetVcpusDirty();
    resetMemDirty();
    resetStorageDirty();
    resetProxyDirty();
    resetDownloadUseProxyDirty();
    resetFastBootDirty();
    resetCloseToTrayDirty();
    resetIdleReclaimDirty();
    resetImportHostDirty();
    resetCustomKeysDirty();
    setAccountCreds(null);
    setShowRootPass(false);
    setCopiedRootPass(false);
    setNewRootPass('');
    setNotice(null);
    setErrorMsg(null);
  }, [
    activeInstanceId,
    resetVcpusDirty,
    resetMemDirty,
    resetStorageDirty,
    resetProxyDirty,
    resetDownloadUseProxyDirty,
    resetFastBootDirty,
    resetCloseToTrayDirty,
    resetIdleReclaimDirty,
    resetImportHostDirty,
    resetCustomKeysDirty,
  ]);

  const loadHostKeys = useCallback(async () => {
    try {
      const keys = await ipc.listHostSshKeys();
      setHostKeys(keys);
    } catch {
      // ignore if unavailable
    }
  }, []);

  useEffect(() => {
    void loadHostKeys();
  }, [loadHostKeys]);

  const handleApplyCompute = async () => {
    setBusy('compute');
    setNotice(null);
    setErrorMsg(null);
    try {
      await toast.track(
        t('toast.savingSettings'),
        () => ipc.updateResources(vcpus, memoryMb),
        { success: t('settings.computeApplied') }
      );
      resetVcpusDirty();
      resetMemDirty();
      setNotice(t('settings.computeApplied'));
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };

  const handleBrowseStorage = async () => {
    try {
      const dir = await ipc.pickFolder(t('settings.storageLocation'));
      if (dir) {
        setStorageDir(dir);
      }
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    }
  };

  const handleMigrateStorage = async () => {
    if (!storageDir.trim()) return;
    setBusy('storage');
    setNotice(null);
    setErrorMsg(null);
    try {
      await toast.track(
        t('toast.migratingStorage'),
        () => ipc.migrateStorage(storageDir.trim()),
        { success: t('toast.storageMigrated') }
      );
      resetStorageDirty();
      setNotice(t('settings.migrateOk'));
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };

  const handleSaveSsh = async () => {
    setBusy('ssh');
    setNotice(null);
    setErrorMsg(null);
    try {
      const lines = customKeysText
        .split(/\r?\n/)
        .map((l: string) => l.trim())
        .filter((l: string) => l.length > 0 && !l.startsWith('#'));
      const res = await toast.track(
        t('toast.savingSettings'),
        () => ipc.updateSshSettings(importHostKeys, lines),
        { success: t('settings.sshSaved') }
      );
      setHostKeys(res.host_keys);
      resetImportHostDirty();
      resetCustomKeysDirty();
      setNotice(t('settings.sshSaved'));
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };

  const ensureAccountCreds = async (): Promise<DesktopCredentials | null> => {
    if (accountCreds) return accountCreds;
    try {
      const creds = await ipc.getDesktopCredentials();
      setAccountCreds(creds);
      return creds;
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
      return null;
    }
  };

  const handleToggleRevealRoot = async () => {
    if (!showRootPass) {
      const loaded = await ensureAccountCreds();
      if (!loaded) return;
    }
    setShowRootPass((v) => !v);
  };

  const handleCopyRootPass = async () => {
    const loaded = await ensureAccountCreds();
    const val = loaded?.root_password;
    if (!val) return;
    await navigator.clipboard?.writeText(val).catch(() => {});
    setCopiedRootPass(true);
    schedule(() => setCopiedRootPass(false), 1500);
  };

  const handleUpdateRootPassword = async () => {
    setNotice(null);
    setErrorMsg(null);
    if (!newRootPass || newRootPass.length > 128 || /[\0\r\n\u0085\u2028\u2029]/.test(newRootPass)) {
      setErrorMsg(t('settings.rootPasswordInvalid'));
      return;
    }
    setBusy('root-password');
    try {
      await toast.track(
        t('toast.savingSettings'),
        () => ipc.updateRootPassword(newRootPass),
        { success: t('settings.rootPasswordUpdated') }
      );
      setAccountCreds((prev) => (prev ? { ...prev, root_password: newRootPass } : prev));
      setNewRootPass('');
      setNotice(t('settings.rootPasswordUpdated'));
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };

  const handleSwitchMirror = async () => {
    setBusy('mirror');
    setNotice(null);
    setErrorMsg(null);
    try {
      const res = await toast.track(
        t('toast.mirrorProbing'),
        () => ipc.switchAptMirror(),
        { success: (r) => `${r.mirror} (${r.latency_ms} ms)` }
      );
      setNotice(`${res.mirror} (${res.latency_ms} ms)`);
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };

  const handleSyncProxy = async () => {
    setNotice(null);
    setErrorMsg(null);
    const trimmed = proxyPort.trim();
    let portVal: number | null = null;
    if (trimmed !== '' && trimmed !== '0') {
      const parsed = Number(trimmed);
      if (!isValidPort(parsed)) {
        setErrorMsg(t('ports.invalidPort'));
        return;
      }
      portVal = parsed;
    }
    setBusy('proxy');
    try {
      await toast.track(
        t('toast.savingSettings'),
        () => ipc.syncHostProxy(portVal),
        { success: t('settings.proxyApplied') }
      );
      resetProxyDirty();
      setNotice(t('settings.proxyApplied'));
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };

  const handleTogglePerf = async (
    nextFastBoot: boolean,
    nextCloseToTray: boolean,
    nextIdleReclaim: boolean
  ) => {
    const prevFast = fastBoot;
    const prevTray = closeToTray;
    const prevIdle = idleReclaim;
    setNotice(null);
    setErrorMsg(null);
    setFastBoot(nextFastBoot);
    setCloseToTray(nextCloseToTray);
    setIdleReclaim(nextIdleReclaim);
    setBusy('performance');
    try {
      await toast.track(
        t('toast.savingSettings'),
        () => ipc.updatePerformanceSettings(nextFastBoot, nextCloseToTray, nextIdleReclaim),
        { success: t('settings.perfSaved') }
      );
      resetFastBootDirty();
      resetCloseToTrayDirty();
      resetIdleReclaimDirty();
      setNotice(t('settings.perfSaved'));
      await onRefresh();
    } catch (e) {
      setFastBoot(prevFast);
      setCloseToTray(prevTray);
      setIdleReclaim(prevIdle);
      resetFastBootDirty();
      resetCloseToTrayDirty();
      resetIdleReclaimDirty();
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };

  const handleToggleDownloadUseProxy = async () => {
    const next = !downloadUseProxy;
    setNotice(null);
    setErrorMsg(null);
    const trimmed = proxyPort.trim();
    let portVal: number | null | undefined = undefined;
    if (trimmed !== '' && trimmed !== '0') {
      const parsed = Number(trimmed);
      if (isValidPort(parsed)) {
        portVal = parsed;
      }
    }
    setDownloadUseProxy(next);
    setBusy('download-proxy');
    try {
      await toast.track(
        t('toast.savingSettings'),
        () => ipc.updateDownloadProxy(next, portVal),
        { success: t('settings.downloadProxySaved') }
      );
      resetDownloadUseProxyDirty();
      setNotice(t('settings.downloadProxySaved'));
      await onRefresh();
    } catch (e) {
      setDownloadUseProxy(!next);
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };

  const handleExportDiag = async () => {
    setBusy('diag');
    setNotice(null);
    setErrorMsg(null);
    try {
      const res = await toast.track(
        t('settings.exportDiag'),
        () => ipc.exportDiagnostics(),
        { success: (r) => t('settings.diagExported', { path: r.zip_path }) }
      );
      setNotice(t('settings.diagExported', { path: res.zip_path }));
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };

  const handleCleanCache = async () => {
    setBusy('cache');
    setNotice(null);
    setErrorMsg(null);
    try {
      const res = await toast.track(
        t('settings.cleanCacheBtn'),
        () => ipc.clearDownloadCache(),
        {
          success: (r) =>
            r.removed_files > 0
              ? t('settings.cacheCleaned', {
                  count: r.removed_files,
                  size: formatBytes(r.freed_bytes),
                })
              : t('settings.cacheAlreadyClean'),
        }
      );
      setNotice(
        res.removed_files > 0
          ? t('settings.cacheCleaned', {
              count: res.removed_files,
              size: formatBytes(res.freed_bytes),
            })
          : t('settings.cacheAlreadyClean')
      );
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };

  const handleDetectProxy = async () => {
    setBusy('detect-proxy');
    setNotice(null);
    setErrorMsg(null);
    try {
      const det = await ipc.detectHostProxy();
      if (det.detected_port) {
        setProxyPort(String(det.detected_port));
        setNotice(
          t('settings.proxyDetected', {
            port: det.detected_port,
            source: det.source ?? 'local',
          })
        );
      } else {
        setNotice(t('settings.proxyNotFound'));
      }
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };

  const handleLoadSerialLog = async () => {
    setBusy('serial');
    setErrorMsg(null);
    try {
      const lines = await ipc.tailSerialLog(160);
      setSerialLogEntries(lines.map((text, idx) => ({ id: idx + 1, source: 'serial', text })));
      setSerialLogOpen(true);
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };

  const updateResult = updater.result;
  const updateProgress = updater.progress;
  const updateError = updater.error;
  const autoCheckUpdates = config.auto_check_updates ?? true;
  const includePrereleases = config.update_include_prereleases ?? false;
  const skippedVersion = config.skipped_update_version ?? '';

  const handleToggleAutoCheckUpdates = async () => {
    setBusy('update-prefs');
    setErrorMsg(null);
    try {
      const next = !autoCheckUpdates;
      await toast.track(
        t('toast.saving'),
        () => ipc.updateUpdateSettings({ auto_check_updates: next }),
        { success: t('toast.saved') }
      );
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };

  const handleToggleIncludePrereleases = async () => {
    setBusy('update-prefs');
    setErrorMsg(null);
    try {
      const next = !includePrereleases;
      await toast.track(
        t('toast.saving'),
        () => ipc.updateUpdateSettings({ update_include_prereleases: next }),
        { success: t('toast.saved') }
      );
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };

  const handleCheckUpdate = async () => {
    setErrorMsg(null);
    const res = await updater.checkNow({ includePrereleases, silent: false });
    if (res?.status === 'available' && res.latest_version) {
      toast.info(t('settings.updateAvailable', { version: res.latest_version }));
    } else if (res?.status === 'up_to_date') {
      toast.success(t('settings.updateUpToDate', { version: res.current_version }));
    } else if (res?.status === 'error') {
      toast.error(res.error || 'Update check failed');
    }
  };

  const handleInstallUpdate = async () => {
    setErrorMsg(null);
    const hasRunning =
      runtime.state === 'Running' ||
      runtime.state === 'Starting' ||
      runtime.state === 'Stopping' ||
      Object.values(snapshot.instance_states ?? {}).some(
        (st) => st === 'Running' || st === 'Starting' || st === 'Stopping'
      );
    if (hasRunning) {
      updater.openPrompt();
      return;
    }
    await updater.installNow();
  };

  const handleConfirmDeleteInstance = async () => {
    if (!deleteTarget) return;
    setBusy('delete');
    setErrorMsg(null);
    try {
      await toast.track(
        t('toast.vmDeleting'),
        () => ipc.deleteInstance(deleteTarget.id),
        { success: t('toast.vmDeleted') }
      );
      setDeleteTarget(null);
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };

  const instances = config.instances ?? [];
  const instanceStates = snapshot.instance_states ?? {};
  const activeInstance =
    instances.find((i) => i.id === activeInstanceId) ?? instances[0];
  const activeGuestUser =
    activeInstance?.guest_username || accountCreds?.username || 'tinsley';
  const vmRunning = runtime.state === 'Running';
  const anyVmActive =
    vmRunning ||
    runtime.state === 'Starting' ||
    runtime.state === 'Stopping' ||
    runtime.state === 'Downloading' ||
    runtime.state === 'Resetting' ||
    Object.values(instanceStates).some(
      (st) => st === 'Running' || st === 'Starting' || st === 'Stopping'
    );
  const vmBusy = anyVmActive;
  const switchingLocked =
    runtime.state === 'Downloading' || runtime.state === 'Resetting';

  const netValidationErr = validateNetworkDraft(netDraft, instances, netTargetId);
  const netTargetInstance =
    instances.find((i) => i.id === netTargetId) ?? activeInstance;
  const netTargetState =
    instanceStates[netTargetId] ??
    (netTargetId === activeInstanceId ? runtime.state : 'Stopped');
  const netTargetRunning = netTargetState === 'Running' || netTargetState === 'Starting';
  const netDerived = deriveSubnetGatewayDns(netDraft.subnet_cidr);

  const selectNetTarget = (id: string) => {
    setNetTargetId(id);
    const target = instances.find((i) => i.id === id);
    setNetDraft(getEffectiveNetwork(target));
    setNetDirty(false);
    setNotice(null);
    setErrorMsg(null);
  };

  const handleAutoAssignIp = async () => {
    setErrorMsg(null);
    try {
      const freeIp = await ipc.suggestGuestIp(netDraft.subnet_cidr, netTargetId);
      setNetDraft((prev) => ({ ...prev, guest_ip: freeIp }));
      setNetDirty(true);
    } catch {
      const localIp = suggestAvailableIpLocal(netDraft.subnet_cidr, instances, netTargetId);
      if (localIp) {
        setNetDraft((prev) => ({ ...prev, guest_ip: localIp }));
        setNetDirty(true);
      } else {
        setErrorMsg(t('settings.netErrInvalidSubnet'));
      }
    }
  };

  const handleSaveAdvNetwork = async () => {
    if (!netTargetInstance || netValidationErr) return;
    setBusy('adv-network');
    setNotice(null);
    setErrorMsg(null);
    try {
      await toast.track(
        t('toast.savingSettings'),
        () => ipc.updateInstanceNetwork(netTargetInstance.id, netDraft),
        { success: t('settings.advNetworkSaved') }
      );
      setNetDirty(false);
      setNotice(t('settings.advNetworkSaved'));
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };

  const handleToggleInstancePower = async (instId: string, currentlyRunning: boolean) => {
    setBusy(`power-${instId}`);
    setNotice(null);
    setErrorMsg(null);
    try {
      if (currentlyRunning) {
        await toast.track(
          t('toast.vmStopping'),
          () => ipc.stopInstance(instId),
          { success: t('toast.vmStopped') }
        );
      } else {
        await toast.track(
          t('toast.vmStarting'),
          () => ipc.startInstance(instId),
          { success: t('toast.vmStarted') }
        );
      }
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };

  const formatNetError = () => {
    if (!netValidationErr) return null;
    switch (netValidationErr.code) {
      case 'invalid_subnet':
        return t('settings.netErrInvalidSubnet');
      case 'invalid_ip':
        return t('settings.netErrInvalidIp');
      case 'ip_outside_subnet':
        return t('settings.netErrOutsideSubnet');
      case 'ip_reserved':
        return t('settings.netErrReservedIp');
      case 'invalid_segment':
        return t('settings.netErrInvalidSegment');
      case 'ip_conflict':
        return t('settings.netErrConflict', {
          ip: netValidationErr.conflictIp,
          name: netValidationErr.conflictName,
        });
    }
  };

  return (
    <div className="section-gap">
      <div className="page-header">
        <h1 className="page-title">{t('settings.title')}</h1>
        <span className="tag-subtle font-mono-code">
          {t('settings.appInfo')}: {t('app.version')}
        </span>
      </div>

      {errorMsg && (
        <div className="notice-banner error" role="alert">
          {errorMsg}
        </div>
      )}
      {notice && (
        <div className="notice-banner ok" role="status">
          {notice}
        </div>
      )}

      {/* Compute */}
      <section className="card">
        <div className="row-between" style={{ marginBottom: 14 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <Cpu size={16} style={{ color: 'var(--accent-blue)' }} />
            <h2 className="section-label" style={{ margin: 0 }}>{t('settings.sectionCompute')}</h2>
          </div>
          <button
            type="button"
            className="btn btn-primary btn-sm"
            disabled={busy !== null}
            onClick={handleApplyCompute}
          >
            {t('settings.applyCompute')}
          </button>
        </div>

        <div className="two-col">
          <div>
            <label className="field-label" htmlFor="set-vcpus">
              {t('settings.vcpus')}: <strong>{vcpus} vCPU</strong>
            </label>
            <input
              id="set-vcpus"
              type="range"
              min={1}
              max={8}
              step={1}
              value={vcpus}
              onChange={(e) => setVcpus(Number(e.target.value))}
            />
          </div>
          <div>
            <label className="field-label" htmlFor="set-mem">
              {t('settings.memory')}: <strong>{memoryMb} MB</strong>
            </label>
            <input
              id="set-mem"
              type="range"
              min={1024}
              max={8192}
              step={512}
              value={memoryMb}
              onChange={(e) => setMemoryMb(Number(e.target.value))}
            />
          </div>
        </div>
      </section>

      {/* Performance */}
      <section className="card">
        <div className="row-between" style={{ marginBottom: 12 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <Gauge size={16} style={{ color: 'var(--accent-blue)' }} />
            <h2 className="section-label" style={{ margin: 0 }}>{t('settings.sectionPerformance')}</h2>
          </div>
        </div>

        <div className="divider-list">
          <div className="divider-row">
            <div style={{ flex: 1, minWidth: 0 }}>
              <div style={{ fontSize: 13, fontWeight: 500 }}>{t('settings.fastBootLabel')}</div>
              <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginTop: 2 }}>
                {t('settings.fastBootHint')}
              </div>
            </div>
            <button
              type="button"
              role="switch"
              aria-checked={fastBoot}
              aria-label={t('settings.fastBootLabel')}
              className={`switch-btn${fastBoot ? ' on' : ''}`}
              disabled={busy !== null}
              onClick={() => void handleTogglePerf(!fastBoot, closeToTray, idleReclaim)}
            />
          </div>

          <div className="divider-row">
            <div style={{ flex: 1, minWidth: 0 }}>
              <div style={{ fontSize: 13, fontWeight: 500 }}>{t('settings.closeToTrayLabel')}</div>
              <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginTop: 2 }}>
                {t('settings.closeToTrayHint')}
              </div>
            </div>
            <button
              type="button"
              role="switch"
              aria-checked={closeToTray}
              aria-label={t('settings.closeToTrayLabel')}
              className={`switch-btn${closeToTray ? ' on' : ''}`}
              disabled={busy !== null}
              onClick={() => void handleTogglePerf(fastBoot, !closeToTray, idleReclaim)}
            />
          </div>

          <div className="divider-row">
            <div style={{ flex: 1, minWidth: 0 }}>
              <div style={{ fontSize: 13, fontWeight: 500 }}>{t('settings.idleReclaimLabel')}</div>
              <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginTop: 2 }}>
                {t('settings.idleReclaimHint')}
              </div>
            </div>
            <button
              type="button"
              role="switch"
              aria-checked={idleReclaim}
              aria-label={t('settings.idleReclaimLabel')}
              className={`switch-btn${idleReclaim ? ' on' : ''}`}
              disabled={busy !== null}
              onClick={() => void handleTogglePerf(fastBoot, closeToTray, !idleReclaim)}
            />
          </div>
        </div>
      </section>

      {/* Storage & Install Drive */}
      <section className="card">
        <div className="row-between" style={{ marginBottom: 12 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <HardDrive size={16} style={{ color: 'var(--accent-blue)' }} />
            <h2 className="section-label" style={{ margin: 0 }}>{t('settings.sectionStorage')}</h2>
          </div>
          {install_drive && (
            <span className="tag-subtle font-mono-code">
              {t('settings.driveSummary', {
                exeDrive: install_drive.exe_drive,
                storageDrive: install_drive.storage_drive,
              })}
            </span>
          )}
        </div>

        {install_drive && !install_drive.on_system_drive && (
          <div className="notice-banner warn" style={{ marginBottom: 12 }}>
            <div style={{ display: 'flex', alignItems: 'flex-start', gap: 8 }}>
              <AlertTriangle size={16} style={{ color: 'var(--status-warn)', flexShrink: 0, marginTop: 2 }} />
              <div>
                <div style={{ fontWeight: 600, fontSize: 13 }}>
                  {t('drive.warnTitle', {
                    exeDrive: install_drive.exe_drive,
                    systemDrive: install_drive.system_drive,
                  })}
                </div>
                <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginTop: 3 }}>
                  {t('drive.warnConsequence')}
                </div>
                <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginTop: 3 }}>
                  {t('drive.warnAction')}
                </div>
              </div>
            </div>
          </div>
        )}

        <div className="divider-list">
          {install_drive && (
            <div className="divider-row">
              <span style={{ fontSize: 12, color: 'var(--text-secondary)' }}>
                {t('settings.exeLocation')}
              </span>
              <span
                className="font-mono-code"
                style={{ fontSize: 12, minWidth: 0, overflowWrap: 'anywhere' }}
              >
                {install_drive.exe_path}
              </span>
            </div>
          )}
          <div className="divider-row" style={{ flexDirection: 'column', alignItems: 'stretch', gap: 8 }}>
            <label className="field-label" htmlFor="set-storage-dir" style={{ marginBottom: 0 }}>
              {t('settings.storageLocation')}
            </label>
            <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
              <input
                id="set-storage-dir"
                type="text"
                className="field-input font-mono-code"
                style={{ flex: 1, minWidth: 220 }}
                value={storageDir}
                onChange={(e) => setStorageDir(e.target.value)}
              />
              <button type="button" className="btn" onClick={handleBrowseStorage}>
                <FolderOpen size={14} />
                <span>{t('settings.browseFolder')}</span>
              </button>
              <button
                type="button"
                className="btn btn-primary"
                disabled={busy !== null || vmBusy || !storageDir.trim()}
                title={vmBusy ? t('instance.switchRunning') : undefined}
                onClick={handleMigrateStorage}
              >
                <span>{busy === 'storage' ? t('settings.migrating') : t('settings.migrateBtn')}</span>
              </button>
              <button
                type="button"
                className="btn"
                disabled={busy !== null}
                onClick={() => void handleCleanCache()}
              >
                <Trash2 size={13} />
                <span>{t('settings.cleanCacheBtn')}</span>
              </button>
            </div>
          </div>
        </div>
      </section>

      {/* SSH Key Auto-Import & Custom Keys */}
      <section className="card">
        <div className="row-between" style={{ marginBottom: 12 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <KeyRound size={16} style={{ color: 'var(--accent-blue)' }} />
            <h2 className="section-label" style={{ margin: 0 }}>{t('settings.sectionSsh')}</h2>
          </div>
          <button
            type="button"
            className="btn btn-primary btn-sm"
            disabled={busy !== null}
            onClick={handleSaveSsh}
          >
            {t('settings.saveSshBtn')}
          </button>
        </div>

        <div className="divider-list">
          <div className="divider-row">
            <span style={{ fontSize: 13 }}>{t('settings.guestUsernameLabel')}</span>
            <span className="font-mono-code" style={{ fontSize: 12 }}>
              {activeGuestUser}
            </span>
          </div>

          <div className="divider-row">
            <span style={{ fontSize: 13 }}>{t('settings.rootPasswordLabel')}</span>
            <div className="btn-group">
              <span className="font-mono-code" style={{ fontSize: 12 }}>
                {showRootPass && accountCreds?.root_password
                  ? accountCreds.root_password
                  : '••••••••'}
              </span>
              <button
                type="button"
                className="btn btn-sm"
                disabled={busy !== null}
                aria-label={showRootPass ? t('settings.hidePassword') : t('settings.revealPassword')}
                onClick={() => void handleToggleRevealRoot()}
              >
                {showRootPass ? <EyeOff size={13} /> : <Eye size={13} />}
              </button>
              <button
                type="button"
                className="btn btn-sm"
                disabled={busy !== null}
                onClick={() => void handleCopyRootPass()}
              >
                {copiedRootPass ? <Check size={13} /> : <Copy size={13} />}
                <span>{copiedRootPass ? t('wizard.copied') : t('settings.copyPassword')}</span>
              </button>
            </div>
          </div>

          <div className="divider-row" style={{ flexDirection: 'column', alignItems: 'stretch', gap: 8 }}>
            <label className="field-label" htmlFor="set-new-root-pass" style={{ marginBottom: 0 }}>
              {t('settings.newRootPasswordLabel')}
            </label>
            <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap', alignItems: 'center' }}>
              <input
                id="set-new-root-pass"
                type={showNewRootPass ? 'text' : 'password'}
                autoComplete="new-password"
                className="field-input font-mono-code"
                style={{ flex: 1, minWidth: 200 }}
                value={newRootPass}
                onChange={(e) => setNewRootPass(e.target.value)}
                placeholder={t('settings.newRootPasswordPlaceholder')}
              />
              <button
                type="button"
                className="btn btn-sm"
                aria-label={showNewRootPass ? t('settings.hideNewPassword') : t('settings.revealNewPassword')}
                onClick={() => setShowNewRootPass((v) => !v)}
              >
                {showNewRootPass ? <EyeOff size={14} /> : <Eye size={14} />}
              </button>
              <button
                type="button"
                className="btn"
                disabled={busy !== null || !newRootPass}
                onClick={() => void handleUpdateRootPassword()}
              >
                <span>{t('settings.updateRootPasswordBtn')}</span>
              </button>
            </div>
          </div>

          <div className="divider-row">
            <span style={{ fontSize: 13 }}>{t('settings.importHostKeysLabel')}</span>
            <button
              type="button"
              role="switch"
              aria-checked={importHostKeys}
              aria-label={t('settings.importHostKeysLabel')}
              className={`switch-btn${importHostKeys ? ' on' : ''}`}
              onClick={() => setImportHostKeys(!importHostKeys)}
            />
          </div>

          <div className="divider-row" style={{ flexDirection: 'column', alignItems: 'stretch', gap: 6 }}>
            <div className="field-label" style={{ marginBottom: 0 }}>
              {t('settings.detectedHostKeys')} ({hostKeys.length})
            </div>
            {hostKeys.length === 0 ? (
              <div style={{ fontSize: 12, color: 'var(--text-muted)' }}>{t('settings.noHostKeys')}</div>
            ) : (
              hostKeys.map((k, i) => (
                <div
                  key={i}
                  className="font-mono-code"
                  style={{ fontSize: 11, color: 'var(--text-secondary)', wordBreak: 'break-all' }}
                >
                  {k.length > 84 ? `${k.slice(0, 48)}...${k.slice(-28)}` : k}
                </div>
              ))
            )}
          </div>

          <div className="divider-row" style={{ flexDirection: 'column', alignItems: 'stretch', gap: 6 }}>
            <label className="field-label" htmlFor="set-custom-ssh" style={{ marginBottom: 0 }}>
              {t('settings.customKeysLabel')}
            </label>
            <textarea
              id="set-custom-ssh"
              className="field-input font-mono-code"
              rows={3}
              value={customKeysText}
              onChange={(e) => setCustomKeysText(e.target.value)}
              placeholder="ssh-ed25519 AAAA... user@host"
            />
          </div>
        </div>
      </section>

      {/* Advanced Network Options (VMware-style per-VM mode, IP occupation & multi-VM concurrency) */}
      <section className="card">
        <div className="row-between" style={{ marginBottom: 14 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <Network size={16} style={{ color: 'var(--accent-blue)' }} />
            <h2 className="section-label" style={{ margin: 0 }}>
              {t('settings.sectionAdvNetwork')}
            </h2>
          </div>
          <button
            type="button"
            className="btn btn-primary btn-sm"
            disabled={busy !== null || !netTargetInstance || Boolean(netValidationErr)}
            onClick={() => void handleSaveAdvNetwork()}
          >
            {t('settings.saveAdvNetworkBtn')}
          </button>
        </div>

        <div className="section-gap" style={{ gap: 14 }}>
          {instances.length > 0 && (
            <div>
              <label className="field-label" htmlFor="set-adv-net-vm">
                {t('settings.advNetworkTargetVm')}
              </label>
              <select
                id="set-adv-net-vm"
                className="field-input"
                value={netTargetId}
                onChange={(e) => selectNetTarget(e.target.value)}
              >
                {instances.map((inst) => {
                  const st =
                    instanceStates[inst.id] ??
                    (inst.id === activeInstanceId ? runtime.state : 'Stopped');
                  const eff = getEffectiveNetwork(inst);
                  return (
                    <option key={inst.id} value={inst.id}>
                      {inst.name} · {t(`distro.${inst.distro}`, { defaultValue: inst.distro })} ·{' '}
                      {t(`status.${st}`)} · {eff.guest_ip}
                    </option>
                  );
                })}
              </select>
              {netTargetRunning && (
                <div className="net-derived-meta">{t('settings.advNetworkRunningHint')}</div>
              )}
            </div>
          )}

          <div className="net-mode-grid" role="radiogroup" aria-label={t('settings.sectionAdvNetwork')}>
            {(
              [
                {
                  mode: 'nat' as NetworkMode,
                  title: t('settings.netModeNatTitle'),
                  desc: t('settings.netModeNatDesc'),
                  icon: Globe,
                },
                {
                  mode: 'sandbox' as NetworkMode,
                  title: t('settings.netModeSandboxTitle'),
                  desc: t('settings.netModeSandboxDesc'),
                  icon: Shield,
                },
                {
                  mode: 'custom_lan' as NetworkMode,
                  title: t('settings.netModeLanTitle'),
                  desc: t('settings.netModeLanDesc'),
                  icon: Network,
                },
              ] as const
            ).map((opt) => {
              const Icon = opt.icon;
              const selected = netDraft.mode === opt.mode;
              return (
                <button
                  key={opt.mode}
                  type="button"
                  role="radio"
                  aria-checked={selected}
                  className={`net-mode-card${selected ? ' selected' : ''}`}
                  onClick={() => {
                    setNetDraft((prev) => {
                      if (opt.mode === 'custom_lan' && prev.subnet_cidr === '10.0.2.0/24') {
                        const suggested =
                          suggestAvailableIpLocal('10.20.0.0/24', instances, netTargetId) ??
                          '10.20.0.10';
                        return {
                          ...prev,
                          mode: opt.mode,
                          subnet_cidr: '10.20.0.0/24',
                          guest_ip: suggested,
                        };
                      }
                      return { ...prev, mode: opt.mode };
                    });
                    setNetDirty(true);
                  }}
                >
                  <span className="net-mode-title">
                    <Icon size={14} style={{ color: selected ? 'var(--accent-blue)' : 'var(--text-secondary)' }} />
                    <span>{opt.title}</span>
                  </span>
                  <span className="net-mode-desc">{opt.desc}</span>
                </button>
              );
            })}
          </div>

          <div className="two-col">
            <div>
              <label className="field-label" htmlFor="set-adv-net-subnet">
                {t('settings.netSubnetLabel')}
              </label>
              <input
                id="set-adv-net-subnet"
                type="text"
                className="field-input font-mono-code"
                value={netDraft.subnet_cidr}
                onChange={(e) => {
                  setNetDraft((prev) => ({ ...prev, subnet_cidr: e.target.value }));
                  setNetDirty(true);
                }}
                placeholder="10.0.2.0/24"
              />
              <div className="net-preset-row">
                {NETWORK_SUBNET_PRESETS.map((preset) => (
                  <button
                    key={preset}
                    type="button"
                    className={`pkg-chip font-mono-code${
                      netDraft.subnet_cidr.trim() === preset ? ' selected' : ''
                    }`}
                    onClick={() => {
                      const nextIp =
                        suggestAvailableIpLocal(preset, instances, netTargetId) ??
                        preset.replace('.0/24', '.10');
                      setNetDraft((prev) => ({
                        ...prev,
                        subnet_cidr: preset,
                        guest_ip: nextIp,
                      }));
                      setNetDirty(true);
                    }}
                  >
                    {preset}
                  </button>
                ))}
              </div>
            </div>

            <div>
              <label className="field-label" htmlFor="set-adv-net-ip">
                {t('settings.netGuestIpLabel')}
              </label>
              <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
                <input
                  id="set-adv-net-ip"
                  type="text"
                  className="field-input font-mono-code"
                  style={{ flex: 1, minWidth: 140 }}
                  value={netDraft.guest_ip}
                  onChange={(e) => {
                    setNetDraft((prev) => ({ ...prev, guest_ip: e.target.value }));
                    setNetDirty(true);
                  }}
                  placeholder="10.0.2.15"
                />
                <button
                  type="button"
                  className="btn"
                  disabled={busy !== null}
                  onClick={() => void handleAutoAssignIp()}
                >
                  {t('settings.netAutoIpBtn')}
                </button>
              </div>
              <div className="net-derived-meta font-mono-code">
                {netDraft.mode === 'custom_lan'
                  ? t('settings.netDerivedLan')
                  : netDerived
                  ? t('settings.netDerivedSlirp', { gw: netDerived.gateway, dns: netDerived.dns })
                  : ''}
              </div>
            </div>
          </div>

          {netDraft.mode === 'custom_lan' && (
            <div className="divider-list">
              <div className="divider-row" style={{ flexDirection: 'column', alignItems: 'stretch', gap: 6 }}>
                <label className="field-label" htmlFor="set-adv-net-segment" style={{ marginBottom: 0 }}>
                  {t('settings.netLanSegmentLabel')}
                </label>
                <input
                  id="set-adv-net-segment"
                  type="text"
                  className="field-input font-mono-code"
                  value={netDraft.lan_segment}
                  onChange={(e) => {
                    setNetDraft((prev) => ({ ...prev, lan_segment: e.target.value }));
                    setNetDirty(true);
                  }}
                  placeholder={t('settings.netLanSegmentPlaceholder')}
                />
              </div>
              <div className="divider-row">
                <span style={{ fontSize: 13 }}>{t('settings.netAllowInternetLabel')}</span>
                <button
                  type="button"
                  role="switch"
                  aria-checked={netDraft.allow_internet}
                  aria-label={t('settings.netAllowInternetLabel')}
                  className={`switch-btn${netDraft.allow_internet ? ' on' : ''}`}
                  onClick={() => {
                    setNetDraft((prev) => ({ ...prev, allow_internet: !prev.allow_internet }));
                    setNetDirty(true);
                  }}
                />
              </div>
            </div>
          )}

          {netValidationErr && (
            <div className="notice-banner warn" role="alert">
              {formatNetError()}
            </div>
          )}

          {instances.length > 0 && (
            <div>
              <div className="field-label" style={{ marginBottom: 6 }}>
                {t('settings.netTableTitle')}
              </div>
              <div className="net-table-wrap">
                <div className="table-scroll">
                  <table className="clean-table">
                    <thead>
                      <tr>
                        <th>{t('settings.netColVm')}</th>
                        <th>{t('settings.netColMode')}</th>
                        <th>{t('settings.netColIp')}</th>
                        <th>{t('settings.netColState')}</th>
                        <th>{t('settings.netColAction')}</th>
                      </tr>
                    </thead>
                    <tbody>
                      {instances.map((inst) => {
                        const eff = getEffectiveNetwork(inst);
                        const st =
                          instanceStates[inst.id] ??
                          (inst.id === activeInstanceId ? runtime.state : 'Stopped');
                        const isInstRunning = st === 'Running';
                        const isInstBusy = st === 'Starting' || st === 'Stopping';
                        const modeTag =
                          eff.mode === 'sandbox'
                            ? t('settings.netModeSandboxShort')
                            : eff.mode === 'custom_lan'
                            ? `${t('settings.netModeLanShort')} · ${eff.lan_segment}`
                            : t('settings.netModeNatShort');
                        return (
                          <tr key={inst.id}>
                            <td>
                              <button
                                type="button"
                                className="link-btn"
                                onClick={() => selectNetTarget(inst.id)}
                              >
                                {inst.name}
                              </button>
                            </td>
                            <td>
                              <span
                                className={`tag-subtle${eff.mode === 'sandbox' ? ' tag-warn' : ''}`}
                              >
                                {modeTag}
                              </span>
                              {eff.mode === 'custom_lan' && (
                                <span className="tag-subtle" style={{ marginLeft: 6 }}>
                                  {eff.allow_internet
                                    ? t('settings.netAllowInternetBadge')
                                    : t('settings.netIsolatedBadge')}
                                </span>
                              )}
                            </td>
                            <td className="font-mono-code" style={{ fontSize: 12 }}>
                              {eff.guest_ip} ({eff.subnet_cidr})
                            </td>
                            <td>
                              <span
                                className={`tag-subtle${
                                  isInstRunning ? ' tag-ok' : isInstBusy ? ' tag-warn' : ''
                                }`}
                              >
                                {t(`status.${st}`)}
                              </span>
                            </td>
                            <td>
                              <button
                                type="button"
                                className="btn btn-sm"
                                disabled={busy !== null || isInstBusy}
                                onClick={() => void handleToggleInstancePower(inst.id, isInstRunning)}
                              >
                                {isInstRunning ? <Square size={12} /> : <Play size={12} />}
                                <span>
                                  {isInstRunning
                                    ? t('settings.netStopBtn')
                                    : t('settings.netStartBtn')}
                                </span>
                              </button>
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              </div>
            </div>
          )}
        </div>
      </section>

      {/* Package Mirror (keep USTC / TUNA / Aliyun copy) & Proxy */}
      <section className="card">
        <div className="row-between" style={{ marginBottom: 12 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <Globe size={16} style={{ color: 'var(--accent-blue)' }} />
            <h2 className="section-label" style={{ margin: 0 }}>{t('settings.sectionNetwork')}</h2>
          </div>
        </div>

        <div className="divider-list">
          <div className="divider-row">
            <div>
              <div style={{ fontSize: 13, fontWeight: 500 }}>{t('settings.currentMirror')}</div>
              <div className="font-mono-code" style={{ fontSize: 12, color: 'var(--text-secondary)' }}>
                {config.apt_mirror}
              </div>
              <div style={{ fontSize: 12, color: 'var(--text-muted)', marginTop: 2 }}>
                {t('settings.mirrorNote')}
              </div>
            </div>
            <button
              type="button"
              className="btn btn-sm"
              disabled={busy !== null || !vmRunning}
              onClick={handleSwitchMirror}
            >
              <RefreshCw size={13} />
              <span>{t('settings.switchMirror')}</span>
            </button>
          </div>

          <div className="divider-row" style={{ flexDirection: 'column', alignItems: 'stretch', gap: 8 }}>
            <label className="field-label" htmlFor="set-proxy-port" style={{ marginBottom: 0 }}>
              {t('settings.proxyPort')}
            </label>
            <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap', alignItems: 'center' }}>
              <input
                id="set-proxy-port"
                type="number"
                min={0}
                max={65535}
                className="field-input font-mono-code"
                style={{ flex: 1, minWidth: 200 }}
                value={proxyPort}
                onChange={(e) => setProxyPort(e.target.value)}
                placeholder={t('settings.proxyPlaceholder')}
              />
              <button
                type="button"
                className="btn"
                disabled={busy !== null}
                onClick={() => void handleDetectProxy()}
              >
                <span>{t('settings.detectProxyBtn')}</span>
              </button>
              <button
                type="button"
                className="btn"
                disabled={busy !== null}
                onClick={handleSyncProxy}
              >
                {t('settings.applyProxy')}
              </button>
            </div>
          </div>

          <div className="divider-row">
            <span style={{ fontSize: 13 }}>{t('settings.downloadUseProxyLabel')}</span>
            <button
              type="button"
              role="switch"
              aria-checked={downloadUseProxy}
              aria-label={t('settings.downloadUseProxyLabel')}
              className={`switch-btn${downloadUseProxy ? ' on' : ''}`}
              disabled={busy !== null}
              onClick={() => void handleToggleDownloadUseProxy()}
            />
          </div>
        </div>
      </section>

      {/* Software Updates (GitHub Releases + optional signed tauri-plugin-updater) */}
      <section className="card">
        <div className="row-between" style={{ marginBottom: 12 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <ArrowUpCircle size={16} style={{ color: 'var(--accent-blue)' }} />
            <h2 className="section-label" style={{ margin: 0 }}>{t('settings.sectionUpdates')}</h2>
          </div>
          <div className="btn-group">
            <span className="tag-subtle font-mono-code">{t('app.version')}</span>
            <button
              type="button"
              className="btn btn-sm"
              disabled={busy !== null || updater.checking || updater.installing}
              onClick={() => void handleCheckUpdate()}
            >
              <RefreshCw size={13} />
              <span>
                {updater.checking ? t('settings.checkingUpdate') : t('settings.checkUpdateBtn')}
              </span>
            </button>
          </div>
        </div>

        <div className="divider-row">
          <div>
            <div style={{ fontSize: 13 }}>{t('settings.autoCheckUpdatesLabel')}</div>
            <div className="text-muted" style={{ fontSize: 12 }}>
              {t('settings.autoCheckUpdatesDesc')}
            </div>
          </div>
          <button
            type="button"
            role="switch"
            aria-checked={autoCheckUpdates}
            aria-label={t('settings.autoCheckUpdatesLabel')}
            className={`switch-btn${autoCheckUpdates ? ' on' : ''}`}
            disabled={busy !== null || updater.installing}
            onClick={() => void handleToggleAutoCheckUpdates()}
          />
        </div>

        <div className="divider-row">
          <div>
            <div style={{ fontSize: 13 }}>{t('settings.includePrereleasesLabel')}</div>
            <div className="text-muted" style={{ fontSize: 12 }}>
              {t('settings.includePrereleasesDesc')}
            </div>
          </div>
          <button
            type="button"
            role="switch"
            aria-checked={includePrereleases}
            aria-label={t('settings.includePrereleasesLabel')}
            className={`switch-btn${includePrereleases ? ' on' : ''}`}
            disabled={busy !== null || updater.installing}
            onClick={() => void handleToggleIncludePrereleases()}
          />
        </div>

        {skippedVersion && (
          <div className="divider-row">
            <span className="text-muted" style={{ fontSize: 12.5 }}>
              {t('settings.skippedVersionNotice', { version: skippedVersion })}
            </span>
            <button
              type="button"
              className="btn btn-sm"
              disabled={busy !== null}
              onClick={() => void updater.clearSkippedVersion()}
            >
              {t('settings.clearSkippedBtn')}
            </button>
          </div>
        )}

        <div className="update-meta-row" style={{ marginTop: 12 }}>
          {!updateResult && (
            <span style={{ fontSize: 12.5, color: 'var(--text-secondary)' }}>
              {t('settings.updatesHint')}
            </span>
          )}

          {updateResult?.status === 'up_to_date' && (
            <span className="tag tag-ok">
              {t('settings.updateUpToDate', { version: updateResult.current_version })}
            </span>
          )}

          {updateResult?.status === 'not_configured' && (
            <div className="row-between" style={{ width: '100%' }}>
              <span style={{ fontSize: 12.5, color: 'var(--text-secondary)' }}>
                {t('settings.updateNotConfigured')}
              </span>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => void ipc.openReleasesPage()}
              >
                <ExternalLink size={12} />
                <span>{t('settings.openReleasesBtn')}</span>
              </button>
            </div>
          )}

          {(updateResult?.status === 'error' || updateError) && (
            <span style={{ fontSize: 12.5, color: 'var(--status-err-text)' }}>
              {updateError || updateResult?.error || 'Update check failed'}
            </span>
          )}

          {updateResult?.status === 'available' && (
            <div style={{ width: '100%' }}>
              <div className="row-between">
                <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
                  <span style={{ fontWeight: 600, fontSize: 13 }}>
                    {t('settings.updateAvailable', { version: updateResult.latest_version ?? '' })}
                  </span>
                  {updateResult.prerelease && (
                    <span className="tag tag-warn">{t('settings.updatePrereleaseBadge')}</span>
                  )}
                  {updateResult.pub_date && (
                    <span className="tag-subtle font-mono-code">
                      {updateResult.pub_date.slice(0, 10)}
                    </span>
                  )}
                  {updateResult.asset_size != null && updateResult.asset_size > 0 && (
                    <span className="tag-subtle font-mono-code">
                      {formatBytes(updateResult.asset_size)}
                    </span>
                  )}
                  <span className="tag-subtle">
                    {updateResult.install_strategy === 'signed_tauri'
                      ? t('settings.updateVerifySigned')
                      : updateResult.can_install !== false
                      ? t('settings.updateVerifySha256')
                      : t('settings.updateManualOnly')}
                  </span>
                </div>
                <div className="btn-group">
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => void ipc.openReleasesPage(updateResult.release_url ?? undefined)}
                  >
                    <ExternalLink size={12} />
                    <span>{t('settings.openReleasesBtn')}</span>
                  </button>
                  {updateResult.can_install !== false && (
                    <button
                      type="button"
                      className="btn btn-primary btn-sm"
                      disabled={busy !== null || updater.installing}
                      onClick={() => void handleInstallUpdate()}
                    >
                      <Download size={13} />
                      <span>{t('settings.updateInstallBtn')}</span>
                    </button>
                  )}
                </div>
              </div>
              {updateResult.notes && (
                <div className="update-notes">{updateResult.notes}</div>
              )}
              {updateProgress && (
                <div style={{ marginTop: 10 }}>
                  <div
                    style={{
                      display: 'flex',
                      justifyContent: 'space-between',
                      fontSize: 12,
                      marginBottom: 6,
                      color: 'var(--text-secondary)',
                    }}
                  >
                    <span>
                      {updateProgress.phase === 'verifying'
                        ? t('settings.updateVerifying')
                        : updateProgress.phase === 'stopping_vms'
                        ? t('settings.updateStoppingVms')
                        : updateProgress.phase === 'installing'
                        ? t('settings.updateInstalling')
                        : updateProgress.phase === 'done'
                        ? t('settings.updateRestarting')
                        : t('settings.updateDownloading')}
                    </span>
                    {updateProgress.phase === 'downloading' &&
                      updateProgress.total_bytes != null &&
                      updateProgress.total_bytes > 0 && (
                        <span className="font-mono-code">
                          {formatBytes(updateProgress.downloaded_bytes)} /{' '}
                          {formatBytes(updateProgress.total_bytes)}
                        </span>
                      )}
                  </div>
                  <div className="hairline-track thick stacked">
                    <div
                      className="hairline-layer"
                      style={{
                        transform: `scaleX(${
                          updateProgress.phase === 'done' ||
                          updateProgress.phase === 'installing' ||
                          updateProgress.phase === 'stopping_vms' ||
                          updateProgress.phase === 'verifying'
                            ? '1.0000'
                            : updateProgress.total_bytes && updateProgress.total_bytes > 0
                            ? Math.min(
                                1,
                                updateProgress.downloaded_bytes / updateProgress.total_bytes
                              ).toFixed(4)
                            : '0.2500'
                        })`,
                        background: 'var(--accent-primary)',
                      }}
                    />
                  </div>
                </div>
              )}
            </div>
          )}
        </div>
      </section>

      {/* Instance list & Diagnostics / Danger */}
      <section className="card">
        <div className="row-between" style={{ marginBottom: 12 }}>
          <h2 className="section-label" style={{ margin: 0 }}>{t('settings.sectionDanger')}</h2>
          <div className="btn-group">
            <button
              type="button"
              className="btn btn-sm"
              disabled={busy !== null}
              onClick={() => {
                if (serialLogOpen) {
                  setSerialLogOpen(false);
                } else {
                  void handleLoadSerialLog();
                }
              }}
            >
              <Terminal size={13} />
              <span>
                {serialLogOpen ? t('settings.hideSerialLog') : t('settings.viewSerialLog')}
              </span>
            </button>
            <button
              type="button"
              className="btn btn-sm"
              disabled={busy !== null}
              onClick={handleExportDiag}
            >
              <Download size={13} />
              <span>{t('settings.exportDiag')}</span>
            </button>
            <button
              type="button"
              className="btn btn-danger-outline btn-sm"
              disabled={busy !== null}
              onClick={() => setFactoryConfirmOpen(true)}
            >
              <RotateCcw size={13} />
              <span>{t('settings.factoryReset')}</span>
            </button>
          </div>
        </div>

        {serialLogOpen && (
          <div style={{ marginBottom: 14 }}>
            <ProvisionLogPanel
              title={t('logs.serialTitle')}
              entries={serialLogEntries}
              showFilters={false}
              onReload={handleLoadSerialLog}
              reloading={busy === 'serial'}
            />
          </div>
        )}

        {instances.length > 0 && (
          <div className="divider-list">
            {instances.map((inst) => {
              const isActive = inst.id === config.active_instance_id;
              return (
                <div key={inst.id} className="divider-row">
                  <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
                    <span style={{ fontWeight: 600, fontSize: 13 }}>{inst.name}</span>
                    <span className="tag-subtle">{t(`distro.${inst.distro}`, { defaultValue: inst.distro })}</span>
                    {isActive && <span className="tag-subtle tag-ok">{t('instance.activeTag')}</span>}
                  </div>
                  <div className="btn-group">
                    {!isActive && (
                      <button
                        type="button"
                        className="btn btn-sm"
                        disabled={switchingLocked || busy !== null}
                        onClick={() => {
                          setBusy('switch');
                          void ipc
                            .switchInstance(inst.id)
                            .then(() => onRefresh())
                            .catch((e) => setErrorMsg(String(e)))
                            .finally(() => setBusy(null));
                        }}
                      >
                        {t('instance.switchTitle')}
                      </button>
                    )}
                    <button
                      type="button"
                      className="btn btn-danger-outline btn-sm"
                      disabled={
                        instances.length <= 1 ||
                        (instanceStates[inst.id] === 'Running' ||
                          instanceStates[inst.id] === 'Starting' ||
                          (isActive && vmBusy)) ||
                        busy !== null
                      }
                      onClick={() => setDeleteTarget(inst)}
                      aria-label={`${t('instance.deleteBtn')} ${inst.name}`}
                    >
                      <Trash2 size={13} />
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </section>

      <ConfirmDialog
        open={factoryConfirmOpen}
        title={t('settings.factoryConfirmTitle')}
        description={t('settings.factoryConfirmDesc')}
        confirmLabel={t('dialog.confirm')}
        cancelLabel={t('dialog.cancel')}
        tone="danger"
        busy={busy === 'factory'}
        onCancel={() => setFactoryConfirmOpen(false)}
        onConfirm={() => {
          setFactoryConfirmOpen(false);
          setBusy('factory');
          void toast
            .track(
              t('toast.factoryResetting'),
              () => ipc.factoryReset(),
              { success: t('toast.factoryResetDone') }
            )
            .then(() => onRefresh())
            .catch((e) => setErrorMsg(e instanceof Error ? e.message : String(e)))
            .finally(() => setBusy(null));
        }}
      />

      <ConfirmDialog
        open={deleteTarget !== null}
        title={t('instance.deleteBtn')}
        description={t('instance.deleteConfirm')}
        confirmLabel={t('dialog.confirm')}
        cancelLabel={t('dialog.cancel')}
        tone="danger"
        busy={busy === 'delete'}
        onCancel={() => setDeleteTarget(null)}
        onConfirm={() => void handleConfirmDeleteInstance()}
      />
    </div>
  );
});

SettingsPage.displayName = 'SettingsPage';
