import React, { Suspense, useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { setAppLanguage } from './i18n';
import { useTheme } from './hooks/useTheme';
import { useTelemetryHistory } from './hooks/useTelemetryHistory';
import { useVmSnapshot } from './hooks/useVmSnapshot';
import { useDeployQueue } from './hooks/useDeployQueue';
import { useAppUpdater } from './hooks/useAppUpdater';
import { ToastProvider, useToast } from './hooks/useToast';
import { ipc } from './lib/ipc';
import type { AppSnapshot, VmInstance, VmState } from './lib/types';
import type { PageId } from './components/Sidebar';
import { MobileBottomNav, MobileTopbar, Sidebar } from './components/Sidebar';
import { ToastViewport } from './components/ToastViewport';
import { UpdateDialog } from './components/UpdateDialog';
import { OverviewPage } from './pages/OverviewPage';

const TerminalPage = React.lazy(() =>
  import('./pages/TerminalPage').then((m) => ({ default: m.TerminalPage }))
);
const DesktopPage = React.lazy(() =>
  import('./pages/DesktopPage').then((m) => ({ default: m.DesktopPage }))
);
const WizardPage = React.lazy(() =>
  import('./pages/WizardPage').then((m) => ({ default: m.WizardPage }))
);
const ToolsPage = React.lazy(() =>
  import('./pages/ToolsPage').then((m) => ({ default: m.ToolsPage }))
);
const PortsPage = React.lazy(() =>
  import('./pages/PortsPage').then((m) => ({ default: m.PortsPage }))
);
const FilesPage = React.lazy(() =>
  import('./pages/FilesPage').then((m) => ({ default: m.FilesPage }))
);
const SettingsPage = React.lazy(() =>
  import('./pages/SettingsPage').then((m) => ({ default: m.SettingsPage }))
);

const EMPTY_INSTANCES: VmInstance[] = [];

export function computePollIntervalMs(state: VmState | undefined, page: PageId): number {
  if (
    state === 'Starting' ||
    state === 'Stopping' ||
    state === 'Downloading' ||
    state === 'Resetting'
  ) {
    return 1500;
  }
  if (state === 'Running') {
    return page === 'overview' || page === 'ports' ? 2000 : 5000;
  }
  return 8000;
}

export function App({ initialPage }: { initialPage?: PageId } = {}) {
  return (
    <ToastProvider>
      <AppInner initialPage={initialPage} />
      <ToastViewport />
    </ToastProvider>
  );
}

function AppInner({ initialPage }: { initialPage?: PageId } = {}) {
  const { t, i18n } = useTranslation();
  const toast = useToast();
  const { theme, toggleTheme } = useTheme();
  const [page, setPage] = useState<PageId>(initialPage ?? 'overview');
  const pageRef = useRef<PageId>(page);
  pageRef.current = page;

  const pollIntervalResolver = useCallback(
    (snap: AppSnapshot | null) => computePollIntervalMs(snap?.runtime.state, pageRef.current),
    []
  );
  const { snapshot, error, refresh } = useVmSnapshot(pollIntervalResolver);

  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const [mobileOpen, setMobileOpen] = useState(false);
  const [switchError, setSwitchError] = useState<string | null>(null);
  const [visitedTerminal, setVisitedTerminal] = useState(() => initialPage === 'terminal');
  const [visitedDesktop, setVisitedDesktop] = useState(() => initialPage === 'desktop');
  const didAutoRouteRef = useRef(Boolean(initialPage));
  const prevPageRef = useRef<PageId>(page);

  useEffect(() => {
    if (page === 'terminal') setVisitedTerminal(true);
    if (page === 'desktop') setVisitedDesktop(true);
  }, [page]);

  useEffect(() => {
    if (!didAutoRouteRef.current && snapshot) {
      didAutoRouteRef.current = true;
      if (snapshot.runtime.state === 'Uninitialized') {
        setPage('wizard');
      }
    }
  }, [snapshot]);

  useEffect(() => {
    if (typeof window !== 'undefined' && typeof window.scrollTo === 'function') {
      window.scrollTo({ top: 0 });
    }
    const prevPage = prevPageRef.current;
    prevPageRef.current = page;
    if (prevPage !== page && (page === 'overview' || page === 'ports')) {
      void refresh();
    }
  }, [page, refresh]);

  const running = snapshot?.runtime.state === 'Running';
  const telemetrySamples = useTelemetryHistory(snapshot?.health ?? null, Boolean(running));
  const deployQueue = useDeployQueue(refresh);
  const updater = useAppUpdater(snapshot, page, refresh);
  const hasRunningVms = Boolean(
    running ||
      (snapshot?.instance_states &&
        Object.values(snapshot.instance_states).some(
          (st) => st === 'Running' || st === 'Starting' || st === 'Stopping'
        ))
  );

  const lang: 'zh-CN' | 'en-US' = i18n.language === 'en-US' ? 'en-US' : 'zh-CN';

  const handleToggleLang = useCallback(() => {
    setAppLanguage(lang === 'zh-CN' ? 'en-US' : 'zh-CN');
  }, [lang]);

  const handleNewInstance = useCallback(() => {
    setPage('wizard');
  }, []);

  const handleToggleCollapse = useCallback(() => {
    setSidebarCollapsed((c) => !c);
  }, []);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (!(e.ctrlKey || e.metaKey) || e.key.toLowerCase() !== 'b') return;
      const target = e.target;
      if (
        target instanceof HTMLElement &&
        (target.tagName === 'INPUT' ||
          target.tagName === 'TEXTAREA' ||
          target.tagName === 'SELECT' ||
          target.isContentEditable ||
          Boolean(target.closest('.xterm')))
      ) {
        return;
      }
      e.preventDefault();
      handleToggleCollapse();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [handleToggleCollapse]);

  const handleOpenMenu = useCallback(() => {
    setMobileOpen(true);
  }, []);

  const handleCloseMobile = useCallback(() => {
    setMobileOpen(false);
  }, []);

  const handleWizardComplete = useCallback(() => {
    setPage('overview');
  }, []);

  const handleSwitchInstance = useCallback(
    async (id: string) => {
      setSwitchError(null);
      const targetName =
        snapshot?.config.instances?.find((inst) => inst.id === id)?.name ?? id;
      try {
        await toast.track(
          t('toast.vmSwitching'),
          async () => {
            await ipc.switchInstance(id);
          },
          {
            success: t('toast.vmSwitched', { name: targetName }),
          }
        );
      } catch (e) {
        setSwitchError(e instanceof Error ? e.message : String(e));
      } finally {
        await refresh();
      }
    },
    [refresh, snapshot?.config.instances, t, toast]
  );

  const vmState = snapshot?.runtime.state ?? 'Uninitialized';
  const instances = snapshot?.config.instances ?? EMPTY_INSTANCES;
  const instanceStates = snapshot?.instance_states;
  const activeInstanceId = snapshot?.config.active_instance_id ?? instances[0]?.id ?? 'default';
  const accel = snapshot?.runtime.accel;
  const widePage = page === 'terminal' || page === 'desktop';
  const activeBannerError = switchError || error;
  const suspenseFallback = (
    <div className="page-fallback" aria-busy="true">
      {t('wizard.phaseInitializing')}
    </div>
  );

  return (
    <div className="app-shell">
      <Sidebar
        page={page}
        onSelect={setPage}
        vmState={vmState}
        instances={instances}
        instanceStates={instanceStates}
        activeInstanceId={activeInstanceId}
        accel={accel}
        deployActiveCount={deployQueue.activeCount}
        hasUpdateAvailable={updater.hasAvailableUpdate}
        onSwitchInstance={handleSwitchInstance}
        onNewInstance={handleNewInstance}
        collapsed={sidebarCollapsed}
        onToggleCollapse={handleToggleCollapse}
        mobileOpen={mobileOpen}
        onCloseMobile={handleCloseMobile}
        theme={theme}
        onToggleTheme={toggleTheme}
        lang={lang}
        onToggleLang={handleToggleLang}
      />

      <div className="content-column">
        <MobileTopbar
          page={page}
          vmState={vmState}
          onOpenMenu={handleOpenMenu}
          onSelect={setPage}
        />

        <main className={`main-container${widePage ? ' wide' : ''}`}>
          {activeBannerError && (
            <div className="notice-banner error" role="alert" style={{ marginBottom: 16 }}>
              {activeBannerError}
            </div>
          )}

          {!snapshot ? (
            <div className="card" style={{ padding: 24 }}>
              <div className="text-muted" style={{ fontSize: 13 }}>
                {t('wizard.phaseInitializing')}
              </div>
            </div>
          ) : (
            <Suspense fallback={suspenseFallback}>
              {page === 'overview' && (
                <div key="overview" className="page-view">
                  <OverviewPage
                    snapshot={snapshot}
                    telemetrySamples={telemetrySamples}
                    deployQueue={deployQueue}
                    onSwitchInstance={handleSwitchInstance}
                    onRefresh={refresh}
                    onNavigate={setPage}
                  />
                </div>
              )}

              {page === 'wizard' && (
                <div key="wizard" className="page-view">
                  <WizardPage
                    snapshot={snapshot}
                    deployQueue={deployQueue}
                    onRefresh={refresh}
                    onComplete={handleWizardComplete}
                    onNavigate={setPage}
                  />
                </div>
              )}

              {/* Persistent Terminal & Desktop lazy-load on first visit, then stay mounted across tabs */}
              {(visitedTerminal || page === 'terminal') && (
                <div className={page === 'terminal' ? 'tab-panel-visible' : 'tab-panel-hidden'}>
                  <TerminalPage
                    snapshot={snapshot}
                    visible={page === 'terminal'}
                    onNavigate={setPage}
                  />
                </div>
              )}

              {(visitedDesktop || page === 'desktop') && (
                <div className={page === 'desktop' ? 'tab-panel-visible' : 'tab-panel-hidden'}>
                  <DesktopPage
                    snapshot={snapshot}
                    onRefresh={refresh}
                    onNavigate={setPage}
                  />
                </div>
              )}

              {page === 'tools' && (
                <div key="tools" className="page-view">
                  <ToolsPage
                    snapshot={snapshot}
                    onRefresh={refresh}
                    onNavigate={setPage}
                  />
                </div>
              )}

              {page === 'ports' && (
                <div key="ports" className="page-view">
                  <PortsPage
                    snapshot={snapshot}
                    onRefresh={refresh}
                  />
                </div>
              )}

              {page === 'files' && (
                <div key="files" className="page-view">
                  <FilesPage snapshot={snapshot} />
                </div>
              )}

              {page === 'settings' && (
                <div key="settings" className="page-view">
                  <SettingsPage
                    snapshot={snapshot}
                    updater={updater}
                    onRefresh={refresh}
                    onNavigate={setPage}
                  />
                </div>
              )}
            </Suspense>
          )}
        </main>

        <MobileBottomNav page={page} onSelect={setPage} />
      </div>

      <UpdateDialog
        open={updater.promptOpen}
        result={updater.result}
        installing={updater.installing}
        progress={updater.progress}
        error={updater.error}
        hasRunningVms={hasRunningVms}
        onInstall={() => void updater.installNow()}
        onDismiss={updater.dismissPrompt}
        onSkip={(ver) => void updater.skipVersion(ver)}
      />
    </div>
  );
}

export default App;
