import React from 'react';
import { useTranslation } from 'react-i18next';
import { Activity, ArrowRight, Disc, Globe, Network, Server, Shield } from 'lucide-react';
import type { HealthSnapshot, PortForwardRule, RuntimeState, VmNetworkConfig } from '../lib/types';
import { formatBps } from '../lib/ipc';
import { DualSparkline } from './Sparkline';

interface NetworkMapProps {
  running: boolean;
  health: HealthSnapshot | null;
  portForwards: PortForwardRule[];
  rxHistory: number[];
  txHistory: number[];
  captureBusy: boolean;
  network?: VmNetworkConfig;
  runtime?: RuntimeState;
  onToggleCapture: () => void;
  onNavigatePorts: () => void;
}

export const NetworkMap: React.FC<NetworkMapProps> = React.memo(
  ({
    running,
    health,
    portForwards,
    rxHistory,
    txHistory,
    captureBusy,
    network,
    runtime,
    onToggleCapture,
    onNavigatePorts,
  }) => {
    const { t } = useTranslation();
    const captureActive = Boolean(health?.capture_active);
    const activeRules = portForwards.filter((r) => r.enabled).length;
    const primaryNic = health?.primary_interface || 'auto';
    const mode = (running ? runtime?.network_mode : undefined) ?? network?.mode ?? 'nat';
    const subnetCidr =
      mode === 'custom_lan'
        ? network?.subnet_cidr || '10.20.0.0/24'
        : network?.subnet_cidr || '10.0.2.0/24';
    const displayIp =
      mode === 'custom_lan'
        ? (running ? runtime?.lan_ip : undefined) || network?.guest_ip || '10.20.0.10'
        : (running ? runtime?.guest_ip : undefined) || network?.guest_ip || '10.0.2.15';
    const midTitle =
      mode === 'custom_lan'
        ? `LanHub (${network?.lan_segment || 'lab-net-1'})`
        : mode === 'sandbox'
        ? `${t('overview.topoSlirp')} (${t('settings.netIsolatedBadge')})`
        : t('overview.topoSlirp');
    const NetIcon = mode === 'sandbox' ? Shield : mode === 'custom_lan' ? Network : Globe;
    const badgeCls =
      mode === 'sandbox'
        ? 'net-mode-badge net-mode-sandbox'
        : mode === 'custom_lan'
        ? 'net-mode-badge net-mode-lan'
        : 'net-mode-badge net-mode-nat';
    const modeLabel =
      mode === 'sandbox'
        ? t('settings.netModeSandboxBadge')
        : mode === 'custom_lan'
        ? `${t('settings.netModeLanBadge')} (${network?.lan_segment || 'lab-net-1'})`
        : t('settings.netModeNatBadge');

    return (
      <section className="card">
        <div className="row-between" style={{ marginBottom: 14 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <Activity size={16} style={{ color: 'var(--accent-blue)' }} />
            <h2 className="section-label" style={{ margin: 0 }}>{t('overview.topoTitle')}</h2>
            <span className={badgeCls}>
              <NetIcon size={12} />
              <span>{modeLabel}</span>
            </span>
          </div>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            {running && (
              <button
                type="button"
                className={`btn btn-sm ${captureActive ? 'btn-danger-outline' : ''}`}
                onClick={onToggleCapture}
                disabled={captureBusy}
              >
                <Disc size={13} />
                <span>
                  {captureActive ? t('overview.stopCapture') : t('overview.captureOff')}
                </span>
              </button>
            )}
            <button type="button" className="btn btn-sm btn-ghost" onClick={onNavigatePorts}>
              <span>{t('nav.ports')} ({activeRules})</span>
            </button>
          </div>
        </div>

        <div className="topo-grid">
          <div className="topo-node">
            <div style={{ display: 'flex', alignItems: 'center', gap: 7, fontWeight: 600, fontSize: 13 }}>
              <Globe size={15} style={{ color: 'var(--accent-blue)' }} />
              <span>{t('overview.topoHost')}</span>
            </div>
            <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginTop: 6 }}>
              127.0.0.1 &rarr; DNAT ({activeRules})
            </div>
          </div>

          <div className={`topo-link${captureActive ? ' capturing' : ''}`}>
            <ArrowRight size={15} />
            <div className="topo-line" />
          </div>

          <div className="topo-node">
            <div style={{ display: 'flex', alignItems: 'center', gap: 7, fontWeight: 600, fontSize: 13 }}>
              <Activity size={15} style={{ color: 'var(--status-ok)' }} />
              <span>{midTitle}</span>
            </div>
            <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginTop: 6 }}>
              {running && health
                ? `RX ${formatBps(health.rx_bps)} · TX ${formatBps(health.tx_bps)}`
                : subnetCidr}
            </div>
            {running && rxHistory.length > 0 && (
              <div style={{ marginTop: 6 }}>
                <DualSparkline
                  primary={rxHistory}
                  secondary={txHistory}
                  primaryColor="var(--status-ok)"
                  secondaryColor="var(--accent-blue)"
                />
              </div>
            )}
          </div>

          <div className={`topo-link${captureActive ? ' capturing' : ''}`}>
            <ArrowRight size={15} />
            <div className="topo-line" />
          </div>

          <div className="topo-node">
            <div style={{ display: 'flex', alignItems: 'center', gap: 7, fontWeight: 600, fontSize: 13 }}>
              <Server size={15} style={{ color: 'var(--accent-blue)' }} />
              <span>{t('overview.topoGuest')}</span>
            </div>
            <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginTop: 6 }}>
              {primaryNic} &middot; {displayIp}
            </div>
          </div>
        </div>
      </section>
    );
  }
);

NetworkMap.displayName = 'NetworkMap';
