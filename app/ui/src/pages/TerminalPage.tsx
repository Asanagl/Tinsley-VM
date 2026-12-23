import React, { useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  BookOpen,
  ChevronDown,
  ChevronUp,
  Eraser,
  ExternalLink,
  Maximize2,
  Minimize2,
  Minus,
  Play,
  Plus,
  RefreshCw,
  Rocket,
  Search,
  Sparkles,
  X,
} from 'lucide-react';
import type { AppSnapshot, ShellKind } from '../lib/types';
import { ipc } from '../lib/ipc';
import { useToast } from '../hooks/useToast';
import { XtermPane, type XtermPaneHandle } from '../components/XtermTabs';
import { CheatSheetDrawer } from '../components/CheatSheetDrawer';
import type { PageId } from '../components/Sidebar';

interface TerminalPageProps {
  snapshot: AppSnapshot;
  visible?: boolean;
  onNavigate: (page: PageId) => void;
  onRefresh?: () => Promise<void>;
}

interface TermTab {
  id: string;
  label: string;
  shell: ShellKind;
  title?: string;
}

const FONT_SIZE_KEY = 'tinsley-term-font-size';
const DEFAULT_FONT_SIZE = 13.5;
const QUICK_CMD_PRESETS = [
  'ip addr',
  'ss -tulpn',
  'tcpdump -i any -nn',
  'tshark -i any',
  'nmap -sV 127.0.0.1',
  'zsh --version',
  'ls -lah',
];

function readSavedFontSize(): number {
  try {
    const raw = window.localStorage.getItem(FONT_SIZE_KEY);
    const n = raw ? Number(raw) : NaN;
    if (Number.isFinite(n) && n >= 11 && n <= 20) return n;
  } catch {
    // ignore storage failures
  }
  return DEFAULT_FONT_SIZE;
}

export const TerminalPage: React.FC<TerminalPageProps> = React.memo(
  ({ snapshot, visible = true, onNavigate, onRefresh }) => {
    const { t } = useTranslation();
    const toast = useToast();
    const running = snapshot.runtime.state === 'Running';
    const activeInstanceId =
      snapshot.config.active_instance_id ?? snapshot.runtime.instance_id ?? 'default';
    const shellStatus = snapshot.health?.shell ?? null;
    const defaultShell: ShellKind =
      shellStatus && !shellStatus.zsh_installed ? 'bash' : 'zsh';

    const [tabs, setTabs] = useState<TermTab[]>([
      { id: 'tab-1', label: 'Zsh #1', shell: 'zsh' },
    ]);
    const [activeTabId, setActiveTabId] = useState('tab-1');
    const [newTabShell, setNewTabShell] = useState<ShellKind>('zsh');
    const [tabConnected, setTabConnected] = useState<Record<string, boolean>>({});
    const [drawerOpen, setDrawerOpen] = useState(false);
    const [searchOpen, setSearchOpen] = useState(false);
    const [searchQuery, setSearchQuery] = useState('');
    const [caseSensitive, setCaseSensitive] = useState(false);
    const [useRegex, setUseRegex] = useState(false);
    const [fontSize, setFontSize] = useState<number>(readSavedFontSize);
    const [isFullscreen, setIsFullscreen] = useState(false);
    const [setupBusy, setSetupBusy] = useState(false);
    const [setupNotice, setSetupNotice] = useState<string | null>(null);

    const [quickCmd, setQuickCmd] = useState('');
    const [quickHistory, setQuickHistory] = useState<string[]>([]);
    const [quickHistIdx, setQuickHistIdx] = useState(-1);
    const [quickOutput, setQuickOutput] = useState<string | null>(null);
    const [execBusy, setExecBusy] = useState(false);
    const [errorMsg, setErrorMsg] = useState<string | null>(null);

    const frameRef = useRef<HTMLDivElement | null>(null);
    const searchInputRef = useRef<HTMLInputElement | null>(null);
    const paneRefs = useRef<Record<string, XtermPaneHandle | null>>({});
    const nextSeqRef = useRef(2);

    useEffect(() => {
      try {
        window.localStorage.setItem(FONT_SIZE_KEY, String(fontSize));
      } catch {
        // ignore
      }
    }, [fontSize]);

    useEffect(() => {
      setTabs([
        {
          id: 'tab-1',
          label: defaultShell === 'zsh' ? 'Zsh #1' : 'Bash #1',
          shell: defaultShell,
        },
      ]);
      setActiveTabId('tab-1');
      setNewTabShell(defaultShell);
      setTabConnected({});
      setQuickOutput(null);
      setErrorMsg(null);
      setSetupNotice(null);
      setSearchOpen(false);
      nextSeqRef.current = 2;
    }, [activeInstanceId]);

    useEffect(() => {
      const onFsChange = () => setIsFullscreen(Boolean(document.fullscreenElement));
      document.addEventListener('fullscreenchange', onFsChange);
      return () => document.removeEventListener('fullscreenchange', onFsChange);
    }, []);

    const handleZoom = useCallback((dir: 'in' | 'out' | 'reset') => {
      setFontSize((prev) => {
        if (dir === 'reset') return DEFAULT_FONT_SIZE;
        const delta = dir === 'in' ? 1 : -1;
        return Math.max(11, Math.min(20, Math.round((prev + delta) * 2) / 2));
      });
    }, []);

    const handleAddTab = useCallback(
      (kind?: ShellKind) => {
        const chosen = kind ?? newTabShell;
        const seq = nextSeqRef.current++;
        const id = `tab-${seq}`;
        const label = chosen === 'zsh' ? `Zsh #${seq}` : `Bash #${seq}`;
        setTabs((prev) => [...prev, { id, label, shell: chosen }]);
        setActiveTabId(id);
      },
      [newTabShell]
    );

    const handleCloseTab = useCallback(
      (id: string) => {
        setTabs((prev) => {
          if (prev.length <= 1) return prev;
          const filtered = prev.filter((tb) => tb.id !== id);
          if (activeTabId === id && filtered.length > 0) {
            setActiveTabId(filtered[0].id);
          }
          return filtered;
        });
      },
      [activeTabId]
    );

    const handleToggleSearch = useCallback(() => {
      setSearchOpen((open) => {
        const next = !open;
        if (next) {
          requestAnimationFrame(() => searchInputRef.current?.focus());
        } else {
          paneRefs.current[activeTabId]?.clearSearch();
          paneRefs.current[activeTabId]?.focus();
        }
        return next;
      });
    }, [activeTabId]);

    useEffect(() => {
      if (!visible || !running) return;
      const onKeyDown = (ev: KeyboardEvent) => {
        const mod = ev.ctrlKey || ev.metaKey;
        if (mod && ev.shiftKey && ev.code === 'KeyT') {
          ev.preventDefault();
          handleAddTab();
        } else if (mod && ev.shiftKey && ev.code === 'KeyW' && tabs.length > 1) {
          ev.preventDefault();
          handleCloseTab(activeTabId);
        } else if (mod && ev.shiftKey && ev.code === 'KeyF') {
          ev.preventDefault();
          handleToggleSearch();
        }
      };
      window.addEventListener('keydown', onKeyDown);
      return () => window.removeEventListener('keydown', onKeyDown);
    }, [visible, running, tabs.length, activeTabId, handleAddTab, handleCloseTab, handleToggleSearch]);

    const handleSearchFind = (dir: 'next' | 'prev') => {
      const opts = { caseSensitive, regex: useRegex };
      const pane = paneRefs.current[activeTabId];
      if (!pane || !searchQuery) return;
      if (dir === 'next') {
        pane.findNext(searchQuery, opts);
      } else {
        pane.findPrevious(searchQuery, opts);
      }
    };

    const handleClear = () => {
      paneRefs.current[activeTabId]?.clear();
    };

    const handleToggleFullscreen = async () => {
      const el = frameRef.current;
      if (!el) return;
      if (!document.fullscreenElement) {
        await el.requestFullscreen?.().catch(() => {});
      } else {
        await document.exitFullscreen?.().catch(() => {});
      }
    };

    const handleOpenExternal = async () => {
      setErrorMsg(null);
      try {
        await ipc.openExternalTerminal();
        toast.info(t('toast.terminalOpened'));
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        setErrorMsg(msg);
        toast.error(t('toast.actionFailed', { msg }));
      }
    };

    const handleSetupZsh = async () => {
      setSetupBusy(true);
      setErrorMsg(null);
      setSetupNotice(null);
      try {
        const res = await toast.track(
          t('toast.zshSettingUp'),
          () => ipc.setupZshShell(),
          { success: t('toast.zshSetupDone') }
        );
        if (!res.ok) {
          setErrorMsg(res.log || t('terminal.zshSetupFailed'));
          return;
        }
        setSetupNotice(t('terminal.zshSetupDone'));
        setNewTabShell('zsh');
        setTabs((prev) =>
          prev.map((tb) =>
            tb.id === activeTabId
              ? { ...tb, shell: 'zsh', label: tb.label.replace(/^Bash/, 'Zsh') }
              : tb
          )
        );
        paneRefs.current[activeTabId]?.reconnect();
        await onRefresh?.();
      } catch (e) {
        setErrorMsg(e instanceof Error ? e.message : String(e));
      } finally {
        setSetupBusy(false);
      }
    };

    const handleSendCmd = (cmd: string) => {
      paneRefs.current[activeTabId]?.sendCommand(cmd);
    };

    const handleReconnect = () => {
      paneRefs.current[activeTabId]?.reconnect();
    };

    const handleRunQuickCmd = async (e: React.FormEvent) => {
      e.preventDefault();
      const cmd = quickCmd.trim();
      if (!cmd) return;
      setExecBusy(true);
      setErrorMsg(null);
      try {
        setQuickHistory((prev) => [...prev.filter((h) => h !== cmd), cmd].slice(-30));
        setQuickHistIdx(-1);
        const res = await ipc.execInGuest(cmd);
        const parts: string[] = [];
        if (res.stdout) parts.push(res.stdout.trimEnd());
        if (res.stderr) parts.push(`[stderr]\n${res.stderr.trimEnd()}`);
        if (res.exit_code !== 0 || parts.length === 0) {
          parts.push(`(exit ${res.exit_code})`);
        }
        setQuickOutput(parts.join('\n'));
      } catch (e) {
        setErrorMsg(e instanceof Error ? e.message : String(e));
      } finally {
        setExecBusy(false);
      }
    };

    const handleQuickKeyDown = (ev: React.KeyboardEvent<HTMLInputElement>) => {
      if (quickHistory.length === 0) return;
      if (ev.key === 'ArrowUp') {
        ev.preventDefault();
        const nextIdx =
          quickHistIdx < 0 ? quickHistory.length - 1 : Math.max(0, quickHistIdx - 1);
        setQuickHistIdx(nextIdx);
        setQuickCmd(quickHistory[nextIdx]);
      } else if (ev.key === 'ArrowDown' && quickHistIdx >= 0) {
        ev.preventDefault();
        const nextIdx = quickHistIdx + 1;
        if (nextIdx >= quickHistory.length) {
          setQuickHistIdx(-1);
          setQuickCmd('');
        } else {
          setQuickHistIdx(nextIdx);
          setQuickCmd(quickHistory[nextIdx]);
        }
      }
    };

    if (!running) {
      return (
        <div className="section-gap">
          <div className="page-header">
            <h1 className="page-title">{t('terminal.title')}</h1>
          </div>
          <div className="card" style={{ padding: 24 }}>
            <div style={{ fontSize: 13, color: 'var(--text-secondary)', marginBottom: 12 }}>
              {t('terminal.notRunning')}
            </div>
            <button
              type="button"
              className="btn btn-primary btn-sm"
              onClick={() => onNavigate('overview')}
            >
              <Rocket size={14} />
              <span>{t('terminal.goOverview')}</span>
            </button>
          </div>
        </div>
      );
    }

    const currentConnected = tabConnected[activeTabId] ?? false;
    const needsZshSetup = Boolean(
      shellStatus &&
        (!shellStatus.zsh_installed ||
          !shellStatus.zshrc_configured ||
          !shellStatus.autosuggestions ||
          !shellStatus.syntax_highlighting)
    );

    return (
      <div className="section-gap">
        <div className="page-header">
          <h1 className="page-title">{t('terminal.title')}</h1>
          <div className="btn-group">
            <select
              aria-label={t('terminal.shellSelect')}
              className="term-shell-select"
              value={newTabShell}
              onChange={(e) => setNewTabShell(e.target.value as ShellKind)}
            >
              <option value="zsh">zsh</option>
              <option value="bash">bash</option>
            </select>
            <button type="button" className="btn btn-sm" onClick={() => handleAddTab()} aria-label={t('terminal.newTab')} title={`${t('terminal.newTab')} (Ctrl+Shift+T)`}>
              <Plus size={14} />
            </button>
            <button
              type="button"
              className={`btn btn-sm ${searchOpen ? 'btn-primary' : ''}`}
              aria-label={t('terminal.searchBtn')}
              title={`${t('terminal.searchBtn')} (Ctrl+Shift+F)`}
              onClick={handleToggleSearch}
            >
              <Search size={13} />
            </button>
            <button
              type="button"
              className="btn btn-sm"
              aria-label={t('terminal.clearBtn')}
              title={t('terminal.clearBtn')}
              onClick={handleClear}
            >
              <Eraser size={13} />
            </button>
            <div className="term-zoom-group" role="group" aria-label={t('terminal.fontSize')}>
              <button
                type="button"
                className="btn btn-sm"
                aria-label={t('terminal.zoomOut')}
                onClick={() => handleZoom('out')}
              >
                <Minus size={12} />
              </button>
              <span className="font-mono-code" style={{ fontSize: 11, minWidth: 28, textAlign: 'center' }}>
                {fontSize}
              </span>
              <button
                type="button"
                className="btn btn-sm"
                aria-label={t('terminal.zoomIn')}
                onClick={() => handleZoom('in')}
              >
                <Plus size={12} />
              </button>
            </div>
            <button
              type="button"
              className="btn btn-sm"
              aria-label={isFullscreen ? t('desktop.exitFullscreen') : t('desktop.fullscreen')}
              title={isFullscreen ? t('desktop.exitFullscreen') : t('desktop.fullscreen')}
              onClick={() => void handleToggleFullscreen()}
            >
              {isFullscreen ? <Minimize2 size={13} /> : <Maximize2 size={13} />}
            </button>
            <button
              type="button"
              className="btn btn-sm"
              aria-label={t('terminal.reconnect')}
              title={t('terminal.reconnect')}
              onClick={handleReconnect}
            >
              <RefreshCw size={13} />
            </button>
            <button
              type="button"
              className="btn btn-sm"
              aria-label={t('terminal.extTerminal')}
              title={t('terminal.extTerminal')}
              onClick={handleOpenExternal}
            >
              <ExternalLink size={14} />
            </button>
            <button
              type="button"
              className={`btn btn-sm ${drawerOpen ? 'btn-primary' : ''}`}
              onClick={() => setDrawerOpen((o) => !o)}
            >
              <BookOpen size={14} />
              <span>{t('terminal.cheatSheet')}</span>
            </button>
          </div>
        </div>

        {errorMsg && (
          <div className="notice-banner error" role="alert">
            {errorMsg}
          </div>
        )}
        {setupNotice && (
          <div className="notice-banner ok" role="status">
            {setupNotice}
          </div>
        )}

        <div ref={frameRef} className="workspace-frame">
          <div className="workspace-bar">
            <div className="tab-strip">
              {tabs.map((tab) => {
                const active = tab.id === activeTabId;
                return (
                  <div
                    key={tab.id}
                    className={`term-tab${active ? ' active' : ''}`}
                    title={tab.title || tab.label}
                  >
                    <button
                      type="button"
                      style={{
                        background: 'none',
                        border: 'none',
                        color: 'inherit',
                        cursor: 'pointer',
                        padding: 0,
                      }}
                      onClick={() => setActiveTabId(tab.id)}
                    >
                      {tab.label}
                    </button>
                    {tabs.length > 1 && (
                      <button
                        type="button"
                        className="term-tab-close"
                        onClick={() => handleCloseTab(tab.id)}
                        aria-label={t('terminal.closeTab', { label: tab.label })}
                      >
                        <X size={12} />
                      </button>
                    )}
                  </div>
                );
              })}
            </div>
            <div className="btn-group">
              {needsZshSetup && (
                <button
                  type="button"
                  className="btn btn-primary btn-xs"
                  disabled={setupBusy}
                  onClick={() => void handleSetupZsh()}
                >
                  <Sparkles size={12} />
                  <span>{setupBusy ? t('terminal.zshSettingUp') : t('terminal.enableZshBtn')}</span>
                </button>
              )}
              <span className={`tag ${currentConnected ? 'tag-ok' : 'tag-warn'}`}>
                {currentConnected ? t('status.Running') : t('terminal.disconnected')}
              </span>
            </div>
          </div>

          {needsZshSetup && !shellStatus?.zsh_installed && (
            <div className="term-banner-strip">
              <span>{t('terminal.zshMissingHint')}</span>
            </div>
          )}

          {searchOpen && (
            <div className="term-search-bar" role="search">
              <Search size={13} style={{ color: 'var(--text-muted)', flexShrink: 0 }} />
              <input
                ref={searchInputRef}
                type="text"
                className="term-search-input font-mono-code"
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault();
                    handleSearchFind(e.shiftKey ? 'prev' : 'next');
                  } else if (e.key === 'Escape') {
                    handleToggleSearch();
                  }
                }}
                placeholder={t('terminal.searchPlaceholder')}
                aria-label={t('terminal.searchPlaceholder')}
              />
              <button
                type="button"
                className={`btn btn-xs ${caseSensitive ? 'btn-primary' : ''}`}
                aria-pressed={caseSensitive}
                onClick={() => setCaseSensitive((v) => !v)}
              >
                Aa
              </button>
              <button
                type="button"
                className={`btn btn-xs ${useRegex ? 'btn-primary' : ''}`}
                aria-pressed={useRegex}
                onClick={() => setUseRegex((v) => !v)}
              >
                .*
              </button>
              <button
                type="button"
                className="btn btn-xs"
                aria-label={t('terminal.searchPrev')}
                onClick={() => handleSearchFind('prev')}
              >
                <ChevronUp size={13} />
              </button>
              <button
                type="button"
                className="btn btn-xs"
                aria-label={t('terminal.searchNext')}
                onClick={() => handleSearchFind('next')}
              >
                <ChevronDown size={13} />
              </button>
              <button
                type="button"
                className="btn btn-xs"
                aria-label={t('terminal.searchClose')}
                onClick={handleToggleSearch}
              >
                <X size={13} />
              </button>
            </div>
          )}

          <div className="term-split">
            <div className="xterm-stage">
              {tabs.map((tab) => {
                const tabWsUrl = ipc.getPtyWsUrl(snapshot.runtime, tab.shell);
                return (
                  <XtermPane
                    key={tab.id}
                    ref={(el) => {
                      paneRefs.current[tab.id] = el;
                    }}
                    wsUrl={tabWsUrl}
                    shell={tab.shell}
                    fontSize={fontSize}
                    active={tab.id === activeTabId}
                    visible={visible}
                    onStatusChange={(ok) =>
                      setTabConnected((prev) =>
                        prev[tab.id] === ok ? prev : { ...prev, [tab.id]: ok }
                      )
                    }
                    onTitleChange={(title) =>
                      setTabs((prev) =>
                        prev.map((tb) => (tb.id === tab.id ? { ...tb, title } : tb))
                      )
                    }
                    onToggleSearch={handleToggleSearch}
                    onZoom={handleZoom}
                  />
                );
              })}
            </div>

            <CheatSheetDrawer
              open={drawerOpen}
              onClose={() => setDrawerOpen(false)}
              onSendToTerminal={handleSendCmd}
            />
          </div>
        </div>

        <section className="card">
          <form onSubmit={handleRunQuickCmd} style={{ display: 'flex', gap: 8, alignItems: 'center' }}>
            <input
              type="text"
              list="tinsley-quick-cmd-list"
              className="field-input font-mono-code"
              style={{ flex: 1 }}
              value={quickCmd}
              onChange={(e) => {
                setQuickCmd(e.target.value);
                setQuickHistIdx(-1);
              }}
              onKeyDown={handleQuickKeyDown}
              placeholder={t('terminal.guestExecPlaceholder')}
              aria-label={t('terminal.guestExecTitle')}
            />
            <datalist id="tinsley-quick-cmd-list">
              {[...new Set([...quickHistory, ...QUICK_CMD_PRESETS])].map((cmd) => (
                <option key={cmd} value={cmd} />
              ))}
            </datalist>
            <button
              type="submit"
              className="btn btn-primary btn-sm"
              disabled={execBusy || !quickCmd.trim()}
            >
              <Play size={13} />
              <span>{t('terminal.runInGuest')}</span>
            </button>
          </form>
          {quickOutput !== null && (
            <pre className="cheat-code" style={{ marginTop: 10, maxHeight: 180, overflow: 'auto' }}>
              {quickOutput}
            </pre>
          )}
        </section>
      </div>
    );
  }
);

TerminalPage.displayName = 'TerminalPage';
