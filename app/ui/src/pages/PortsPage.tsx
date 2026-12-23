import React, { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Check, Copy, ExternalLink, Loader2, Plus, Power, Trash2 } from 'lucide-react';
import type { AppSnapshot, PortForwardRule, Protocol } from '../lib/types';
import { isValidPort } from '../lib/encoding';
import { ipc, makePresetRule } from '../lib/ipc';
import { useSafeTimeout } from '../hooks/useSafeTimeout';
import { useToast } from '../hooks/useToast';
import { ConfirmDialog } from '../components/ConfirmDialog';

interface PortsPageProps {
  snapshot: AppSnapshot;
  onRefresh: () => Promise<void>;
}

export const PortsPage: React.FC<PortsPageProps> = React.memo(({ snapshot, onRefresh }) => {
  const { t } = useTranslation();
  const toast = useToast();
  const { config, runtime, health } = snapshot;
  const running = runtime.state === 'Running';
  const { schedule } = useSafeTimeout();

  const [name, setName] = useState('Web Lab');
  const [protocol, setProtocol] = useState<Protocol>('tcp');
  const [hostPort, setHostPort] = useState('8081');
  const [guestPort, setGuestPort] = useState('80');
  const [bindAddr, setBindAddr] = useState<'127.0.0.1' | '0.0.0.0'>('127.0.0.1');

  const [pendingLanRule, setPendingLanRule] = useState<Omit<PortForwardRule, 'id'> | null>(null);
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const busy = busyKey !== null;
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [copiedId, setCopiedId] = useState<string | null>(null);

  const submitRule = async (rule: Omit<PortForwardRule, 'id'>, confirmLan: boolean) => {
    setBusyKey('add');
    setErrorMsg(null);
    try {
      await toast.track(
        t('toast.portAdding'),
        () => ipc.addPortForward(rule, confirmLan),
        {
          success: t('toast.portAdded', { host: rule.host_port, guest: rule.guest_port }),
        }
      );
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusyKey(null);
    }
  };

  const handleAdd = async (e: React.FormEvent) => {
    e.preventDefault();
    const hp = Number(hostPort);
    const gp = Number(guestPort);
    if (!isValidPort(hp) || !isValidPort(gp)) {
      const msg = t('ports.invalidPort');
      setErrorMsg(msg);
      toast.error(msg);
      return;
    }
    const rule: Omit<PortForwardRule, 'id'> = {
      name: name.trim() || `${protocol.toUpperCase()} ${gp}`,
      protocol,
      bind_addr: bindAddr,
      host_port: hp,
      guest_port: gp,
      auto_detected: false,
      enabled: true,
    };
    if (bindAddr === '0.0.0.0') {
      setPendingLanRule(rule);
      return;
    }
    await submitRule(rule, false);
  };

  const handlePreset = (preset: 'http' | 'https' | 'ssh' | 'netcat') => {
    const r = makePresetRule(preset);
    setName(r.name);
    setProtocol(r.protocol);
    setHostPort(String(r.host_port));
    setGuestPort(String(r.guest_port));
    setBindAddr('127.0.0.1');
  };

  const handleToggle = async (rule: PortForwardRule) => {
    const enabling = !rule.enabled;
    setBusyKey(`toggle-${rule.id}`);
    setErrorMsg(null);
    try {
      await toast.track(
        enabling ? t('toast.portEnabling') : t('toast.portDisabling'),
        () => ipc.togglePortForward(rule.id, enabling),
        {
          success: enabling
            ? t('toast.portEnabled', { host: rule.host_port, guest: rule.guest_port })
            : t('toast.portDisabled', { host: rule.host_port, guest: rule.guest_port }),
        }
      );
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusyKey(null);
    }
  };

  const handleDelete = async (id: string) => {
    setBusyKey(`delete-${id}`);
    setErrorMsg(null);
    try {
      await toast.track(
        t('toast.portRemoving'),
        () => ipc.removePortForward(id),
        {
          success: t('toast.portRemoved'),
        }
      );
      await onRefresh();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setBusyKey(null);
    }
  };

  const handleCopy = async (rule: PortForwardRule) => {
    const host = rule.bind_addr === '0.0.0.0' || !rule.bind_addr ? '127.0.0.1' : rule.bind_addr;
    const addr = `${host}:${rule.host_port}`;
    await navigator.clipboard?.writeText(addr).catch(() => {});
    setCopiedId(rule.id);
    toast.success(t('toast.portCopied', { addr }));
    schedule(() => setCopiedId(null), 1400);
  };

  const handleOpenUrl = async (rule: PortForwardRule) => {
    const host =
      !rule.bind_addr || rule.bind_addr === '0.0.0.0' || rule.bind_addr === 'localhost'
        ? '127.0.0.1'
        : rule.bind_addr;
    const scheme = rule.guest_port === 443 || rule.host_port === 8443 ? 'https' : 'http';
    const url = `${scheme}://${host}:${rule.host_port}`;
    try {
      await ipc.openUrl(url);
      toast.info(t('toast.portOpened', { url }));
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      setErrorMsg(msg);
      toast.error(t('toast.actionFailed', { msg }));
    }
  };

  return (
    <div className="section-gap">
      <div className="page-header">
        <h1 className="page-title">{t('ports.title')}</h1>
        <div className="btn-group">
          <button type="button" className="btn btn-sm" onClick={() => handlePreset('http')}>
            HTTP 8080:80
          </button>
          <button type="button" className="btn btn-sm" onClick={() => handlePreset('https')}>
            HTTPS 8443:443
          </button>
          <button type="button" className="btn btn-sm" onClick={() => handlePreset('ssh')}>
            SSH 2222:22
          </button>
          <button type="button" className="btn btn-sm" onClick={() => handlePreset('netcat')}>
            NC 9000:9000
          </button>
        </div>
      </div>

      {errorMsg && (
        <div className="notice-banner error" role="alert">
          {errorMsg}
        </div>
      )}

      <section className="card">
        <div className="row-between" style={{ marginBottom: 12 }}>
          <h2 className="section-label" style={{ margin: 0 }}>{t('ports.addTitle')}</h2>
        </div>
        <form onSubmit={handleAdd} noValidate className="two-col" style={{ alignItems: 'end', gap: 12 }}>
          <div>
            <label className="field-label" htmlFor="pf-name">
              {t('ports.ruleName')}
            </label>
            <input
              id="pf-name"
              type="text"
              className="field-input"
              value={name}
              onChange={(e) => setName(e.target.value)}
            />
          </div>
          <div>
            <label className="field-label" htmlFor="pf-proto">
              {t('ports.protocol')}
            </label>
            <select
              id="pf-proto"
              className="field-select"
              value={protocol}
              onChange={(e) => setProtocol(e.target.value as Protocol)}
            >
              <option value="tcp">TCP</option>
              <option value="udp">UDP</option>
            </select>
          </div>
          <div style={{ display: 'flex', gap: 8 }}>
            <div style={{ flex: 1 }}>
              <label className="field-label" htmlFor="pf-host">
                {t('ports.hostPort')}
              </label>
              <input
                id="pf-host"
                type="number"
                min={1}
                max={65535}
                className="field-input font-mono-code"
                value={hostPort}
                onChange={(e) => setHostPort(e.target.value)}
              />
            </div>
            <div style={{ flex: 1 }}>
              <label className="field-label" htmlFor="pf-guest">
                {t('ports.guestPort')}
              </label>
              <input
                id="pf-guest"
                type="number"
                min={1}
                max={65535}
                className="field-input font-mono-code"
                value={guestPort}
                onChange={(e) => setGuestPort(e.target.value)}
              />
            </div>
          </div>
          <div style={{ display: 'flex', gap: 8, alignItems: 'end' }}>
            <div style={{ flex: 1 }}>
              <label className="field-label" htmlFor="pf-bind">
                {t('ports.bindScope')}
              </label>
              <select
                id="pf-bind"
                className="field-select"
                value={bindAddr}
                onChange={(e) => setBindAddr(e.target.value as '127.0.0.1' | '0.0.0.0')}
              >
                <option value="127.0.0.1">{t('ports.bindLocal')}</option>
                <option value="0.0.0.0">{t('ports.bindLan')}</option>
              </select>
            </div>
            <button type="submit" className="btn btn-primary" disabled={busy}>
              {busyKey === 'add' ? <Loader2 size={14} className="spin-icon" /> : <Plus size={14} />}
              <span>{t('ports.addBtn')}</span>
            </button>
          </div>
        </form>
      </section>

      <section className="card table-card">
        <div className="row-between" style={{ padding: '14px 18px', borderBottom: '1px solid var(--border)' }}>
          <h2 className="section-label" style={{ margin: 0 }}>{t('ports.rulesTitle')}</h2>
        </div>
        {config.port_forwards.length === 0 ? (
          <div style={{ padding: 18, fontSize: 13, color: 'var(--text-muted)' }}>{t('ports.noRules')}</div>
        ) : (
          <div className="table-scroll">
            <table className="clean-table">
              <thead>
                <tr>
                  <th>{t('ports.colName')}</th>
                  <th>{t('ports.colProto')}</th>
                  <th>{t('ports.colMapping')}</th>
                  <th>{t('ports.colBind')}</th>
                  <th>{t('ports.colStatus')}</th>
                  <th>{t('ports.colAction')}</th>
                </tr>
              </thead>
              <tbody>
                {config.port_forwards.map((rule) => (
                  <tr key={rule.id}>
                    <td style={{ fontWeight: 500 }}>{rule.name}</td>
                    <td>
                      <span className="tag-subtle font-mono-code">{rule.protocol.toUpperCase()}</span>
                    </td>
                    <td className="font-mono-code">
                      {rule.host_port} &rarr; {rule.guest_port}
                    </td>
                    <td className="font-mono-code">{rule.bind_addr}</td>
                    <td>
                      <span className={`tag-subtle ${rule.enabled ? 'tag-ok' : ''}`}>
                        {rule.enabled ? t('ports.enabled') : t('ports.disabled')}
                      </span>
                    </td>
                    <td>
                      <div className="btn-group">
                        <button
                          type="button"
                          className="btn btn-sm"
                          disabled={busy}
                          onClick={() => handleToggle(rule)}
                        >
                          {busyKey === `toggle-${rule.id}` ? (
                            <Loader2 size={13} className="spin-icon" />
                          ) : (
                            <Power size={13} />
                          )}
                          <span>{rule.enabled ? t('ports.toggleOff') : t('ports.toggleOn')}</span>
                        </button>
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={() => handleCopy(rule)}
                        >
                          {copiedId === rule.id ? <Check size={13} /> : <Copy size={13} />}
                          <span>{copiedId === rule.id ? t('wizard.copied') : t('ports.copyAddr')}</span>
                        </button>
                        {rule.enabled && rule.protocol === 'tcp' && rule.guest_port !== 22 && (
                          <button
                            type="button"
                            className="btn btn-sm"
                            onClick={() => handleOpenUrl(rule)}
                          >
                            <ExternalLink size={13} />
                            <span>{t('ports.openUrl')}</span>
                          </button>
                        )}
                        <button
                          type="button"
                          className="btn btn-danger-outline btn-sm"
                          disabled={busy}
                          onClick={() => handleDelete(rule.id)}
                          aria-label={t('ports.deleteBtn')}
                        >
                          {busyKey === `delete-${rule.id}` ? (
                            <Loader2 size={13} className="spin-icon" />
                          ) : (
                            <Trash2 size={13} />
                          )}
                        </button>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>

      <section className="card">
        <div className="row-between" style={{ marginBottom: 12 }}>
          <h2 className="section-label" style={{ margin: 0 }}>{t('ports.detectedTitle')}</h2>
        </div>
        {!running || !health || health.listening_ports.length === 0 ? (
          <div style={{ fontSize: 13, color: 'var(--text-muted)' }}>{t('ports.noDetected')}</div>
        ) : (
          <div className="divider-list">
            {health.listening_ports.map((lp, idx) => {
              const exists = config.port_forwards.some(
                (r) => r.protocol === lp.protocol && r.guest_port === lp.port
              );
              return (
                <div key={`${lp.protocol}-${lp.port}-${idx}`} className="divider-row">
                  <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
                    <span className="tag-subtle font-mono-code">{lp.protocol.toUpperCase()}</span>
                    <span className="font-mono-code" style={{ fontWeight: 600 }}>
                      :{lp.port}
                    </span>
                    <span style={{ fontSize: 13, color: 'var(--text-secondary)' }}>
                      {lp.process_name}
                    </span>
                  </div>
                  <button
                    type="button"
                    className="btn btn-sm"
                    disabled={busy || exists}
                    onClick={() =>
                      submitRule(
                        {
                          name: lp.process_name || `${lp.protocol}-${lp.port}`,
                          protocol: lp.protocol,
                          bind_addr: '127.0.0.1',
                          host_port: lp.port < 1024 ? lp.port + 10000 : lp.port,
                          guest_port: lp.port,
                          auto_detected: true,
                          enabled: true,
                        },
                        false
                      )
                    }
                  >
                    <Plus size={13} />
                    <span>{t('ports.quickForward')}</span>
                  </button>
                </div>
              );
            })}
          </div>
        )}
      </section>

      <ConfirmDialog
        open={pendingLanRule !== null}
        title={t('ports.lanConfirmTitle')}
        description={t('ports.lanConfirmDesc', { port: pendingLanRule?.host_port ?? '' })}
        confirmLabel={t('dialog.confirm')}
        cancelLabel={t('dialog.cancel')}
        tone="warn"
        busy={busy}
        onCancel={() => setPendingLanRule(null)}
        onConfirm={() => {
          const r = pendingLanRule;
          setPendingLanRule(null);
          if (r) {
            void submitRule(r, true);
          }
        }}
      />
    </div>
  );
});

PortsPage.displayName = 'PortsPage';
