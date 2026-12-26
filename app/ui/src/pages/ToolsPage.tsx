import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  Download,
  Package,
  RefreshCw,
  Rocket,
  SlidersHorizontal,
} from 'lucide-react';
import type {
  AppSnapshot,
  DistroId,
  PackageCatalogResponse,
  PackageInstallResponse,
} from '../lib/types';
import { ipc } from '../lib/ipc';
import { useToast } from '../hooks/useToast';
import { PackagePickerModal } from '../components/PackagePickerModal';
import type { PageId } from '../components/Sidebar';

interface ToolsPageProps {
  snapshot: AppSnapshot;
  onRefresh: () => Promise<void>;
  onNavigate: (page: PageId) => void;
}

export const ToolsPage: React.FC<ToolsPageProps> = React.memo(({ snapshot, onRefresh, onNavigate }) => {
  const { t } = useTranslation();
  const toast = useToast();
  const running = snapshot.runtime.state === 'Running';
  const activeInstanceId =
    snapshot.config.active_instance_id ?? snapshot.runtime.instance_id ?? 'default';

  const [catalog, setCatalog] = useState<PackageCatalogResponse | null>(null);
  const [selected, setSelected] = useState<string[]>([]);
  const [customPackages, setCustomPackages] = useState<string[]>([]);
  const [pkgModalOpen, setPkgModalOpen] = useState(false);

  const [loading, setLoading] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [probingMirror, setProbingMirror] = useState(false);
  const [mirrorNotice, setMirrorNotice] = useState<string | null>(null);
  const [installResult, setInstallResult] = useState<PackageInstallResponse | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const reqSeqRef = useRef(0);

  const loadCatalog = useCallback(async () => {
    if (!running) return;
    const reqId = ++reqSeqRef.current;
    setLoading(true);
    setErrorMsg(null);
    try {
      const cat = await ipc.getPackageCatalog();
      if (reqId !== reqSeqRef.current) return;
      setCatalog(cat);
      setSelected((prev) => prev.filter((id) => cat.toolkits.some((k) => k.id === id)));
    } catch (e) {
      if (reqId !== reqSeqRef.current) return;
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      if (reqId === reqSeqRef.current) {
        setLoading(false);
      }
    }
  }, [running]);

  useEffect(() => {
    reqSeqRef.current++;
    setCatalog(null);
    setSelected([]);
    setCustomPackages([]);
    setPkgModalOpen(false);
    setInstallResult(null);
    setMirrorNotice(null);
    setErrorMsg(null);
    if (running) {
      void loadCatalog();
    }
  }, [activeInstanceId, running, loadCatalog]);

  const toggleSelect = (id: string) => {
    setSelected((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
  };

  const handleRepoSearch = useCallback(async (query: string) => {
    const resp = await ipc.searchPackages(query, 25);
    return resp.results;
  }, []);

  const installedPackages = useMemo(() => {
    const set = new Set<string>();
    if (!catalog) return set;
    for (const kit of catalog.toolkits) {
      for (const pkg of kit.packages) {
        if (!kit.missing_packages.includes(pkg)) {
          set.add(pkg);
        }
      }
    }
    return set;
  }, [catalog]);

  const activeDistro = (catalog?.distro ?? snapshot.runtime.distro ?? 'debian13') as DistroId;

  const handleInstall = async () => {
    if (probingMirror || installing) return;
    if (selected.length === 0 && customPackages.length === 0) {
      setErrorMsg(t('tools.selectPrompt'));
      return;
    }
    setInstalling(true);
    setErrorMsg(null);
    setInstallResult(null);
    try {
      const res = await toast.track(
        t('toast.installingPkgs'),
        () =>
          customPackages.length > 0
            ? ipc.installPackages(selected, customPackages)
            : ipc.installPackages(selected),
        {
          success: (r) =>
            r.exit_code === 0
              ? t('toast.pkgsInstalled')
              : t('toast.pkgsInstallFailed', { code: r.exit_code }),
        }
      );
      setInstallResult(res);
      if (res.exit_code === 0) {
        setSelected([]);
        setCustomPackages([]);
      }
      await loadCatalog();
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setInstalling(false);
    }
  };

  const handleProbeMirror = async () => {
    if (probingMirror || installing) return;
    setProbingMirror(true);
    setErrorMsg(null);
    setMirrorNotice(null);
    try {
      const res = await toast.track(
        t('toast.mirrorProbing'),
        () => ipc.switchAptMirror(),
        { success: (r) => `${r.mirror} (${r.latency_ms} ms)` }
      );
      setMirrorNotice(`${res.mirror} (${res.latency_ms} ms)`);
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setProbingMirror(false);
    }
  };

  if (!running) {
    return (
      <div className="section-gap">
        <div className="page-header">
          <h1 className="page-title">{t('tools.title')}</h1>
        </div>
        <div className="card" style={{ padding: 24 }}>
          <div style={{ fontSize: 13, color: 'var(--text-secondary)', marginBottom: 12 }}>
            {t('tools.notRunning')}
          </div>
          <button type="button" className="btn btn-primary btn-sm" onClick={() => onNavigate('overview')}>
            <Rocket size={14} />
            <span>{t('terminal.goOverview')}</span>
          </button>
        </div>
      </div>
    );
  }

  const totalSelectedCount = selected.length + customPackages.length;

  return (
    <div className="section-gap">
      <div className="page-header">
        <h1 className="page-title">{t('tools.title')}</h1>
        <div className="btn-group">
          <button
            type="button"
            className="btn btn-sm"
            onClick={handleProbeMirror}
            disabled={probingMirror || installing}
          >
            <RefreshCw size={13} />
            <span>{t('tools.probeMirror')}</span>
          </button>
          <button
            type="button"
            className="btn btn-sm"
            onClick={loadCatalog}
            disabled={loading || installing || probingMirror}
          >
            <RefreshCw size={13} />
            <span>{t('tools.refresh')}</span>
          </button>
        </div>
      </div>

      {errorMsg && (
        <div className="notice-banner error" role="alert">
          {errorMsg}
        </div>
      )}

      {mirrorNotice && (
        <div className="notice-banner ok" role="status">
          <span className="font-mono-code">{mirrorNotice}</span>
        </div>
      )}

      <section className="card">
        <div className="row-between" style={{ marginBottom: 12 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
            <Package size={16} style={{ color: 'var(--accent-blue)' }} />
            <span>
              {t('tools.distroLabel')}:{' '}
              <strong>
                {catalog
                  ? t(`distro.${catalog.distro}`, { defaultValue: catalog.distro })
                  : t(`distro.${snapshot.runtime.distro ?? 'debian13'}`, {
                      defaultValue: snapshot.runtime.distro ?? 'debian13',
                    })}
              </strong>
            </span>
            {catalog && (
              <span className="tag-subtle font-mono-code">
                {t('tools.pkgMgrLabel')}: {catalog.pkg_manager}
              </span>
            )}
          </div>

          <div className="btn-group">
            <button
              type="button"
              className={`btn btn-sm ${customPackages.length > 0 ? 'btn-primary' : ''}`}
              onClick={() => setPkgModalOpen(true)}
            >
              <SlidersHorizontal size={13} />
              <span>
                {customPackages.length > 0
                  ? `${t('tools.advancedBtn')} (${customPackages.length})`
                  : t('tools.advancedBtn')}
              </span>
            </button>
            <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={installing || probingMirror || totalSelectedCount === 0}
              onClick={handleInstall}
            >
              <Download size={14} />
              <span>{installing ? t('tools.installing') : t('tools.installSelected')}</span>
            </button>
          </div>
        </div>

        <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginBottom: 12 }}>
          {t('tools.mirrorNote')}
        </div>

        <div className="toolkit-grid">
          {(catalog?.toolkits ?? []).map((kit) => {
            const checked = selected.includes(kit.id);
            return (
              <label key={kit.id} className={`choice-card check-row${checked ? ' selected' : ''}`}>
                <input
                  type="checkbox"
                  checked={checked}
                  onChange={() => toggleSelect(kit.id)}
                />
                <div style={{ flex: 1, minWidth: 0 }}>
                  <div className="row-between" style={{ gap: 6 }}>
                    <span style={{ fontWeight: 600, fontSize: 13 }}>
                      {t(`toolkit.${kit.id}`, { defaultValue: kit.name })}
                    </span>
                    <span className={`tag-subtle ${kit.installed ? 'tag-ok' : 'tag-warn'}`}>
                      {kit.installed
                        ? t('tools.installed')
                        : kit.missing_packages.length > 0
                        ? t('tools.missingCount', { count: kit.missing_packages.length })
                        : t('tools.notInstalled')}
                    </span>
                  </div>
                  <div className="font-mono-code" style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 4 }}>
                    {kit.packages.join(', ')}
                  </div>
                </div>
              </label>
            );
          })}
        </div>

        {customPackages.length > 0 && (
          <div className="queued-pkg-strip">
            <div style={{ fontSize: 12, color: 'var(--text-secondary)', minWidth: 0 }}>
              {t('tools.queuedTitle', { count: customPackages.length })}
              {' · '}
              <span className="font-mono-code" style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                {customPackages.slice(0, 6).join(', ')}
                {customPackages.length > 6 ? ` +${customPackages.length - 6}` : ''}
              </span>
            </div>
            <div className="btn-group">
              <button
                type="button"
                className="btn btn-sm btn-ghost"
                onClick={() => setCustomPackages([])}
              >
                {t('pkgPicker.clearBtn')}
              </button>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => setPkgModalOpen(true)}
              >
                {t('preset.editBtn')}
              </button>
            </div>
          </div>
        )}

        <PackagePickerModal
          open={pkgModalOpen}
          distro={activeDistro}
          selectedPackages={customPackages}
          onChangePackages={setCustomPackages}
          installedPackages={installedPackages}
          onRepoSearch={handleRepoSearch}
          onClose={() => setPkgModalOpen(false)}
        />
      </section>

      {installResult && (
        <section className="card">
          <div className="row-between" style={{ marginBottom: 10 }}>
            <h2 className="section-label" style={{ margin: 0 }}>{t('tools.logTitle')}</h2>
            <span className={`tag-subtle ${installResult.exit_code === 0 ? 'tag-ok' : 'tag-err'}`}>
              {t('tools.installDone', { code: installResult.exit_code })}
            </span>
          </div>
          <pre className="cheat-code" style={{ maxHeight: 260, overflow: 'auto' }}>
            {installResult.log || '(empty output)'}
          </pre>
        </section>
      )}
    </div>
  );
});

ToolsPage.displayName = 'ToolsPage';
