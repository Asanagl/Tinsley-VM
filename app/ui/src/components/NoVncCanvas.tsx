import React, { useEffect, useImperativeHandle, useRef, useState } from 'react';
import { MonitorPlay } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { isTauriRuntime } from '../lib/ipc';

export interface NoVncCanvasHandle {
  sendCtrlAltDel: () => void;
  clipboardPaste: (text: string) => void;
  setScaleViewport: (scale: boolean) => void;
}

interface NoVncCanvasProps {
  wsUrl: string | null;
  password?: string;
  reconnectKey?: number;
  connected: boolean;
  scaleViewport: boolean;
  onConnectionChange?: (state: 'idle' | 'connecting' | 'connected' | 'disconnected') => void;
  onError?: (message: string | null) => void;
}

interface RfbLike {
  scaleViewport: boolean;
  resizeSession: boolean;
  sendCtrlAltDel: () => void;
  clipboardPasteFrom: (text: string) => void;
  disconnect: () => void;
  addEventListener: (event: string, cb: (evt?: unknown) => void) => void;
}

export const NoVncCanvas = React.memo(
  React.forwardRef<NoVncCanvasHandle, NoVncCanvasProps>(
    (
      { wsUrl, password, reconnectKey = 0, connected, scaleViewport, onConnectionChange, onError },
      ref
    ) => {
      const { t } = useTranslation();
      const hostRef = useRef<HTMLDivElement | null>(null);
      const rfbRef = useRef<RfbLike | null>(null);
      const scaleRef = useRef(scaleViewport);
      scaleRef.current = scaleViewport;

      const onConnRef = useRef(onConnectionChange);
      onConnRef.current = onConnectionChange;
      const onErrorRef = useRef(onError);
      onErrorRef.current = onError;

      const [rfbReady, setRfbReady] = useState(false);

      useImperativeHandle(ref, () => ({
        sendCtrlAltDel: () => {
          rfbRef.current?.sendCtrlAltDel();
        },
        clipboardPaste: (text: string) => {
          rfbRef.current?.clipboardPasteFrom(text);
        },
        setScaleViewport: (scale: boolean) => {
          if (rfbRef.current) {
            rfbRef.current.scaleViewport = scale;
          }
        },
      }));

      useEffect(() => {
        if (!connected || !wsUrl || !hostRef.current || (isTauriRuntime() && !password)) {
          rfbRef.current?.disconnect();
          rfbRef.current = null;
          setRfbReady(false);
          onConnRef.current?.('idle');
          return;
        }

        if (!isTauriRuntime()) {
          setRfbReady(false);
          onErrorRef.current?.(null);
          onConnRef.current?.('connected');
          return;
        }

        let disposed = false;
        onConnRef.current?.('connecting');
        onErrorRef.current?.(null);

        (async () => {
          try {
            const mod = await import('@novnc/novnc');
            if (disposed || !hostRef.current) return;
            const RfbCtor = (mod.default ?? mod) as unknown as new (
              target: HTMLElement,
              url: string,
              options?: { credentials?: { password?: string } }
            ) => RfbLike;
            const opts = password ? { credentials: { password } } : undefined;
            const rfb = new RfbCtor(hostRef.current, wsUrl, opts);
            rfb.scaleViewport = scaleRef.current;
            rfb.resizeSession = true;
            rfb.addEventListener('connect', () => {
              if (!disposed) {
                setRfbReady(true);
                onErrorRef.current?.(null);
                onConnRef.current?.('connected');
              }
            });
            rfb.addEventListener('securityfailure', (evt?: unknown) => {
              if (!disposed) {
                const detail = (evt as { detail?: { reason?: string } } | undefined)?.detail;
                onErrorRef.current?.(detail?.reason || 'VNC security authentication failed');
                setRfbReady(false);
                onConnRef.current?.('disconnected');
              }
            });
            rfb.addEventListener('credentialsrequired', () => {
              if (!disposed) {
                onErrorRef.current?.('VNC credentials missing or rejected');
                setRfbReady(false);
                onConnRef.current?.('disconnected');
              }
            });
            rfb.addEventListener('disconnect', (evt?: unknown) => {
              if (!disposed) {
                const detail = (evt as { detail?: { clean?: boolean } } | undefined)?.detail;
                if (detail && detail.clean === false) {
                  onErrorRef.current?.('VNC connection closed unexpectedly');
                }
                setRfbReady(false);
                onConnRef.current?.('disconnected');
              }
            });
            rfbRef.current = rfb;
          } catch (err) {
            if (!disposed) {
              setRfbReady(false);
              onErrorRef.current?.(err instanceof Error ? err.message : String(err));
              onConnRef.current?.('disconnected');
            }
          }
        })();

        return () => {
          disposed = true;
          rfbRef.current?.disconnect();
          rfbRef.current = null;
        };
      }, [wsUrl, password, reconnectKey, connected]);

      useEffect(() => {
        if (rfbRef.current) {
          rfbRef.current.scaleViewport = scaleViewport;
        }
      }, [scaleViewport]);

      return (
        <div
          className="novnc-stage"
          style={{
            borderRadius: 'var(--radius-md)',
          }}
        >
          <div ref={hostRef} className="novnc-host" />

          {!rfbReady && (
            <div className="novnc-overlay">
              <MonitorPlay size={36} style={{ color: 'var(--accent-blue)' }} />
              {connected && !isTauriRuntime() ? (
                <>
                  <div style={{ fontSize: 13.5, fontWeight: 600, color: '#f4f4f5' }}>
                    {t('desktop.previewNoBackendTitle')}
                  </div>
                  <div style={{ fontSize: 12, maxWidth: 420, lineHeight: 1.6, color: '#a1a1aa' }}>
                    {t('desktop.previewNoBackendDesc')}
                  </div>
                  <div className="font-mono-code" style={{ fontSize: 11, color: '#71717a' }}>
                    {wsUrl ?? 'ws://127.0.0.1:16080'}
                  </div>
                </>
              ) : (
                <div style={{ fontSize: 13, fontWeight: 600 }}>
                  {connected ? wsUrl ?? 'ws://127.0.0.1:16080' : t('desktop.statusIdle')}
                </div>
              )}
            </div>
          )}
        </div>
      );
    }
  )
);

NoVncCanvas.displayName = 'NoVncCanvas';
