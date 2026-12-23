import React from 'react';
import { useTranslation } from 'react-i18next';
import { Cpu, HardDrive, RefreshCw, Zap } from 'lucide-react';
import type { AccelMode, BalloonState, BootMode, HealthSnapshot, HostMetrics } from '../lib/types';
import { formatUptime } from '../lib/ipc';
import { Sparkline } from './Sparkline';

interface HostFootprintCardProps {
  host: HostMetrics | null | undefined;
  running: boolean;
  health: HealthSnapshot | null;
  balloon?: BalloonState | null;
  memoryMb: number;
  accel?: AccelMode;
  bootMode?: BootMode | null;
  cpuHistory: number[];
  ramHistory: number[];
}

type LoadTier = 'ok' | 'warn' | 'high';

function getTier(pct: number, warnAt: number, highAt: number): LoadTier {
  if (pct > highAt) return 'high';
  if (pct >= warnAt) return 'warn';
  return 'ok';
}

function tierClass(tier: LoadTier): 'tier-ok' | 'tier-warn' | 'tier-high' {
  if (tier === 'high') return 'tier-high';
  if (tier === 'warn') return 'tier-warn';
  return 'tier-ok';
}

const TIER_RANK: Record<LoadTier, number> = { ok: 0, warn: 1, high: 2 };

/**
 * Unified Host Resource Manager card combining Windows host CPU/RAM formula
 * breakdowns (System + QEMU = Total with dynamic traffic-light coloring) and
 * the hairline-divided 4-metric Guest VM internal resource panel.
 */
export const HostFootprintCard: React.FC<HostFootprintCardProps> = React.memo(
  ({ host, running, health, balloon, memoryMb, accel, bootMode, cpuHistory, ramHistory }) => {
    const { t } = useTranslation();

    let hostSection: React.ReactNode = null;
    let overallBadge: React.ReactNode = null;

    if (host) {
      const totalCpu = Math.min(100, Math.max(0, host.cpu_total_percent));
      const qemuCpu = Math.min(totalCpu, Math.max(0, host.qemu_cpu_percent));
      const otherCpu = Math.max(0, totalCpu - qemuCpu);
      const cpuTier = getTier(totalCpu, 50, 75);
      const cpuTierCls = tierClass(cpuTier);

      const cpuSum = otherCpu + qemuCpu;
      const cpuScale = cpuSum > 100 ? 100 / cpuSum : 1;

      const ramTotalMb = Math.max(1, host.ram_total_mb);
      const ramUsedMb = Math.min(ramTotalMb, Math.max(0, host.ram_used_mb));
      const qemuRamMb = Math.min(ramUsedMb, Math.max(0, host.qemu_ram_mb));
      const otherRamMb = Math.max(0, ramUsedMb - qemuRamMb);

      const ramTotalGb = ramTotalMb / 1024;
      const ramUsedGb = ramUsedMb / 1024;
      const qemuRamGb = qemuRamMb / 1024;
      const otherRamGb = otherRamMb / 1024;
      const ramFreeGb = Math.max(0, ramTotalGb - ramUsedGb);

      const hostRamPct = Math.round((ramUsedMb / ramTotalMb) * 100);
      const ramTier = getTier(hostRamPct, 60, 80);
      const ramTierCls = tierClass(ramTier);

      const ramSumMb = otherRamMb + qemuRamMb;
      const ramScale = ramSumMb > ramTotalMb ? ramTotalMb / ramSumMb : 1;

      const overallTier = TIER_RANK[cpuTier] >= TIER_RANK[ramTier] ? cpuTier : ramTier;
      const overallTierCls = tierClass(overallTier);
      const overallLabel =
        overallTier === 'high'
          ? t('overview.loadHigh')
          : overallTier === 'warn'
          ? t('overview.loadMid')
          : t('overview.loadLight');

      overallBadge = <span className={`load-badge ${overallTierCls}`}>{overallLabel}</span>;

      hostSection = (
        <div className="res-grid">
          {/* Host CPU */}
          <div className="res-col">
            <div className="host-head">
              <span className="host-head-label">
                {t('overview.hostCpu')}{' '}
                <span className="host-head-spec">
                  ({host.logical_cores} {t('overview.threads')})
                </span>
              </span>
              <div className="host-formula mono" aria-label="CPU formula">
                <span className="formula-sys">{otherCpu.toFixed(1)}%</span>
                <span className="formula-op">+</span>
                <span className="formula-qemu-cpu">{qemuCpu.toFixed(1)}%</span>
                <span className="formula-op">=</span>
                <span className={`formula-total ${cpuTierCls}`}>{totalCpu.toFixed(1)}%</span>
              </div>
            </div>

            <div className="res-bar-track" role="presentation">
              <div
                className="res-bar-seg seg-sys"
                style={{ width: `${(otherCpu * cpuScale).toFixed(2)}%` }}
              />
              <div
                className="res-bar-seg seg-qemu-cpu"
                style={{ width: `${(qemuCpu * cpuScale).toFixed(2)}%` }}
              />
            </div>

            <div className="host-legend">
              <span className="legend-item">
                <span className="legend-swatch seg-sys" />
                {t('overview.sysShare')} {otherCpu.toFixed(1)}%
              </span>
              <span className="legend-item">
                <span className="legend-swatch seg-qemu-cpu" />
                <span className="legend-qemu-cpu">
                  {t('overview.qemuShare')}: {qemuCpu.toFixed(1)}%
                </span>
              </span>
              <span className="legend-item">
                <span className={`legend-swatch ${cpuTierCls}`} />
                {t('overview.totalLoad')} {totalCpu.toFixed(1)}%
              </span>
            </div>
          </div>

          {/* Host RAM */}
          <div className="res-col">
            <div className="host-head">
              <span className="host-head-label">
                {t('overview.hostRam')}{' '}
                <span className="host-head-spec">({ramTotalGb.toFixed(0)} GB)</span>
              </span>
              <div className="host-formula mono" aria-label="RAM formula">
                <span className="formula-sys">{otherRamGb.toFixed(1)} GB</span>
                <span className="formula-op">+</span>
                <span className="formula-qemu-mem">{qemuRamGb.toFixed(1)} GB</span>
                <span className="formula-op">=</span>
                <span className={`formula-total ${ramTierCls}`}>
                  {ramUsedGb.toFixed(1)} GB
                  <span className="formula-pct-sub">({hostRamPct}%)</span>
                </span>
              </div>
            </div>

            <div className="res-bar-track" role="presentation">
              <div
                className="res-bar-seg seg-sys"
                style={{ width: `${((otherRamMb * ramScale) / ramTotalMb * 100).toFixed(2)}%` }}
              />
              <div
                className="res-bar-seg seg-qemu-mem"
                style={{ width: `${((qemuRamMb * ramScale) / ramTotalMb * 100).toFixed(2)}%` }}
              />
            </div>

            <div className="host-legend">
              <span className="legend-item">
                <span className="legend-swatch seg-sys" />
                {t('overview.sysShare')} {otherRamGb.toFixed(1)} GB
              </span>
              <span className="legend-item">
                <span className="legend-swatch seg-qemu-mem" />
                <span className="legend-qemu-mem">
                  {t('overview.qemuShare')}: {qemuRamGb.toFixed(2)} GB
                </span>
              </span>
              <span className="legend-free mono">
                {t('overview.freeShare')} {ramFreeGb.toFixed(1)} GB
              </span>
            </div>
          </div>
        </div>
      );
    }

    const bootLabel =
      bootMode === 'direct' ? 'Direct' : bootMode === 'firmware' ? 'Firmware' : null;
    const uptimeSub = running
      ? [accel ? accel.toUpperCase() : null, bootLabel].filter(Boolean).join(' · ')
      : null;

    return (
      <section className="card res-card" aria-label={t('overview.hostTitle')}>
        <div className="res-header">
          <h2 className="res-title">{t('overview.hostTitle')}</h2>
          {overallBadge}
        </div>

        {hostSection}

        <div className="vm-section">
          <div className="vm-section-head">
            <span className="vm-section-title">
              <Cpu size={13} />
              <span>{t('overview.guestSectionTitle')}</span>
            </span>
          </div>

          <div className="vm-grid">
            <div className="vm-cell">
              <div className="vm-cell-top">
                <span>{t('overview.cpu')}</span>
                <Cpu size={14} />
              </div>
              <div className="vm-cell-val">
                {running && health ? `${health.cpu_percent.toFixed(1)}%` : '--'}
              </div>
              {running && (
                <Sparkline values={cpuHistory} maxVal={100} color="var(--seg-qemu-cpu)" />
              )}
            </div>

            <div className="vm-cell">
              <div className="vm-cell-top">
                <span>{t('overview.memory')}</span>
                <Zap size={14} />
              </div>
              <div className="vm-cell-val compact">
                {running && health
                  ? `${health.ram_used_mb} / ${health.ram_total_mb} MB`
                  : `${memoryMb} MB`}
              </div>
              {running && balloon && balloon.reclaimed_mb >= 64 && (
                <div className="vm-cell-sub">
                  {t('overview.reclaimedMem', {
                    gb: (balloon.reclaimed_mb / 1024).toFixed(1),
                  })}
                </div>
              )}
              {running && (
                <Sparkline
                  values={ramHistory}
                  maxVal={health?.ram_total_mb ?? memoryMb}
                  color="var(--seg-qemu-mem)"
                />
              )}
            </div>

            <div className="vm-cell">
              <div className="vm-cell-top">
                <span>{t('overview.disk')}</span>
                <HardDrive size={14} />
              </div>
              <div className="vm-cell-val compact">
                {running && health
                  ? `${health.disk_used_gb.toFixed(1)} / ${health.disk_total_gb.toFixed(0)} GB`
                  : '--'}
              </div>
              {running && health && (
                <div className="vm-cell-sub">{t('overview.rootfsSub')}</div>
              )}
            </div>

            <div className="vm-cell">
              <div className="vm-cell-top">
                <span>{t('overview.uptime')}</span>
                <RefreshCw size={14} />
              </div>
              <div className="vm-cell-val compact">
                {running && health ? formatUptime(health.uptime_secs) : '--'}
              </div>
              {uptimeSub && <div className="vm-cell-sub">{uptimeSub}</div>}
            </div>
          </div>
        </div>
      </section>
    );
  }
);

HostFootprintCard.displayName = 'HostFootprintCard';
