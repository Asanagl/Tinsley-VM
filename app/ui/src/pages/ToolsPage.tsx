import React, { useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  Download,
  Package,
  Plus,
  RefreshCw,
  Rocket,
  Search,
  SlidersHorizontal,
  X,
} from 'lucide-react';
import type {
  AppSnapshot,
  PackageCatalogResponse,
  PackageInstallResponse,
  PackageSearchItem,
} from '../lib/types';
import { ipc, parsePackageInput } from '../lib/ipc';
import { useToast } from '../hooks/useToast';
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
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [pkgQuery, setPkgQuery] = useState('');
  const [searchResults, setSearchResults] = useState<PackageSearchItem[] | null>(null);
  const [searching, setSearching] = useState(false);
  const [pkgError, setPkgError] = useState<string | null>(null);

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
    setSearchResults(null);
    setPkgQuery('');
    setPkgError(null);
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

  const toggleCustomPackage = (pkg: string) => {
    setCustomPackages((prev) =>
      prev.includes(pkg) ? prev.filter((x) => x !== pkg) : [...prev, pkg].slice(0, 64)
    );
  };

  const handleAddDirectPackages = () => {
    const { valid, invalid } = parsePackageInput(pkgQuery);
    if (invalid.length > 0) {
      setPkgError(t('wizard.customPkgInvalid', { names: invalid.join(', ') }));
      return;
    }
    if (valid.length === 0) return;
    setPkgError(null);
    setCustomPackages((prev) => Array.from(new Set([...prev, ...valid])).slice(0, 64));
    setPkgQuery('');
  };

  const handleSearch = async () => {
    const q = pkgQuery.trim();
    if (!q || searching) return;
    setSearching(true);
    setPkgError(null);
    try {
      const resp = await ipc.searchPackages(q, 25);
      setSearchResults(resp.results);
    } catch (e) {
      setPkgError(e instanceof Error ? e.message : String(e));
    } finally {
      setSearching(false);
    }
  };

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
              className={`btn btn-sm ${advancedOpen ? 'btn-primary' : ''}`}
              aria-expanded={advancedOpen}
              onClick={() => setAdvancedOpen((v) => !v)}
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

        {advancedOpen && (
          <div className="advanced-pkg-panel">
            <div className="field-label" style={{ marginBottom: 6 }}>
              {t('tools.searchTitle', { mgr: catalog?.pkg_manager ?? 'apt' })}
            </div>
            <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap', alignItems: 'center' }}>
              <input
                type="text"
                className="field-input font-mono-code"
                style={{ flex: 1, minWidth: 200 }}
                value={pkgQuery}
                onChange={(e) => {
                  setPkgQuery(e.target.value);
                  setPkgError(null);
                }}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault();
                    void handleSearch();
                  }
                }}
                placeholder={t('tools.searchPlaceholder')}
                aria-label={t('tools.searchPlaceholder')}
              />
              <button
                type="button"
                className="btn btn-sm"
                disabled={searching || !pkgQuery.trim()}
                onClick={() => void handleSearch()}
              >
                <Search size={13} />
                <span>{searching ? t('tools.searching') : t('tools.searchBtn')}</span>
              </button>
              <button
                type="button"
                className="btn btn-sm"
                disabled={!pkgQuery.trim()}
                onClick={handleAddDirectPackages}
              >
                <Plus size={13} />
                <span>{t('tools.addDirectBtn')}</span>
              </button>
            </div>

            {pkgError && (
              <div className="field-error" role="alert" style={{ marginTop: 6 }}>
                {pkgError}
              </div>
            )}

            {searchResults !== null && (
              <div className="pkg-search-list" style={{ marginTop: 10 }}>
                {searchResults.length === 0 ? (
                  <div style={{ padding: 12, fontSize: 12, color: 'var(--text-muted)' }}>
                    {t('tools.searchEmpty')}
                  </div>
                ) : (
                  searchResults.map((item) => {
                    const queued = customPackages.includes(item.name);
                    return (
                      <div key={item.name} className="pkg-search-row">
                        <div style={{ minWidth: 0, flex: 1 }}>
                          <div className="font-mono-code" style={{ fontSize: 12, fontWeight: 600 }}>
                            {item.name}
                          </div>
                          <div style={{ fontSize: 11, color: 'var(--text-secondary)' }}>
                            {item.summary}
                          </div>
                        </div>
                        {item.installed ? (
                          <span className="tag-subtle tag-ok">{t('tools.installed')}</span>
                        ) : (
                          <button
                            type="button"
                            className={`btn btn-xs ${queued ? 'btn-primary' : ''}`}
                            onClick={() => toggleCustomPackage(item.name)}
                          >
                            {queued ? t('tools.selectedTag') : t('tools.selectPkgBtn')}
                          </button>
                        )}
                      </div>
                    );
                  })
                )}
              </div>
            )}

            {catalog && catalog.toolkits.length > 0 && (
              <div style={{ marginTop: 14, paddingTop: 12, borderTop: '1px solid var(--border)' }}>
                <div className="field-label" style={{ marginBottom: 8 }}>
                  {t('tools.singlePickTitle')}
                </div>
                <div className="section-gap" style={{ gap: 10 }}>
                  {catalog.toolkits.map((kit) => (
                    <div key={`adv-${kit.id}`}>
                      <div style={{ fontSize: 12, fontWeight: 600, marginBottom: 5 }}>
                        {t(`toolkit.${kit.id}`, { defaultValue: kit.name })}
                      </div>
                      <div className="pkg-chip-grid">
                        {kit.packages.map((pkg) => {
                          const isInstalled = !kit.missing_packages.includes(pkg);
                          const queued = customPackages.includes(pkg);
                          return (
                            <button
                              key={`${kit.id}-${pkg}`}
                              type="button"
                              disabled={isInstalled}
                              className={`pkg-chip font-mono-code${queued ? ' selected' : ''}`}
                              aria-pressed={queued}
                              onClick={() => toggleCustomPackage(pkg)}
                            >
                              {isInstalled ? `${pkg} ✓` : pkg}
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  ))}
                </div>
              </div>
            )}

            {customPackages.length > 0 && (
              <div style={{ marginTop: 14, paddingTop: 12, borderTop: '1px solid var(--border)' }}>
                <div style={{ fontSize: 11, color: 'var(--text-secondary)', marginBottom: 6 }}>
                  {t('tools.queuedTitle', { count: customPackages.length })}
                </div>
                <div className="pkg-chip-grid">
                  {customPackages.map((pkg) => (
                    <button
                      key={`q-${pkg}`}
                      type="button"
                      className="pkg-chip font-mono-code selected"
                      aria-label={`${t('ports.deleteBtn')} ${pkg}`}
                      onClick={() => toggleCustomPackage(pkg)}
                    >
                      <span>{pkg}</span>
                      <X size={11} />
                    </button>
                  ))}
                </div>
              </div>
            )}
          </div>
        )}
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
