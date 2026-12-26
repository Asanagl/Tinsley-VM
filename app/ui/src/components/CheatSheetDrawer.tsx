import React, { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Check, Copy, CornerDownLeft, Terminal, X } from 'lucide-react';
import { useSafeTimeout } from '../hooks/useSafeTimeout';

interface CheatSheetItem {
  id: string;
  titleKey: string;
  cmd: string;
}

interface CheatSheetCategory {
  id: 'nc' | 'tcpdump' | 'dns' | 'netns';
  labelKey: string;
  items: CheatSheetItem[];
}

const CATEGORIES: CheatSheetCategory[] = [
  {
    id: 'nc',
    labelKey: 'cheatsheet.cats.nc',
    items: [
      { id: 'nc-listen', titleKey: 'cheatsheet.items.ncListen', cmd: 'nc -lvnp 9000' },
      { id: 'nc-connect', titleKey: 'cheatsheet.items.ncConnect', cmd: 'nc -nv 10.0.2.2 9000' },
      {
        id: 'socat-relay',
        titleKey: 'cheatsheet.items.socatRelay',
        cmd: 'socat TCP-LISTEN:8080,fork,reuseaddr TCP:127.0.0.1:80',
      },
      {
        id: 'socat-pty',
        titleKey: 'cheatsheet.items.socatPty',
        cmd: 'socat file:$(tty),raw,echo=0 tcp-listen:4444',
      },
    ],
  },
  {
    id: 'tcpdump',
    labelKey: 'cheatsheet.cats.tcpdump',
    items: [
      { id: 'tcpdump-any', titleKey: 'cheatsheet.items.tcpdumpAny', cmd: 'sudo tcpdump -ni any -s0 -w /home/tinsley/captures/lab.pcapng' },
      { id: 'tcpdump-hex', titleKey: 'cheatsheet.items.tcpdumpHex', cmd: 'sudo tcpdump -nnXXi any port 8080' },
      { id: 'tshark-http', titleKey: 'cheatsheet.items.tsharkHttp', cmd: 'tshark -i any -Y http.request -T fields -e http.host -e http.request.uri' },
    ],
  },
  {
    id: 'dns',
    labelKey: 'cheatsheet.cats.dns',
    items: [
      { id: 'dig-axfr', titleKey: 'cheatsheet.items.digAxfr', cmd: 'dig @127.0.0.1 axfr lab.local' },
      { id: 'curl-trace', titleKey: 'cheatsheet.items.curlTrace', cmd: 'curl -i -sS http://127.0.0.1:80/' },
    ],
  },
  {
    id: 'netns',
    labelKey: 'cheatsheet.cats.netns',
    items: [
      { id: 'ss-listen', titleKey: 'cheatsheet.items.ssListen', cmd: 'ss -tulpn' },
      { id: 'ip-addr', titleKey: 'cheatsheet.items.ipAddr', cmd: 'ip -br addr' },
      { id: 'python-http', titleKey: 'cheatsheet.items.pythonHttp', cmd: 'python3 -m http.server 8000' },
    ],
  },
];

interface CheatSheetDrawerProps {
  open: boolean;
  onClose: () => void;
  onSendToTerminal: (cmd: string) => void;
}

export const CheatSheetDrawer: React.FC<CheatSheetDrawerProps> = React.memo(
  ({ open, onClose, onSendToTerminal }) => {
    const { t } = useTranslation();
    const [activeCat, setActiveCat] = useState<CheatSheetCategory['id']>('nc');
    const [copiedId, setCopiedId] = useState<string | null>(null);
    const { schedule } = useSafeTimeout();

    useEffect(() => {
      if (!open) return;
      const onKey = (e: KeyboardEvent) => {
        if (e.key === 'Escape') {
          e.preventDefault();
          onClose();
        }
      };
      document.addEventListener('keydown', onKey);
      return () => document.removeEventListener('keydown', onKey);
    }, [open, onClose]);

    if (!open) return null;

    const currentCat = CATEGORIES.find((c) => c.id === activeCat) ?? CATEGORIES[0];

    const handleCopy = async (id: string, cmd: string) => {
      await navigator.clipboard?.writeText(cmd).catch(() => {});
      setCopiedId(id);
      schedule(() => setCopiedId(null), 1400);
    };

    return (
      <aside className="cheatsheet-drawer" aria-label={t('cheatsheet.title')}>
        <div className="cheatsheet-head">
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <Terminal size={15} style={{ color: 'var(--accent-blue)' }} />
            <span style={{ fontWeight: 600, fontSize: 13 }}>{t('cheatsheet.title')}</span>
          </div>
          <button
            type="button"
            className="icon-btn square"
            onClick={onClose}
            aria-label={t('dialog.cancel')}
          >
            <X size={14} />
          </button>
        </div>

        <div
          style={{
            padding: '10px 14px',
            borderBottom: '1px solid var(--border)',
            display: 'flex',
            flexWrap: 'wrap',
            gap: 6,
          }}
        >
          {CATEGORIES.map((cat) => (
            <button
              key={cat.id}
              type="button"
              className={`btn btn-sm ${activeCat === cat.id ? 'btn-primary' : ''}`}
              onClick={() => setActiveCat(cat.id)}
            >
              {t(cat.labelKey)}
            </button>
          ))}
        </div>

        <div className="cheatsheet-body">
          {currentCat.items.map((item) => (
            <div key={item.id} className="cheat-card">
              <div style={{ fontSize: 12, fontWeight: 600 }}>{t(item.titleKey)}</div>
              <pre className="cheat-code">{item.cmd}</pre>
              <div style={{ display: 'flex', gap: 6, justifyContent: 'flex-end' }}>
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => handleCopy(item.id, item.cmd)}
                >
                  {copiedId === item.id ? <Check size={12} /> : <Copy size={12} />}
                  <span>{copiedId === item.id ? t('cheatsheet.copied') : t('cheatsheet.copy')}</span>
                </button>
                <button
                  type="button"
                  className="btn btn-primary btn-sm"
                  onClick={() => onSendToTerminal(item.cmd)}
                >
                  <CornerDownLeft size={12} />
                  <span>{t('cheatsheet.paste')}</span>
                </button>
              </div>
            </div>
          ))}
        </div>
      </aside>
    );
  }
);

CheatSheetDrawer.displayName = 'CheatSheetDrawer';
