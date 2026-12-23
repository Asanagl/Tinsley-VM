import React, {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';

export type ToastTone = 'info' | 'pending' | 'success' | 'error';

export interface ToastItem {
  id: string;
  tone: ToastTone;
  message: string;
}

export interface ToastTrackOptions<T> {
  success?: string | ((value: T) => string);
  error?: string | ((err: unknown) => string);
}

export interface ToastActions {
  info: (message: string) => string;
  success: (message: string) => string;
  error: (message: string) => string;
  pending: (message: string) => string;
  update: (id: string, tone: ToastTone, message: string) => void;
  dismiss: (id: string) => void;
  track: <T>(
    pendingMessage: string,
    fn: () => Promise<T>,
    opts?: ToastTrackOptions<T>
  ) => Promise<T>;
}

const MAX_TOASTS = 4;
const SUCCESS_TTL_MS = 3200;
const ERROR_TTL_MS = 6500;
const EMPTY_TOASTS: ToastItem[] = [];

function formatError(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

const NOOP_ACTIONS: ToastActions = {
  info: () => '',
  success: () => '',
  error: () => '',
  pending: () => '',
  update: () => {},
  dismiss: () => {},
  track: (_msg, fn) => fn(),
};

const ToastActionsContext = createContext<ToastActions>(NOOP_ACTIONS);
const ToastStateContext = createContext<ToastItem[]>(EMPTY_TOASTS);

export const ToastProvider: React.FC<{ children: React.ReactNode }> = ({ children }) => {
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const seqRef = useRef(0);
  const timersRef = useRef<Map<string, number>>(new Map());

  const clearTimer = useCallback((id: string) => {
    const timer = timersRef.current.get(id);
    if (timer !== undefined) {
      window.clearTimeout(timer);
      timersRef.current.delete(id);
    }
  }, []);

  const dismiss = useCallback(
    (id: string) => {
      clearTimer(id);
      setToasts((prev) => prev.filter((item) => item.id !== id));
    },
    [clearTimer]
  );

  const scheduleDismiss = useCallback(
    (id: string, tone: ToastTone) => {
      clearTimer(id);
      if (tone === 'pending') return;
      const ttl = tone === 'error' ? ERROR_TTL_MS : SUCCESS_TTL_MS;
      const timer = window.setTimeout(() => {
        timersRef.current.delete(id);
        setToasts((prev) => prev.filter((item) => item.id !== id));
      }, ttl);
      timersRef.current.set(id, timer);
    },
    [clearTimer]
  );

  const push = useCallback(
    (tone: ToastTone, message: string): string => {
      const id = `toast-${++seqRef.current}`;
      setToasts((prev) => {
        const next = [...prev, { id, tone, message }];
        if (next.length <= MAX_TOASTS) return next;
        const dropIdx = next.findIndex((item) => item.tone !== 'pending');
        const idx = dropIdx >= 0 ? dropIdx : 0;
        const dropped = next[idx];
        if (dropped) clearTimer(dropped.id);
        return next.filter((_, i) => i !== idx);
      });
      scheduleDismiss(id, tone);
      return id;
    },
    [clearTimer, scheduleDismiss]
  );

  const update = useCallback(
    (id: string, tone: ToastTone, message: string) => {
      if (!id) {
        push(tone, message);
        return;
      }
      setToasts((prev) => {
        const exists = prev.some((item) => item.id === id);
        if (!exists) {
          return [...prev.slice(-(MAX_TOASTS - 1)), { id, tone, message }];
        }
        return prev.map((item) => (item.id === id ? { ...item, tone, message } : item));
      });
      scheduleDismiss(id, tone);
    },
    [push, scheduleDismiss]
  );

  const info = useCallback((message: string) => push('info', message), [push]);
  const success = useCallback((message: string) => push('success', message), [push]);
  const error = useCallback((message: string) => push('error', message), [push]);
  const pending = useCallback((message: string) => push('pending', message), [push]);

  const track = useCallback(
    async <T,>(
      pendingMessage: string,
      fn: () => Promise<T>,
      opts?: ToastTrackOptions<T>
    ): Promise<T> => {
      const id = push('pending', pendingMessage);
      try {
        const result = await fn();
        if (opts?.success) {
          const msg =
            typeof opts.success === 'function' ? opts.success(result) : opts.success;
          update(id, 'success', msg);
        } else {
          dismiss(id);
        }
        return result;
      } catch (err) {
        const msg = opts?.error
          ? typeof opts.error === 'function'
            ? opts.error(err)
            : opts.error
          : formatError(err);
        update(id, 'error', msg);
        throw err;
      }
    },
    [dismiss, push, update]
  );

  useEffect(() => {
    const timers = timersRef.current;
    return () => {
      timers.forEach((timer) => window.clearTimeout(timer));
      timers.clear();
    };
  }, []);

  const actions = useMemo<ToastActions>(
    () => ({ info, success, error, pending, update, dismiss, track }),
    [info, success, error, pending, update, dismiss, track]
  );

  return (
    <ToastActionsContext.Provider value={actions}>
      <ToastStateContext.Provider value={toasts}>{children}</ToastStateContext.Provider>
    </ToastActionsContext.Provider>
  );
};

export function useToast(): ToastActions {
  return useContext(ToastActionsContext);
}

export function useToastItems(): ToastItem[] {
  return useContext(ToastStateContext);
}
