import { useCallback, useEffect, useRef, useState } from 'react';
import { ipc, isTauriRuntime } from '../lib/ipc';
import { reconcileSnapshot } from '../lib/snapshot';
import type { AppSnapshot } from '../lib/types';

export type PollInterval = number | ((snapshot: AppSnapshot | null) => number);

export const PUSH_ACTIVE_POLL_FLOOR_MS = 15_000;

export interface VmSnapshotState {
  snapshot: AppSnapshot | null;
  error: string | null;
  /** Fetch now. Concurrent callers share the in-flight request plus one trailing re-fetch. */
  refresh: () => Promise<void>;
}

/**
 * Sequential adaptive snapshot polling with Tauri push-channel reconciliation:
 * - inside Tauri, listens to `tinsley://snapshot` and reconciles strictly by higher `seq`;
 * - when `push_active` is true, polling fallback interval floor is 15000ms;
 * - the next poll is scheduled only after the previous one settles (no overlapping requests);
 * - polling pauses while `document.hidden` and refreshes immediately when the page is visible again;
 * - unchanged snapshots keep their identity (structural sharing) so the tree does not re-render.
 */
export function useVmSnapshot(intervalMsOrFn: PollInterval = 3000): VmSnapshotState {
  const [snapshot, setSnapshot] = useState<AppSnapshot | null>(null);
  const [error, setError] = useState<string | null>(null);
  const mountedRef = useRef(true);
  const inFlightRef = useRef<Promise<void> | null>(null);
  const pendingRef = useRef(false);
  const snapshotRef = useRef<AppSnapshot | null>(null);
  const maxSeqRef = useRef<number>(-1);
  const intervalRef = useRef<PollInterval>(intervalMsOrFn);
  intervalRef.current = intervalMsOrFn;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const applySnapshot = useCallback((next: AppSnapshot) => {
    if (!mountedRef.current) return;
    if (typeof next.seq === 'number') {
      if (next.seq <= maxSeqRef.current) return;
      maxSeqRef.current = next.seq;
    }
    const reconciled = reconcileSnapshot(snapshotRef.current, next);
    snapshotRef.current = reconciled;
    setSnapshot(reconciled);
    setError((prev) => (prev === null ? prev : null));
  }, []);

  const refresh = useCallback((): Promise<void> => {
    if (inFlightRef.current) {
      // A mutation finished while a poll was in flight: that response may predate the
      // mutation, so request exactly one trailing fetch and resolve after it.
      pendingRef.current = true;
      return inFlightRef.current;
    }
    const run = async () => {
      do {
        pendingRef.current = false;
        try {
          const next = await ipc.getSnapshot();
          if (!mountedRef.current) return;
          applySnapshot(next);
        } catch (err) {
          if (!mountedRef.current) return;
          const msg = err instanceof Error ? err.message : String(err);
          setError((prev) => (prev === msg ? prev : msg));
        }
      } while (pendingRef.current && mountedRef.current);
    };
    const promise = run().finally(() => {
      inFlightRef.current = null;
    });
    inFlightRef.current = promise;
    return promise;
  }, [applySnapshot]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;

    void import('@tauri-apps/api/event')
      .then(({ listen }) =>
        listen<AppSnapshot>('tinsley://snapshot', (evt) => {
          if (!disposed && evt.payload) {
            applySnapshot(evt.payload);
          }
        })
      )
      .then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(() => {
        // Fallback silently to polling if event listener setup fails.
      });

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [applySnapshot]);

  const fixedInterval = typeof intervalMsOrFn === 'number' ? intervalMsOrFn : null;

  useEffect(() => {
    let cancelled = false;
    let timer: number | undefined;
    let looping = false;

    const resolveDelay = () => {
      const raw =
        typeof intervalRef.current === 'function'
          ? intervalRef.current(snapshotRef.current)
          : intervalRef.current;
      const base = Math.max(250, raw);
      if (snapshotRef.current?.push_active) {
        return Math.max(PUSH_ACTIVE_POLL_FLOOR_MS, base);
      }
      return base;
    };

    const tick = async () => {
      timer = undefined;
      if (cancelled) return;
      if (document.hidden) {
        looping = false;
        return;
      }
      await refresh();
      if (cancelled || document.hidden) {
        looping = false;
        return;
      }
      timer = window.setTimeout(tick, resolveDelay());
    };

    const start = () => {
      if (looping) return;
      looping = true;
      void tick();
    };

    const onVisibility = () => {
      if (document.hidden) return;
      if (timer !== undefined) {
        window.clearTimeout(timer);
        timer = undefined;
        looping = false;
      }
      start();
    };

    start();
    document.addEventListener('visibilitychange', onVisibility);
    return () => {
      cancelled = true;
      if (timer !== undefined) window.clearTimeout(timer);
      document.removeEventListener('visibilitychange', onVisibility);
    };
  }, [refresh, fixedInterval]);

  return { snapshot, error, refresh };
}
