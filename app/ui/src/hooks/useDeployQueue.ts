import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type {
  DistroId,
  DownloadProgress,
  FailureDiagnosis,
  ToolkitId,
  VmInstance,
} from '../lib/types';
import { ipc } from '../lib/ipc';
import type { LogLineEntry } from '../components/ProvisionLogPanel';

export type DeployJobStatus = 'queued' | 'running' | 'completed' | 'failed' | 'cancelled';

export interface DeployJobParams {
  name: string;
  displayName: string;
  distro: DistroId;
  toolkits: ToolkitId[];
  vcpus: number;
  memoryMb: number;
  useProxy: boolean;
  proxyPort: number | null;
  guestUsername: string | null;
  rootPassword: string | null;
  customPackages: string[];
}

export interface DeployQueueItem {
  id: string;
  params: DeployJobParams;
  status: DeployJobStatus;
  enqueuedAt: number;
  startedAt: number | null;
  finishedAt: number | null;
  progress: DownloadProgress | null;
  logs: LogLineEntry[];
  createdInstance: VmInstance | null;
  error: string | null;
  diagnosis: FailureDiagnosis | null;
}

export interface DeployQueueController {
  jobs: DeployQueueItem[];
  activeCount: number;
  runningCount: number;
  queuedCount: number;
  nowMs: number;
  enqueue: (params: DeployJobParams) => string;
  cancelJob: (id: string) => void;
  retryJob: (id: string) => void;
  removeJob: (id: string) => void;
  clearFinished: () => void;
  dismissDiagnosis: (id: string) => void;
}

const MAX_LOGS_PER_JOB = 600;

function fallbackDiagnosis(message: string): FailureDiagnosis {
  return {
    code: 'unknown_error',
    severity: 'error',
    title: message,
    summary: message,
    detail: message,
    actions: [{ kind: 'export_diagnostics', label: 'Export Diagnostics', primary: true }],
  };
}

/**
 * App-level sequential FIFO deployment queue so users can enqueue multiple VMs,
 * monitor real-time progress/logs across page switches, cancel queued jobs, and
 * retry failed deployments without blocking the UI.
 */
export function useDeployQueue(onRefresh: () => Promise<void>): DeployQueueController {
  const [jobs, setJobs] = useState<DeployQueueItem[]>([]);
  const [nowMs, setNowMs] = useState(() => Date.now());

  const jobsRef = useRef<DeployQueueItem[]>(jobs);
  jobsRef.current = jobs;

  const onRefreshRef = useRef(onRefresh);
  onRefreshRef.current = onRefresh;

  const processingRef = useRef(false);
  const mountedRef = useRef(true);
  const jobSeqRef = useRef(0);
  const logSeqRef = useRef(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const commitJobs = useCallback(
    (updater: (prev: DeployQueueItem[]) => DeployQueueItem[]) => {
      const next = updater(jobsRef.current);
      jobsRef.current = next;
      if (mountedRef.current) {
        setJobs(next);
      }
    },
    []
  );

  const patchJob = useCallback(
    (id: string, fn: (item: DeployQueueItem) => DeployQueueItem) => {
      commitJobs((prev) => prev.map((item) => (item.id === id ? fn(item) : item)));
    },
    [commitJobs]
  );

  const processNext = useCallback(async () => {
    if (processingRef.current) return;
    processingRef.current = true;

    try {
      while (mountedRef.current) {
        const nextJob = jobsRef.current.find((j) => j.status === 'queued');
        if (!nextJob) break;

        const jobId = nextJob.id;
        const p = nextJob.params;

        patchJob(jobId, (item) => ({
          ...item,
          status: 'running',
          startedAt: Date.now(),
          finishedAt: null,
          progress: null,
          logs: [],
          error: null,
          diagnosis: null,
        }));
        if (mountedRef.current) {
          setNowMs(Date.now());
        }

        const handleProgress = (prog: DownloadProgress) => {
          patchJob(jobId, (item) => ({ ...item, progress: prog }));
        };

        const handleLog = (chunk: { source: string; lines: string[] }) => {
          if (chunk.lines.length === 0) return;
          patchJob(jobId, (item) => {
            const added: LogLineEntry[] = chunk.lines.map((text) => {
              logSeqRef.current += 1;
              return { id: logSeqRef.current, source: chunk.source, text };
            });
            const merged = [...item.logs, ...added];
            return {
              ...item,
              logs: merged.length > MAX_LOGS_PER_JOB ? merged.slice(merged.length - MAX_LOGS_PER_JOB) : merged,
            };
          });
        };

        try {
          const created =
            p.customPackages.length > 0
              ? await ipc.createInstance(
                  p.name,
                  p.distro,
                  p.toolkits,
                  p.vcpus,
                  p.memoryMb,
                  handleProgress,
                  handleLog,
                  p.useProxy,
                  p.proxyPort,
                  p.guestUsername,
                  p.rootPassword,
                  p.customPackages
                )
              : await ipc.createInstance(
                  p.name,
                  p.distro,
                  p.toolkits,
                  p.vcpus,
                  p.memoryMb,
                  handleProgress,
                  handleLog,
                  p.useProxy,
                  p.proxyPort,
                  p.guestUsername,
                  p.rootPassword
                );

          patchJob(jobId, (item) => ({
            ...item,
            status: 'completed',
            finishedAt: Date.now(),
            createdInstance: created,
            params: { ...item.params, rootPassword: null },
          }));

          try {
            await onRefreshRef.current();
          } catch {
            // refresh errors are surfaced by the snapshot hook
          }
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err);
          let diag: FailureDiagnosis;
          try {
            diag = await ipc.diagnoseFailure(msg);
          } catch {
            diag = fallbackDiagnosis(msg);
          }

          patchJob(jobId, (item) => ({
            ...item,
            status: 'failed',
            finishedAt: Date.now(),
            progress: null,
            error: msg,
            diagnosis: diag,
          }));
        }
      }
    } finally {
      processingRef.current = false;
    }
  }, [patchJob]);

  const enqueue = useCallback(
    (params: DeployJobParams): string => {
      jobSeqRef.current += 1;
      const id = `deploy-${Date.now()}-${jobSeqRef.current}`;
      const newJob: DeployQueueItem = {
        id,
        params: {
          ...params,
          toolkits: [...params.toolkits],
          customPackages: [...params.customPackages],
        },
        status: 'queued',
        enqueuedAt: Date.now(),
        startedAt: null,
        finishedAt: null,
        progress: null,
        logs: [],
        createdInstance: null,
        error: null,
        diagnosis: null,
      };
      commitJobs((prev) => [...prev, newJob]);
      void processNext();
      return id;
    },
    [commitJobs, processNext]
  );

  const cancelJob = useCallback(
    (id: string) => {
      patchJob(id, (item) => {
        if (item.status !== 'queued') return item;
        return {
          ...item,
          status: 'cancelled',
          finishedAt: Date.now(),
          params: { ...item.params, rootPassword: null },
        };
      });
    },
    [patchJob]
  );

  const retryJob = useCallback(
    (id: string) => {
      let didReset = false;
      patchJob(id, (item) => {
        if (item.status !== 'failed' && item.status !== 'cancelled') return item;
        didReset = true;
        return {
          ...item,
          status: 'queued',
          startedAt: null,
          finishedAt: null,
          progress: null,
          logs: [],
          error: null,
          diagnosis: null,
        };
      });
      if (didReset) {
        void processNext();
      }
    },
    [patchJob, processNext]
  );

  const removeJob = useCallback(
    (id: string) => {
      commitJobs((prev) => prev.filter((item) => item.id !== id || item.status === 'running'));
    },
    [commitJobs]
  );

  const clearFinished = useCallback(() => {
    commitJobs((prev) =>
      prev.filter((item) => item.status === 'queued' || item.status === 'running')
    );
  }, [commitJobs]);

  const dismissDiagnosis = useCallback(
    (id: string) => {
      patchJob(id, (item) => ({ ...item, diagnosis: null }));
    },
    [patchJob]
  );

  const { runningCount, queuedCount } = useMemo(() => {
    let running = 0;
    let queued = 0;
    for (const j of jobs) {
      if (j.status === 'running') running += 1;
      else if (j.status === 'queued') queued += 1;
    }
    return { runningCount: running, queuedCount: queued };
  }, [jobs]);

  const activeCount = runningCount + queuedCount;

  // Tick elapsed timer ONLY while a job is actively running (zero idle timers)
  useEffect(() => {
    if (runningCount === 0) return;
    setNowMs(Date.now());
    const timer = window.setInterval(() => {
      setNowMs(Date.now());
    }, 1000);
    return () => window.clearInterval(timer);
  }, [runningCount]);

  return useMemo(
    () => ({
      jobs,
      activeCount,
      runningCount,
      queuedCount,
      nowMs,
      enqueue,
      cancelJob,
      retryJob,
      removeJob,
      clearFinished,
      dismissDiagnosis,
    }),
    [
      jobs,
      activeCount,
      runningCount,
      queuedCount,
      nowMs,
      enqueue,
      cancelJob,
      retryJob,
      removeJob,
      clearFinished,
      dismissDiagnosis,
    ]
  );
}
