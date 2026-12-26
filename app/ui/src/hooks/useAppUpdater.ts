import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { ipc } from '../lib/ipc';
import type { AppSnapshot, UpdateCheckResult, UpdateProgressEvent } from '../lib/types';
import type { PageId } from '../components/Sidebar';

export interface AppUpdaterState {
  result: UpdateCheckResult | null;
  checking: boolean;
  installing: boolean;
  progress: UpdateProgressEvent | null;
  error: string | null;
  promptOpen: boolean;
  hasAvailableUpdate: boolean;
  checkNow: (opts?: { includePrereleases?: boolean; silent?: boolean }) => Promise<UpdateCheckResult | null>;
  installNow: () => Promise<boolean>;
  openPrompt: () => void;
  dismissPrompt: () => void;
  skipVersion: (version: string) => Promise<void>;
  clearSkippedVersion: () => Promise<void>;
}

const AUTO_CHECK_DELAY_MS = 1500;

export function useAppUpdater(
  snapshot: AppSnapshot | null,
  currentPage: PageId,
  refreshSnapshot: () => Promise<void>
): AppUpdaterState {
  const [result, setResult] = useState<UpdateCheckResult | null>(null);
  const [checking, setChecking] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [progress, setProgress] = useState<UpdateProgressEvent | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [promptOpen, setPromptOpen] = useState(false);

  const didAutoCheckRef = useRef(false);
  const mountedRef = useRef(true);
  const currentPageRef = useRef<PageId>(currentPage);
  currentPageRef.current = currentPage;
  const skippedRef = useRef<string>(snapshot?.config.skipped_update_version ?? '');
  skippedRef.current = snapshot?.config.skipped_update_version ?? '';
  const autoCheckEnabledRef = useRef<boolean>(snapshot?.config.auto_check_updates !== false);
  autoCheckEnabledRef.current = snapshot?.config.auto_check_updates !== false;
  const includePrereleasesRef = useRef<boolean>(
    snapshot?.config.update_include_prereleases ?? false
  );
  includePrereleasesRef.current = snapshot?.config.update_include_prereleases ?? false;
  const hasSnapshot = snapshot !== null;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const checkNow = useCallback(
    async (opts?: {
      includePrereleases?: boolean;
      silent?: boolean;
    }): Promise<UpdateCheckResult | null> => {
      const silent = opts?.silent === true;
      if (!silent) {
        setChecking(true);
        setError(null);
        setProgress(null);
      }
      try {
        const res = await ipc.checkForUpdate({
          includePrereleases: opts?.includePrereleases,
        });
        if (!mountedRef.current) return null;
        if (silent && res.status === 'error') {
          return res;
        }
        setResult(res);
        if (
          silent &&
          res.status === 'available' &&
          res.latest_version &&
          res.latest_version !== skippedRef.current &&
          currentPageRef.current !== 'settings'
        ) {
          setPromptOpen(true);
        }
        return res;
      } catch (e) {
        if (!mountedRef.current) return null;
        if (!silent) {
          setError(e instanceof Error ? e.message : String(e));
        }
        return null;
      } finally {
        if (mountedRef.current && !silent) {
          setChecking(false);
        }
      }
    },
    []
  );

  // One-shot silent background update check shortly after initial snapshot loads.
  // Depends only on `hasSnapshot` so telemetry polling updates never cancel the timer.
  useEffect(() => {
    if (!hasSnapshot || didAutoCheckRef.current) return;
    didAutoCheckRef.current = true;
    if (!autoCheckEnabledRef.current) return;
    const timer = window.setTimeout(() => {
      if (!autoCheckEnabledRef.current) return;
      void checkNow({ includePrereleases: includePrereleasesRef.current, silent: true });
    }, AUTO_CHECK_DELAY_MS);
    return () => {
      window.clearTimeout(timer);
    };
  }, [hasSnapshot, checkNow]);

  const installNow = useCallback(async (): Promise<boolean> => {
    setInstalling(true);
    setError(null);
    setProgress({ phase: 'downloading', downloaded_bytes: 0, total_bytes: result?.asset_size ?? null });
    try {
      await ipc.installUpdate((p) => {
        if (mountedRef.current) {
          setProgress(p);
        }
      });
      if (mountedRef.current) {
        setProgress({ phase: 'done', downloaded_bytes: 1, total_bytes: 1 });
      }
      return true;
    } catch (e) {
      if (mountedRef.current) {
        setError(e instanceof Error ? e.message : String(e));
        setProgress(null);
      }
      return false;
    } finally {
      if (mountedRef.current) {
        setInstalling(false);
      }
    }
  }, [result?.asset_size]);

  const openPrompt = useCallback(() => setPromptOpen(true), []);
  const dismissPrompt = useCallback(() => {
    if (!installing) {
      setPromptOpen(false);
    }
  }, [installing]);

  const skipVersion = useCallback(
    async (version: string) => {
      try {
        await ipc.updateUpdateSettings({ skipped_update_version: version });
        if (mountedRef.current) {
          setPromptOpen(false);
        }
        await refreshSnapshot();
      } catch (e) {
        if (mountedRef.current) {
          setError(e instanceof Error ? e.message : String(e));
        }
      }
    },
    [refreshSnapshot]
  );

  const clearSkippedVersion = useCallback(async () => {
    try {
      await ipc.updateUpdateSettings({ skipped_update_version: '' });
      await refreshSnapshot();
    } catch (e) {
      if (mountedRef.current) {
        setError(e instanceof Error ? e.message : String(e));
      }
    }
  }, [refreshSnapshot]);

  const skippedVersion = snapshot?.config.skipped_update_version ?? '';
  const hasAvailableUpdate = Boolean(
    result?.status === 'available' &&
      result.latest_version &&
      result.latest_version !== skippedVersion
  );

  return useMemo(
    () => ({
      result,
      checking,
      installing,
      progress,
      error,
      promptOpen,
      hasAvailableUpdate,
      checkNow,
      installNow,
      openPrompt,
      dismissPrompt,
      skipVersion,
      clearSkippedVersion,
    }),
    [
      result,
      checking,
      installing,
      progress,
      error,
      promptOpen,
      hasAvailableUpdate,
      checkNow,
      installNow,
      openPrompt,
      dismissPrompt,
      skipVersion,
      clearSkippedVersion,
    ]
  );
}
