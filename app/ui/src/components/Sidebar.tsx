import React, { useEffect, useMemo } from 'react';
import { useTranslation } from 'react-i18next';
import {
  Activity,
  FolderOpen,
  Globe,
  Languages,
  Monitor,
  Moon,
  PanelLeftClose,
  PanelLeftOpen,
  Plus,
  Rocket,
  Settings,
  Sun,
  Terminal,
  Wrench,
  X,
} from 'lucide-react';
import type { AccelMode, ThemeMode, VmInstance, VmState } from '../lib/types';
import { BrandLogo } from './BrandLogo';

export type PageId =
  | 'overview'
  | 'terminal'
  | 'desktop'
  | 'tools'
  | 'ports'
  | 'files'
  | 'wizard'
  | 'settings';

export const PRIMARY_NAV: { id: PageId; labelKey: string; icon: React.ComponentType<{ size?: number }> }[] = [
  { id: 'overview', labelKey: 'nav.overview', icon: Activity },
  { id: 'terminal', labelKey: 'nav.terminal', icon: Terminal },
  { id: 'desktop', labelKey: 'nav.desktop', icon: Monitor },
  { id: 'tools', labelKey: 'nav.tools', icon: Wrench },
  { id: 'ports', labelKey: 'nav.ports', icon: Globe },
  { id: 'files', labelKey: 'nav.files', icon: FolderOpen },
];

export const SECONDARY_NAV: { id: PageId; labelKey: string; icon: React.ComponentType<{ size?: number }> }[] = [
  { id: 'wizard', labelKey: 'nav.wizard', icon: Rocket },
  { id: 'settings', labelKey: 'nav.settings', icon: Settings },
];

const STATUS_DOT: Record<VmState, string> = {
  Running: 'running',
  Starting: 'busy',
  Stopping: 'busy',
  Downloading: 'busy',
  Resetting: 'busy',
  Stopped: '',
  Uninitialized: '',
  Error: 'error',
};

interface SidebarProps {
  page: PageId;
  onSelect: (p: PageId) => void;
  vmState: VmState;
  instances: VmInstance[];
  activeInstanceId: string;
  accel?: AccelMode;
  onSwitchInstance: (id: string) => void;
  onNewInstance: () => void;
  collapsed: boolean;
  onToggleCollapse: () => void;
  mobileOpen: boolean;
  onCloseMobile: () => void;
  theme: ThemeMode;
  onToggleTheme: () => void;
  lang: 'zh-CN' | 'en-US';
  onToggleLang: () => void;
}

export const Sidebar: React.FC<SidebarProps> = React.memo(
  ({
    page,
    onSelect,
    vmState,
    instances,
    activeInstanceId,
    accel,
    onSwitchInstance,
    onNewInstance,
    collapsed,
    onToggleCollapse,
    mobileOpen,
    onCloseMobile,
    theme,
    onToggleTheme,
    lang,
    onToggleLang,
  }) => {
    const { t } = useTranslation();
    const dotCls = STATUS_DOT[vmState] ?? '';
    const activeId = activeInstanceId || instances[0]?.id || 'default';
    const busyVm =
      vmState === 'Running' ||
      vmState === 'Starting' ||
      vmState === 'Stopping' ||
      vmState === 'Downloading' ||
      vmState === 'Resetting';

    useEffect(() => {
      if (!mobileOpen) return;
      const onKey = (e: KeyboardEvent) => {
        if (e.key === 'Escape') {
          e.preventDefault();
          onCloseMobile();
        }
      };
      document.addEventListener('keydown', onKey);
      return () => document.removeEventListener('keydown', onKey);
    }, [mobileOpen, onCloseMobile]);

    const handleNav = (id: PageId) => {
      onSelect(id);
      onCloseMobile();
    };

    const instanceOptions = useMemo(
      () =>
        instances.map((inst) => ({
          id: inst.id,
          label: inst.name,
        })),
      [instances]
    );

    return (
      <>
        <button
          type="button"
          className={`sidebar-backdrop${mobileOpen ? ' open' : ''}`}
          onClick={onCloseMobile}
          aria-label={t('sidebar.closeMenu')}
        />
        <aside
          className={`sidebar${collapsed ? ' collapsed' : ''}${mobileOpen ? ' mobile-open' : ''}`}
          data-collapsed={collapsed ? 'true' : 'false'}
          aria-label={t('app.name')}
        >
          <div className="sidebar-header">
            <div className="brand-group">
              <div className="brand-mark brand-mark-sm">
                <BrandLogo size="sm" />
              </div>
              <div className="brand-text" style={{ minWidth: 0 }}>
                <div className="brand-name">{t('app.name')}</div>
                <div className="brand-sub mono">{t('app.version')}</div>
              </div>
            </div>
            <button
              type="button"
              className="icon-btn square sidebar-collapse-btn"
              onClick={onToggleCollapse}
              title={collapsed ? t('sidebar.expand') : t('sidebar.collapse')}
              aria-label={collapsed ? t('sidebar.expand') : t('sidebar.collapse')}
            >
              {collapsed ? <PanelLeftOpen size={15} /> : <PanelLeftClose size={15} />}
            </button>
            <button
              type="button"
              className="icon-btn square sidebar-close-btn"
              onClick={onCloseMobile}
              aria-label={t('sidebar.closeMenu')}
            >
              <X size={15} />
            </button>
          </div>

          <div className="sidebar-instance-box">
            <select
              className="instance-select"
              aria-label={t('instance.switchTitle')}
              value={activeId}
              disabled={busyVm || instanceOptions.length === 0}
              title={busyVm ? t('instance.switchRunning') : t('instance.switchTitle')}
              onChange={(e) => {
                const id = e.target.value;
                if (id && id !== activeId) {
                  onSwitchInstance(id);
                }
              }}
            >
              {instanceOptions.length === 0 ? (
                <option value="default">{t('instance.unnamed')}</option>
              ) : (
                instanceOptions.map((opt) => (
                  <option key={opt.id} value={opt.id}>
                    {opt.label}
                  </option>
                ))
              )}
            </select>
            <button
              type="button"
              className="icon-btn square"
              onClick={() => {
                onNewInstance();
                onCloseMobile();
              }}
              title={t('instance.newBtn')}
              aria-label={t('instance.newBtn')}
            >
              <Plus size={14} />
            </button>
          </div>

          <nav className="sidebar-nav">
            {PRIMARY_NAV.map((item) => {
              const Icon = item.icon;
              const active = page === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  className={`nav-tab${active ? ' active' : ''}`}
                  data-tooltip={t(item.labelKey)}
                  aria-current={active ? 'page' : undefined}
                  onClick={() => handleNav(item.id)}
                  title={collapsed ? t(item.labelKey) : undefined}
                >
                  <Icon size={16} />
                  <span className="nav-label">{t(item.labelKey)}</span>
                </button>
              );
            })}
            <div className="nav-divider" />
            {SECONDARY_NAV.map((item) => {
              const Icon = item.icon;
              const active = page === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  className={`nav-tab${active ? ' active' : ''}`}
                  data-tooltip={t(item.labelKey)}
                  aria-current={active ? 'page' : undefined}
                  onClick={() => handleNav(item.id)}
                  title={collapsed ? t(item.labelKey) : undefined}
                >
                  <Icon size={16} />
                  <span className="nav-label">{t(item.labelKey)}</span>
                </button>
              );
            })}
          </nav>

          <div className="sidebar-footer">
            <div className="status-pill">
              <div style={{ display: 'inline-flex', alignItems: 'center', gap: 7, minWidth: 0 }}>
                <span className={`status-dot${dotCls ? ` ${dotCls}` : ''}`} />
                <span className="status-text-wrap">{t(`status.${vmState}`)}</span>
              </div>
              {accel && (
                <span className="status-accel-wrap mono" style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                  {accel.toUpperCase()}
                </span>
              )}
            </div>
            <div className="sidebar-controls">
              <button
                type="button"
                className="icon-btn"
                style={{ flex: 1 }}
                onClick={onToggleTheme}
                title={theme === 'dark' ? t('sidebar.lightMode') : t('sidebar.darkMode')}
                aria-label={t('sidebar.toggleTheme')}
              >
                {theme === 'dark' ? <Sun size={14} /> : <Moon size={14} />}
                <span className="theme-label">{theme === 'dark' ? 'Light' : 'Dark'}</span>
              </button>
              <button
                type="button"
                className="icon-btn"
                style={{ flex: 1 }}
                onClick={onToggleLang}
                title={lang === 'zh-CN' ? 'Switch to English' : '切换中文'}
                aria-label={t('sidebar.switchLang')}
              >
                <Languages size={14} />
                <span className="theme-label">{lang === 'zh-CN' ? 'EN' : '中文'}</span>
              </button>
            </div>
          </div>
        </aside>
      </>
    );
  }
);

Sidebar.displayName = 'Sidebar';

interface MobileBarProps {
  page: PageId;
  vmState: VmState;
  onOpenMenu: () => void;
  onSelect: (p: PageId) => void;
}

export const MobileTopbar: React.FC<MobileBarProps> = React.memo(
  ({ vmState, onOpenMenu }) => {
    const { t } = useTranslation();
    const dotCls = STATUS_DOT[vmState] ?? '';
    return (
      <header className="mobile-topbar">
        <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
          <button
            type="button"
            className="icon-btn square"
            onClick={onOpenMenu}
            aria-label={t('sidebar.openMenu')}
          >
            <PanelLeftOpen size={16} />
          </button>
          <span className="brand-name">{t('app.name')}</span>
        </div>
        <div className="status-pill">
          <span className={`status-dot${dotCls ? ` ${dotCls}` : ''}`} />
          <span>{t(`status.${vmState}`)}</span>
        </div>
      </header>
    );
  }
);

MobileTopbar.displayName = 'MobileTopbar';

export const MobileBottomNav: React.FC<{
  page: PageId;
  onSelect: (p: PageId) => void;
}> = React.memo(({ page, onSelect }) => {
  const { t } = useTranslation();
  return (
    <nav className="mobile-bottom-nav" aria-label={t('sidebar.bottomNav')}>
      {PRIMARY_NAV.slice(0, 5).map((item) => {
        const Icon = item.icon;
        const active = page === item.id;
        return (
          <button
            key={item.id}
            type="button"
            className={`mobile-bottom-item${active ? ' active' : ''}`}
            aria-current={active ? 'page' : undefined}
            onClick={() => onSelect(item.id)}
          >
            <Icon size={16} />
            <span>{t(item.labelKey)}</span>
          </button>
        );
      })}
    </nav>
  );
});

MobileBottomNav.displayName = 'MobileBottomNav';
