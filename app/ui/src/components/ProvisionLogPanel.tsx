import React, { useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Check, Copy, RefreshCw } from 'lucide-react';
import { useSafeTimeout } from '../hooks/useSafeTimeout';

export interface LogLineEntry {
  id: number;
  source: 'host' | 'guest' | 'serial' | string;
  text: string;
}

interface ProvisionLogPanelProps {
  title?: string;
  entries: LogLineEntry[];
  showFilters?: boolean;
  onReload?: () => void | Promise<void>;
  reloading?: boolean;
}

type SourceFilter = 'all' | 'host' | 'guest' | 'serial';

function sourceBadgeClass(source: string): string {
  if (source === 'host') return 'log-src log-src-host';
  if (source === 'guest') return 'log-src log-src-guest';
  return 'log-src log-src-serial';
}

export const ProvisionLogPanel: React.FC<ProvisionLogPanelProps> = React.memo(
  ({ title, entries, showFilters = true, onReload, reloading = false }) => {
    const { t } = useTranslation();
    const [filter, setFilter] = useState<SourceFilter>('all');
    const [autoScroll, setAutoScroll] = useState(true);
    const [copied, setCopied] = useState(false);
    const viewportRef = useRef<HTMLDivElement | null>(null);
    const { schedule } = useSafeTimeout();

    const filtered = useMemo(() => {
      if (filter === 'all') return entries;
      return entries.filter((e) => e.source === filter);
    }, [entries, filter]);

    useEffect(() => {
      if (autoScroll && viewportRef.current) {
        viewportRef.current.scrollTop = viewportRef.current.scrollHeight;
      }
    }, [filtered.length, autoScroll]);

    const handleCopy = async () => {
      const payload = filtered.map((e) => `[${e.source}] ${e.text}`).join('\n');
      await navigator.clipboard?.writeText(payload).catch(() => {});
      setCopied(true);
      schedule(() => setCopied(false), 1500);
    };

    const filters: { id: SourceFilter; label: string }[] = [
      { id: 'all', label: t('logs.filterAll') },
      { id: 'host', label: t('logs.filterHost') },
      { id: 'guest', label: t('logs.filterGuest') },
      { id: 'serial', label: t('logs.filterSerial') },
    ];

    return (
      <div className="log-panel">
        <div className="log-toolbar">
          <div className="log-toolbar-left">
            <span className="log-title">{title ?? t('logs.title')}</span>
            <span className="tag-subtle tabular-nums">
              {t('logs.linesCount', { count: filtered.length })}
            </span>
            {showFilters && (
              <div className="log-filters" role="group" aria-label={title ?? t('logs.title')}>
                {filters.map((f) => (
                  <button
                    key={f.id}
                    type="button"
                    className={`log-filter-btn${filter === f.id ? ' active' : ''}`}
                    onClick={() => setFilter(f.id)}
                  >
                    {f.label}
                  </button>
                ))}
              </div>
            )}
          </div>

          <div className="log-toolbar-right">
            <button
              type="button"
              className={`log-follow-btn${autoScroll ? ' active' : ''}`}
              aria-pressed={autoScroll}
              onClick={() => setAutoScroll((v) => !v)}
            >
              <span className="log-follow-dot" />
              <span>{t('logs.autoScroll')}</span>
            </button>
            {onReload && (
              <button
                type="button"
                className="btn btn-xs"
                disabled={reloading}
                onClick={() => void onReload()}
              >
                <RefreshCw size={11} />
                <span>{t('logs.loadLast')}</span>
              </button>
            )}
            <button
              type="button"
              className="btn btn-xs"
              disabled={filtered.length === 0}
              onClick={() => void handleCopy()}
            >
              {copied ? <Check size={11} /> : <Copy size={11} />}
              <span>{copied ? t('logs.copied') : t('logs.copyAll')}</span>
            </button>
          </div>
        </div>

        <div ref={viewportRef} className="log-viewport font-mono-code" role="log" aria-live="polite">
          {filtered.length === 0 ? (
            <div className="log-empty">{t('logs.empty')}</div>
          ) : (
            filtered.map((entry) => (
              <div key={entry.id} className="log-row">
                <span className={sourceBadgeClass(entry.source)}>
                  {entry.source.toUpperCase()}
                </span>
                <span className="log-line">{entry.text}</span>
              </div>
            ))
          )}
        </div>
      </div>
    );
  }
);

ProvisionLogPanel.displayName = 'ProvisionLogPanel';
