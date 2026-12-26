import React, { useEffect, useImperativeHandle, useRef, useState } from 'react';
import { Terminal } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import { SearchAddon, type ISearchOptions } from '@xterm/addon-search';
import { WebLinksAddon } from '@xterm/addon-web-links';
import '@xterm/xterm/css/xterm.css';
import { isTauriRuntime } from '../lib/ipc';
import type { ShellKind } from '../lib/types';

export interface XtermPaneHandle {
  sendCommand: (cmd: string) => void;
  reconnect: () => void;
  clear: () => void;
  findNext: (term: string, opts?: ISearchOptions) => boolean;
  findPrevious: (term: string, opts?: ISearchOptions) => boolean;
  clearSearch: () => void;
  focus: () => void;
  copySelection: () => Promise<boolean>;
  pasteClipboard: () => Promise<void>;
}

interface XtermPaneProps {
  wsUrl: string | null;
  shell?: ShellKind;
  fontSize?: number;
  active: boolean;
  visible?: boolean;
  onStatusChange?: (connected: boolean) => void;
  onTitleChange?: (title: string) => void;
  onToggleSearch?: () => void;
  onZoom?: (dir: 'in' | 'out' | 'reset') => void;
}

const PREVIEW_COMMANDS = [
  'ip addr',
  'ss -tulpn',
  'tcpdump -i any -nn',
  'tshark -i any',
  'nmap -sV 127.0.0.1',
  'zsh --version',
  'ls -lah',
  'cat /etc/os-release',
  'clear',
  'help',
];

function safeOpenWebLink(_event: MouseEvent, uri: string): void {
  try {
    const parsed = new URL(uri);
    if (parsed.protocol === 'http:' || parsed.protocol === 'https:') {
      window.open(parsed.toString(), '_blank', 'noopener,noreferrer');
    }
  } catch {
    // ignore malformed links
  }
}

export const XtermPane = React.memo(
  React.forwardRef<XtermPaneHandle, XtermPaneProps>(
    (
      {
        wsUrl,
        shell = 'zsh',
        fontSize = 13.5,
        active,
        visible = true,
        onStatusChange,
        onTitleChange,
        onToggleSearch,
        onZoom,
      },
      ref
    ) => {
      const containerRef = useRef<HTMLDivElement | null>(null);
      const termRef = useRef<Terminal | null>(null);
      const fitRef = useRef<FitAddon | null>(null);
      const searchRef = useRef<SearchAddon | null>(null);
      const wsRef = useRef<WebSocket | null>(null);
      const disposedRef = useRef(false);

      const statusCbRef = useRef(onStatusChange);
      statusCbRef.current = onStatusChange;
      const titleCbRef = useRef(onTitleChange);
      titleCbRef.current = onTitleChange;
      const searchCbRef = useRef(onToggleSearch);
      searchCbRef.current = onToggleSearch;
      const zoomCbRef = useRef(onZoom);
      zoomCbRef.current = onZoom;
      const shellRef = useRef(shell);
      shellRef.current = shell;

      // Interactive browser-preview Zsh line editor state
      const mockLineRef = useRef('');
      const mockHistoryRef = useRef<string[]>(['ip addr', 'ss -tulpn', 'zsh --version']);
      const mockHistIdxRef = useRef(-1);

      const [reconnectTick, setReconnectTick] = useState(0);
      const [hasBeenVisible, setHasBeenVisible] = useState(Boolean(visible && active));

      useEffect(() => {
        if (visible && active && !hasBeenVisible) {
          setHasBeenVisible(true);
        }
      }, [visible, active, hasBeenVisible]);

      const promptStr = () =>
        shellRef.current === 'zsh'
          ? '\x1b[32mtinsley@tinsley-vm\x1b[0m \x1b[36m~\x1b[0m \x1b[34m›\x1b[0m '
          : '\x1b[32mtinsley@tinsley-vm\x1b[0m:\x1b[36m~\x1b[0m$ ';

      const handlePreviewInput = (data: string) => {
        const term = termRef.current;
        if (!term) return;

        if (data === '\r' || data === '\n') {
          const line = mockLineRef.current.trim();
          mockLineRef.current = '';
          mockHistIdxRef.current = -1;
          term.write('\r\n');
          if (line) {
            mockHistoryRef.current = [
              ...mockHistoryRef.current.filter((h) => h !== line),
              line,
            ].slice(-50);
            if (line === 'clear') {
              term.clear();
            } else if (line === 'zsh --version') {
              term.writeln('zsh 5.9 (x86_64-debian-linux-gnu)');
            } else if (line === 'help') {
              term.writeln(`Preview commands: ${PREVIEW_COMMANDS.join('  ')}`);
            } else {
              term.writeln(`\x1b[90m[preview ${shellRef.current}]\x1b[0m ${line}`);
            }
          }
          term.write(promptStr());
          return;
        }

        if (data === '\t') {
          const prefix = mockLineRef.current;
          const matches = PREVIEW_COMMANDS.filter((c) => c.startsWith(prefix));
          if (matches.length === 1) {
            const rest = matches[0].slice(prefix.length);
            mockLineRef.current = matches[0];
            term.write(rest);
          } else if (matches.length > 1) {
            term.write(`\r\n\x1b[34m${matches.join('   ')}\x1b[0m\r\n${promptStr()}${prefix}`);
          }
          return;
        }

        if (data === '\x1b[A') {
          const hist = mockHistoryRef.current;
          if (hist.length === 0) return;
          const nextIdx =
            mockHistIdxRef.current < 0 ? hist.length - 1 : Math.max(0, mockHistIdxRef.current - 1);
          mockHistIdxRef.current = nextIdx;
          const nextLine = hist[nextIdx];
          term.write('\b \b'.repeat(mockLineRef.current.length) + nextLine);
          mockLineRef.current = nextLine;
          return;
        }

        if (data === '\x1b[B') {
          const hist = mockHistoryRef.current;
          if (mockHistIdxRef.current < 0) return;
          const nextIdx = mockHistIdxRef.current + 1;
          term.write('\b \b'.repeat(mockLineRef.current.length));
          if (nextIdx >= hist.length) {
            mockHistIdxRef.current = -1;
            mockLineRef.current = '';
          } else {
            mockHistIdxRef.current = nextIdx;
            mockLineRef.current = hist[nextIdx];
            term.write(mockLineRef.current);
          }
          return;
        }

        if (data === '\x7f' || data === '\b') {
          if (mockLineRef.current.length > 0) {
            mockLineRef.current = mockLineRef.current.slice(0, -1);
            term.write('\b \b');
          }
          return;
        }

        if (data === '\x03') {
          mockLineRef.current = '';
          term.write(`^C\r\n${promptStr()}`);
          return;
        }

        mockLineRef.current += data;
        term.write(data);
      };

      const writeToSession = (data: string) => {
        if (wsRef.current && wsRef.current.readyState === WebSocket.OPEN) {
          wsRef.current.send(data);
        } else if (!isTauriRuntime()) {
          handlePreviewInput(data);
        }
      };

      const sendResizeFrame = () => {
        const term = termRef.current;
        if (term && wsRef.current && wsRef.current.readyState === WebSocket.OPEN) {
          wsRef.current.send(
            JSON.stringify({ type: 'resize', cols: term.cols, rows: term.rows })
          );
        }
      };

      const copySelection = async (): Promise<boolean> => {
        const sel = termRef.current?.getSelection();
        if (!sel) return false;
        await navigator.clipboard?.writeText(sel).catch(() => {});
        return true;
      };

      const pasteClipboard = async (): Promise<void> => {
        const text = await navigator.clipboard?.readText().catch(() => '');
        if (text) {
          writeToSession(text);
        }
      };

      useImperativeHandle(ref, () => ({
        sendCommand: (cmd: string) => {
          writeToSession(`${cmd}\r`);
          termRef.current?.focus();
        },
        reconnect: () => setReconnectTick((n) => n + 1),
        clear: () => {
          try {
            termRef.current?.clear();
          } catch {
            // ignore in jsdom
          }
          termRef.current?.focus();
        },
        findNext: (term: string, opts?: ISearchOptions) => {
          if (!term) return false;
          try {
            return searchRef.current?.findNext(term, opts) ?? false;
          } catch {
            return false;
          }
        },
        findPrevious: (term: string, opts?: ISearchOptions) => {
          if (!term) return false;
          try {
            return searchRef.current?.findPrevious(term, opts) ?? false;
          } catch {
            return false;
          }
        },
        clearSearch: () => {
          try {
            searchRef.current?.clearDecorations();
          } catch {
            // ignore
          }
        },
        focus: () => termRef.current?.focus(),
        copySelection,
        pasteClipboard,
      }));

      const safeFit = () => {
        const el = containerRef.current;
        const term = termRef.current;
        const fit = fitRef.current;
        if (disposedRef.current || !el || !term || !fit) return;
        if (el.offsetParent === null || el.clientWidth <= 0 || el.clientHeight <= 0) return;
        try {
          fit.fit();
          sendResizeFrame();
        } catch {
          // ignore xterm internal race during mount/unmount or jsdom
        }
      };

      useEffect(() => {
        const container = containerRef.current;
        if (!container) return;
        disposedRef.current = false;

        const term = new Terminal({
          cursorBlink: true,
          scrollback: 10000,
          smoothScrollDuration: 100,
          macOptionIsMeta: true,
          fontSize,
          lineHeight: 1.45,
          fontFamily: 'ui-monospace, "Cascadia Code", "JetBrains Mono", Consolas, monospace',
          theme: {
            background: '#151720',
            foreground: '#F2F0EB',
            cursor: '#E5DEC9',
            cursorAccent: '#151720',
            selectionBackground: 'rgba(122, 148, 245, 0.34)',
            black: '#181B24',
            red: '#DF7A8E',
            green: '#5FB3A4',
            yellow: '#C4B796',
            blue: '#7A94F5',
            magenta: '#A99FD4',
            cyan: '#5FB3A4',
            white: '#E6E2D8',
            brightBlack: '#6E7488',
            brightRed: '#EE95A7',
            brightGreen: '#7ECFC0',
            brightYellow: '#DDD0AE',
            brightBlue: '#9EB2FA',
            brightMagenta: '#C4BBE8',
            brightCyan: '#85DCD0',
            brightWhite: '#FFFFFF',
          },
        });
        const fitAddon = new FitAddon();
        const searchAddon = new SearchAddon();
        const webLinksAddon = new WebLinksAddon(safeOpenWebLink);
        term.loadAddon(fitAddon);
        try {
          term.loadAddon(searchAddon);
          term.loadAddon(webLinksAddon);
        } catch {
          // jsdom lacks full canvas/DOM metrics for optional addons
        }

        term.attachCustomKeyEventHandler((ev: KeyboardEvent) => {
          if (ev.type !== 'keydown') return true;
          const mod = ev.ctrlKey || ev.metaKey;
          if (mod && ev.shiftKey && ev.code === 'KeyF') {
            ev.preventDefault();
            searchCbRef.current?.();
            return false;
          }
          if (mod && ev.shiftKey && ev.code === 'KeyC') {
            ev.preventDefault();
            void copySelection();
            return false;
          }
          if (mod && !ev.shiftKey && !ev.altKey && ev.code === 'KeyC' && term.hasSelection()) {
            ev.preventDefault();
            void copySelection();
            term.clearSelection();
            return false;
          }
          if (mod && ev.shiftKey && ev.code === 'KeyV') {
            ev.preventDefault();
            void pasteClipboard();
            return false;
          }
          if (mod && !ev.altKey && (ev.key === '=' || ev.key === '+')) {
            ev.preventDefault();
            zoomCbRef.current?.('in');
            return false;
          }
          if (mod && !ev.altKey && ev.key === '-') {
            ev.preventDefault();
            zoomCbRef.current?.('out');
            return false;
          }
          if (mod && !ev.altKey && ev.key === '0') {
            ev.preventDefault();
            zoomCbRef.current?.('reset');
            return false;
          }
          return true;
        });

        try {
          term.open(container);
        } catch {
          // jsdom does not implement canvas metrics
        }

        termRef.current = term;
        fitRef.current = fitAddon;
        searchRef.current = searchAddon;

        const initRaf = requestAnimationFrame(() => {
          safeFit();
        });

        const dataDisp = term.onData((data) => {
          writeToSession(data);
        });
        const titleDisp = term.onTitleChange((title) => {
          titleCbRef.current?.(title);
        });

        let rafId = 0;
        const resizeObserver = new ResizeObserver(() => {
          if (rafId) cancelAnimationFrame(rafId);
          rafId = requestAnimationFrame(() => {
            rafId = 0;
            safeFit();
          });
        });
        resizeObserver.observe(container);

        return () => {
          disposedRef.current = true;
          cancelAnimationFrame(initRaf);
          if (rafId) cancelAnimationFrame(rafId);
          dataDisp.dispose();
          titleDisp.dispose();
          resizeObserver.disconnect();
          wsRef.current?.close();
          wsRef.current = null;
          term.dispose();
          termRef.current = null;
          fitRef.current = null;
          searchRef.current = null;
        };
      }, []);

      // Dynamically apply font zoom without tearing down the PTY session
      useEffect(() => {
        const term = termRef.current;
        if (!term || disposedRef.current) return;
        try {
          if (term.options.fontSize !== fontSize) {
            term.options.fontSize = fontSize;
            safeFit();
          }
        } catch {
          // ignore in jsdom
        }
      }, [fontSize]);

      useEffect(() => {
        const term = termRef.current;
        if (!term || !hasBeenVisible) return;

        wsRef.current?.close();
        wsRef.current = null;

        if (!wsUrl) {
          statusCbRef.current?.(false);
          return;
        }

        if (!isTauriRuntime()) {
          mockLineRef.current = '';
          mockHistIdxRef.current = -1;
          term.clear();
          term.writeln(
            `\x1b[36mTinsley-VM Interactive ${shellRef.current === 'zsh' ? 'Zsh' : 'Bash'} Preview\x1b[0m \x1b[90m(Tab completion · ↑↓ history · Ctrl+Shift+F search)\x1b[0m`
          );
          term.writeln('eth0: 10.0.2.15/24  gw: 10.0.2.2  dns: 10.0.2.3');
          term.write(promptStr());
          statusCbRef.current?.(true);
          return;
        }

        const ws = new WebSocket(wsUrl);
        ws.binaryType = 'arraybuffer';
        wsRef.current = ws;

        ws.onopen = () => {
          statusCbRef.current?.(true);
          ws.send(JSON.stringify({ type: 'resize', cols: term.cols, rows: term.rows }));
        };
        ws.onmessage = (evt) => {
          if (evt.data instanceof ArrayBuffer) {
            term.write(new Uint8Array(evt.data));
          } else if (typeof evt.data === 'string') {
            term.write(evt.data);
          }
        };
        ws.onerror = () => {
          statusCbRef.current?.(false);
        };
        ws.onclose = () => {
          statusCbRef.current?.(false);
          term.writeln('\r\n\x1b[33m[PTY disconnected — click Reconnect to resume]\x1b[0m');
        };

        return () => {
          ws.onopen = null;
          ws.onmessage = null;
          ws.onerror = null;
          ws.onclose = null;
          ws.close();
        };
      }, [wsUrl, reconnectTick, hasBeenVisible]);

      useEffect(() => {
        if (active && visible) {
          const raf = requestAnimationFrame(() => {
            if (disposedRef.current) return;
            safeFit();
            try {
              termRef.current?.focus();
            } catch {
              // ignore
            }
          });
          return () => cancelAnimationFrame(raf);
        }
      }, [active, visible]);

      const handleContextMenu = (ev: React.MouseEvent<HTMLDivElement>) => {
        ev.preventDefault();
        const term = termRef.current;
        if (!term) return;
        if (term.hasSelection()) {
          void copySelection();
          term.clearSelection();
        } else {
          void pasteClipboard();
        }
      };

      return (
        <div
          ref={containerRef}
          className="xterm-host"
          style={{ display: active ? 'block' : 'none' }}
          onContextMenu={handleContextMenu}
        />
      );
    }
  )
);

XtermPane.displayName = 'XtermPane';
