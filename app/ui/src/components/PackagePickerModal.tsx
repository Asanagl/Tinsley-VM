import React, { useEffect, useId, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import { Monitor, Plus, RotateCcw, Save, Search, X } from 'lucide-react';
import type { DistroId, PackageSearchItem, ToolkitId } from '../lib/types';
import { parsePackageInput } from '../lib/ipc';
import {
  getCategoriesForDistro,
  getCuratedToolsForDistro,
  resolveToolPackages,
  type ToolCategoryId,
} from '../lib/toolCatalog';

const MAX_PACKAGES = 128;
const ALL_TOOLKITS: ToolkitId[] = ['net_core', 'packet_sec', 'web_lab', 'dev_build', 'desktop'];

interface PackagePickerModalProps {
  open: boolean;
  distro: DistroId;
  title?: string;
  selectedPackages: string[];
  onChangePackages: (next: string[]) => void;
  installedPackages?: Set<string>;
  selectedToolkits?: ToolkitId[];
  onChangeToolkits?: (next: ToolkitId[]) => void;
  presetLabel?: string;
  presetCustomized?: boolean;
  onSavePreset?: (toolkits: ToolkitId[], packages: string[]) => void;
  onResetPreset?: () => void;
  onRepoSearch?: (query: string) => Promise<PackageSearchItem[]>;
  onClose: () => void;
}

export const PackagePickerModal: React.FC<PackagePickerModalProps> = React.memo(
  ({
    open,
    distro,
    title,
    selectedPackages,
    onChangePackages,
    installedPackages,
    selectedToolkits,
    onChangeToolkits,
    presetLabel,
    presetCustomized = false,
    onSavePreset,
    onResetPreset,
    onRepoSearch,
    onClose,
  }) => {
    const { t, i18n } = useTranslation();
    const isZh = i18n.language !== 'en-US';
    const titleId = useId();
    const searchInputRef = useRef<HTMLInputElement | null>(null);
    const pkgMgr = distro === 'centos_stream9' || distro === 'fedora42' ? 'dnf' : 'apt';

    const [activeCat, setActiveCat] = useState<'all' | ToolCategoryId>('all');
    const [filterText, setFilterText] = useState('');
    const [onlySelected, setOnlySelected] = useState(false);
    const [customInput, setCustomInput] = useState('');
    const [customError, setCustomError] = useState<string | null>(null);
    const [repoResults, setRepoResults] = useState<PackageSearchItem[] | null>(null);
    const [repoSearching, setRepoSearching] = useState(false);
    const [repoError, setRepoError] = useState<string | null>(null);

    useEffect(() => {
      if (!open) return;
      searchInputRef.current?.focus();
      const onKey = (e: KeyboardEvent) => {
        if (e.key === 'Escape') {
          e.preventDefault();
          onClose();
        }
      };
      document.addEventListener('keydown', onKey);
      return () => document.removeEventListener('keydown', onKey);
    }, [open, onClose]);

    useEffect(() => {
      if (!open) return;
      setActiveCat('all');
      setOnlySelected(false);
      setCustomError(null);
      setRepoError(null);
    }, [open, distro]);

    useEffect(() => {
      setRepoResults(null);
      setFilterText('');
      setCustomInput('');
      setRepoError(null);
      setCustomError(null);
    }, [distro]);

    const categories = useMemo(() => getCategoriesForDistro(distro), [distro]);
    const catalog = useMemo(() => getCuratedToolsForDistro(distro), [distro]);

    const curatedPkgSet = useMemo(() => {
      const s = new Set<string>();
      for (const entry of catalog) {
        for (const p of resolveToolPackages(entry, distro)) {
          s.add(p);
        }
      }
      return s;
    }, [catalog, distro]);

    const filteredTools = useMemo(() => {
      const q = filterText.trim().toLowerCase();
      return catalog.filter((entry) => {
        if (activeCat !== 'all' && entry.category !== activeCat) return false;
        const pkgs = resolveToolPackages(entry, distro);
        if (onlySelected && !pkgs.every((p) => selectedPackages.includes(p))) {
          return false;
        }
        if (!q) return true;
        return (
          entry.nameZh.toLowerCase().includes(q) ||
          entry.nameEn.toLowerCase().includes(q) ||
          entry.descZh.toLowerCase().includes(q) ||
          entry.descEn.toLowerCase().includes(q) ||
          pkgs.some((p) => p.toLowerCase().includes(q))
        );
      });
    }, [catalog, activeCat, filterText, onlySelected, selectedPackages, distro]);

    const extraCustomPackages = useMemo(
      () => selectedPackages.filter((p) => !curatedPkgSet.has(p)),
      [selectedPackages, curatedPkgSet]
    );

    if (!open) return null;

    const handleToggleTool = (pkgs: string[]) => {
      const allSelected = pkgs.every((p) => selectedPackages.includes(p));
      if (allSelected) {
        onChangePackages(selectedPackages.filter((p) => !pkgs.includes(p)));
      } else {
        const merged = Array.from(new Set([...selectedPackages, ...pkgs]));
        if (merged.length > MAX_PACKAGES) {
          setCustomError(t('pkgPicker.limitError', { max: MAX_PACKAGES }));
          return;
        }
        setCustomError(null);
        onChangePackages(merged);
      }
    };

    const handleToggleSinglePkg = (pkg: string) => {
      if (selectedPackages.includes(pkg)) {
        onChangePackages(selectedPackages.filter((p) => p !== pkg));
      } else {
        if (selectedPackages.length >= MAX_PACKAGES) {
          setCustomError(t('pkgPicker.limitError', { max: MAX_PACKAGES }));
          return;
        }
        setCustomError(null);
        onChangePackages([...selectedPackages, pkg]);
      }
    };

    const handleAddCustom = () => {
      const { valid, invalid } = parsePackageInput(customInput);
      if (invalid.length > 0) {
        setCustomError(t('wizard.customPkgInvalid', { names: invalid.join(', ') }));
        return;
      }
      if (valid.length === 0) return;
      const merged = Array.from(new Set([...selectedPackages, ...valid]));
      if (merged.length > MAX_PACKAGES) {
        setCustomError(t('pkgPicker.limitError', { max: MAX_PACKAGES }));
        return;
      }
      setCustomError(null);
      onChangePackages(merged);
      setCustomInput('');
    };

    const handleRepoSearchClick = async () => {
      if (!onRepoSearch) return;
      const q = filterText.trim();
      if (!q || repoSearching) return;
      setRepoSearching(true);
      setRepoError(null);
      try {
        const items = await onRepoSearch(q);
        setRepoResults(items);
      } catch (e) {
        setRepoError(e instanceof Error ? e.message : String(e));
      } finally {
        setRepoSearching(false);
      }
    };

    const handleToggleBaseKit = (kit: ToolkitId) => {
      if (!selectedToolkits || !onChangeToolkits) return;
      const next = selectedToolkits.includes(kit)
        ? selectedToolkits.filter((k) => k !== kit)
        : [...selectedToolkits, kit];
      onChangeToolkits(next);
    };

    const modalNode = (
      <div
        className="modal-backdrop"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        onClick={(e) => {
          if (e.target === e.currentTarget) {
            onClose();
          }
        }}
      >
        <div className="modal-panel pkg-picker-modal">
          <div className="pkg-picker-header">
            <div style={{ display: 'flex', alignItems: 'center', gap: 10, flexWrap: 'wrap', minWidth: 0 }}>
              <h3 id={titleId} className="modal-title" style={{ margin: 0 }}>
                {title || (presetLabel ? t('pkgPicker.editPresetTitle', { name: presetLabel }) : t('pkgPicker.title'))}
              </h3>
              <span className="tag-subtle font-mono-code">
                {t(`distro.${distro}`)} &middot; {pkgMgr}
              </span>
              {presetCustomized && (
                <span className="tag tag-warn">{t('preset.customizedBadge')}</span>
              )}
            </div>
            <button
              type="button"
              className="icon-btn square"
              aria-label={t('pkgPicker.closeBtn')}
              onClick={onClose}
            >
              <X size={16} />
            </button>
          </div>

          <div className="pkg-picker-controls">
            <div className="pkg-picker-search-row">
              <div style={{ position: 'relative', flex: 1, minWidth: 200 }}>
                <Search size={14} className="pkg-picker-search-icon" />
                <input
                  ref={searchInputRef}
                  type="text"
                  className="field-input pkg-picker-search-input"
                  value={filterText}
                  onChange={(e) => {
                    setFilterText(e.target.value);
                    setRepoError(null);
                  }}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' && onRepoSearch) {
                      e.preventDefault();
                      void handleRepoSearchClick();
                    }
                  }}
                  placeholder={onRepoSearch ? t('tools.searchPlaceholder') : t('pkgPicker.filterPlaceholder')}
                  aria-label={onRepoSearch ? t('tools.searchPlaceholder') : t('pkgPicker.filterPlaceholder')}
                />
              </div>
              {onRepoSearch && (
                <button
                  type="button"
                  className="btn btn-sm"
                  disabled={repoSearching || !filterText.trim()}
                  onClick={() => void handleRepoSearchClick()}
                >
                  <Search size={13} />
                  <span>{repoSearching ? t('tools.searching') : t('tools.searchBtn')}</span>
                </button>
              )}
              <button
                type="button"
                className={`btn btn-sm${onlySelected ? ' btn-primary' : ''}`}
                aria-pressed={onlySelected}
                onClick={() => setOnlySelected((v) => !v)}
              >
                {t('pkgPicker.onlySelected', { count: selectedPackages.length })}
              </button>
            </div>

            <div className="pkg-picker-add-row">
              <label className="sr-only" htmlFor="pkg-picker-custom-input">
                {t('wizard.customPkgLabel', { mgr: pkgMgr })}
              </label>
              <input
                id="pkg-picker-custom-input"
                type="text"
                className="field-input font-mono-code"
                style={{ flex: 1, minWidth: 180 }}
                value={customInput}
                onChange={(e) => {
                  setCustomInput(e.target.value);
                  setCustomError(null);
                }}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault();
                    handleAddCustom();
                  }
                }}
                placeholder={t('wizard.customPkgPlaceholder')}
                aria-label={t('wizard.customPkgLabel', { mgr: pkgMgr })}
              />
              <button type="button" className="btn btn-sm" onClick={handleAddCustom}>
                <Plus size={13} />
                <span>{t('wizard.customPkgAdd')}</span>
              </button>
            </div>

            {customError && (
              <div className="field-error" role="alert">
                {customError}
              </div>
            )}
            {repoError && (
              <div className="field-error" role="alert">
                {repoError}
              </div>
            )}

            {selectedToolkits && onChangeToolkits && (
              <div className="pkg-picker-kit-bar">
                <span className="pkg-picker-kit-label">{t('pkgPicker.baseToolkitsLabel')}</span>
                <div className="pkg-chip-grid">
                  {ALL_TOOLKITS.map((kit) => {
                    const active = selectedToolkits.includes(kit);
                    return (
                      <button
                        key={`kit-${kit}`}
                        type="button"
                        className={`pkg-chip${active ? ' selected' : ''}`}
                        aria-pressed={active}
                        onClick={() => handleToggleBaseKit(kit)}
                      >
                        {t(`toolkit.${kit}`)}
                      </button>
                    );
                  })}
                </div>
              </div>
            )}

            <div className="pkg-picker-tabs" role="tablist" aria-label={t('pkgPicker.categoriesLabel')}>
              <button
                type="button"
                role="tab"
                aria-selected={activeCat === 'all'}
                className={`pkg-picker-tab${activeCat === 'all' ? ' active' : ''}`}
                onClick={() => setActiveCat('all')}
              >
                {t('pkgPicker.catAll')}
              </button>
              {categories.map((cat) => (
                <button
                  key={cat.id}
                  type="button"
                  role="tab"
                  aria-selected={activeCat === cat.id}
                  className={`pkg-picker-tab${activeCat === cat.id ? ' active' : ''}`}
                  onClick={() => setActiveCat(cat.id)}
                >
                  {isZh ? cat.labelZh : cat.labelEn}
                </button>
              ))}
            </div>
          </div>

          <div className="pkg-picker-list">
            {repoResults !== null && (
              <div className="pkg-picker-repo-section">
                <div className="pkg-picker-section-title">
                  {t('pkgPicker.repoResultsTitle', { count: repoResults.length, mgr: pkgMgr })}
                </div>
                {repoResults.length === 0 ? (
                  <div className="pkg-picker-empty">{t('tools.searchEmpty')}</div>
                ) : (
                  repoResults.map((item) => {
                    const queued = selectedPackages.includes(item.name);
                    return (
                      <label
                        key={`repo-${item.name}`}
                        className={`pkg-picker-row${queued ? ' selected' : ''}${item.installed ? ' installed' : ''}`}
                      >
                        <input
                          type="checkbox"
                          checked={queued || item.installed}
                          disabled={item.installed}
                          onChange={() => handleToggleSinglePkg(item.name)}
                        />
                        <div className="pkg-picker-row-body">
                          <div className="pkg-picker-row-top">
                            <span className="font-mono-code pkg-picker-pkg-name">{item.name}</span>
                            {item.installed ? (
                              <span className="tag-subtle tag-ok">{t('tools.installed')}</span>
                            ) : (
                              <span className="tag-subtle">{pkgMgr}</span>
                            )}
                          </div>
                          <div className="pkg-picker-row-desc">{item.summary}</div>
                        </div>
                      </label>
                    );
                  })
                )}
              </div>
            )}

            {filteredTools.length === 0 ? (
              <div className="pkg-picker-empty">{t('pkgPicker.emptyFilter')}</div>
            ) : (
              filteredTools.map((entry) => {
                const pkgs = resolveToolPackages(entry, distro);
                const allInstalled =
                  Boolean(installedPackages && installedPackages.size > 0) &&
                  pkgs.every((p) => installedPackages!.has(p));
                const checked = !allInstalled && pkgs.every((p) => selectedPackages.includes(p));
                const catMeta = categories.find((c) => c.id === entry.category);
                return (
                  <label
                    key={entry.id}
                    className={`pkg-picker-row${checked ? ' selected' : ''}${allInstalled ? ' installed' : ''}`}
                  >
                    <input
                      type="checkbox"
                      checked={checked || allInstalled}
                      disabled={allInstalled}
                      onChange={() => handleToggleTool(pkgs)}
                    />
                    <div className="pkg-picker-row-body">
                      <div className="pkg-picker-row-top">
                        <span className="pkg-picker-row-title">
                          {entry.isDesktopEnv && (
                            <Monitor size={13} style={{ color: 'var(--accent-blue)', flexShrink: 0 }} />
                          )}
                          <span>{isZh ? entry.nameZh : entry.nameEn}</span>
                        </span>
                        <span className="font-mono-code pkg-picker-pkg-code">
                          {pkgs.join(', ')}
                        </span>
                        {allInstalled ? (
                          <span className="tag-subtle tag-ok">{t('tools.installed')}</span>
                        ) : (
                          catMeta && (
                            <span className="tag-subtle">
                              {isZh ? catMeta.labelZh : catMeta.labelEn}
                            </span>
                          )
                        )}
                      </div>
                      <div className="pkg-picker-row-desc">
                        {isZh ? entry.descZh : entry.descEn}
                      </div>
                    </div>
                  </label>
                );
              })
            )}
          </div>

          {extraCustomPackages.length > 0 && (
            <div className="pkg-picker-extra-strip">
              <span style={{ fontSize: 11, color: 'var(--text-secondary)', marginRight: 6 }}>
                {t('pkgPicker.manualLabel')}:
              </span>
              <div className="pkg-chip-grid">
                {extraCustomPackages.map((pkg) => (
                  <button
                    key={`extra-${pkg}`}
                    type="button"
                    className="pkg-chip font-mono-code selected"
                    aria-label={`${t('ports.deleteBtn')} ${pkg}`}
                    onClick={() => handleToggleSinglePkg(pkg)}
                  >
                    <span>{pkg}</span>
                    <X size={11} />
                  </button>
                ))}
              </div>
            </div>
          )}

          <div className="pkg-picker-footer">
            <div className="btn-group" style={{ flexWrap: 'wrap' }}>
              <span style={{ fontSize: 12, color: 'var(--text-secondary)' }}>
                {t('wizard.customPkgQueued', { count: selectedPackages.length })}
              </span>
              {selectedPackages.length > 0 && (
                <button
                  type="button"
                  className="btn btn-sm btn-ghost"
                  onClick={() => onChangePackages([])}
                >
                  {t('pkgPicker.clearBtn')}
                </button>
              )}
              {onResetPreset && presetCustomized && (
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={onResetPreset}
                >
                  <RotateCcw size={12} />
                  <span>{t('preset.resetBtn')}</span>
                </button>
              )}
              {onSavePreset && selectedToolkits && (
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => onSavePreset(selectedToolkits, selectedPackages)}
                >
                  <Save size={12} />
                  <span>{t('preset.saveBtn')}</span>
                </button>
              )}
            </div>
            <button type="button" className="btn btn-primary btn-sm" onClick={onClose}>
              {t('pkgPicker.doneBtn')}
            </button>
          </div>
        </div>
      </div>
    );

    return typeof document !== 'undefined' ? createPortal(modalNode, document.body) : modalNode;
  }
);

PackagePickerModal.displayName = 'PackagePickerModal';
