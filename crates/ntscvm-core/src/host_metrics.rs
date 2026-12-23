use std::collections::HashMap;

use crate::arch::HostMetrics;

/// Stateful host CPU/RAM and QEMU process telemetry sampler.
///
/// Tracks the previous system and process CPU tick counters across calls so each
/// `sample()` / `sample_pids()` invocation computes non-blocking interval percentages cleanly.
#[derive(Debug, Default)]
pub struct HostMetricsSampler {
    #[allow(dead_code)]
    prev_sys: Option<(u64, u64, u64)>,
    #[allow(dead_code)]
    prev_procs: HashMap<u32, u64>,
}

impl HostMetricsSampler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sample(&mut self, qemu_pid: Option<u32>) -> HostMetrics {
        match qemu_pid.filter(|&p| p > 0) {
            Some(pid) => self.sample_pids(&[pid]),
            None => self.sample_pids(&[]),
        }
    }

    /// Sample total host usage alongside the summed CPU/RAM footprint of all live QEMU PIDs.
    pub fn sample_pids(&mut self, qemu_pids: &[u32]) -> HostMetrics {
        let logical_cores = std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1);

        #[cfg(windows)]
        {
            self.sample_windows(logical_cores, qemu_pids)
        }

        #[cfg(not(windows))]
        {
            let _ = qemu_pids;
            self.prev_procs.clear();
            HostMetrics {
                logical_cores,
                cpu_total_percent: 0.0,
                qemu_cpu_percent: 0.0,
                ram_total_mb: 0,
                ram_used_mb: 0,
                qemu_ram_mb: 0,
            }
        }
    }
}

#[cfg(windows)]
mod win {
    use std::mem::{size_of, zeroed};

    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, GetSystemTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    use super::HostMetricsSampler;
    use crate::arch::HostMetrics;

    #[repr(C)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn K32GetProcessMemoryInfo(
            process: HANDLE,
            ppsmemcounters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    #[inline]
    fn filetime_to_u64(ft: FILETIME) -> u64 {
        ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
    }

    #[inline]
    fn round_tenths(val: f64) -> f64 {
        (val.clamp(0.0, 100.0) * 10.0).round() / 10.0
    }

    impl HostMetricsSampler {
        pub(super) fn sample_windows(
            &mut self,
            logical_cores: u32,
            qemu_pids: &[u32],
        ) -> HostMetrics {
            let (ram_total_mb, ram_used_mb) = query_host_memory_mb();
            let (cpu_total_percent, sys_total_delta) = self.sample_system_cpu();
            let mut active_pids = std::collections::HashSet::with_capacity(qemu_pids.len());
            let mut total_cpu = 0.0f64;
            let mut total_ram_mb = 0u64;
            for &pid in qemu_pids {
                if pid == 0 || !active_pids.insert(pid) {
                    continue;
                }
                let (cpu_pct, ram_mb) = self.sample_process(pid, sys_total_delta);
                total_cpu += cpu_pct;
                total_ram_mb = total_ram_mb.saturating_add(ram_mb);
            }
            self.prev_procs.retain(|pid, _| active_pids.contains(pid));

            HostMetrics {
                logical_cores,
                cpu_total_percent,
                qemu_cpu_percent: round_tenths(total_cpu),
                ram_total_mb,
                ram_used_mb,
                qemu_ram_mb: total_ram_mb,
            }
        }

        fn sample_system_cpu(&mut self) -> (f64, u64) {
            let mut idle_ft: FILETIME = unsafe { zeroed() };
            let mut kernel_ft: FILETIME = unsafe { zeroed() };
            let mut user_ft: FILETIME = unsafe { zeroed() };
            let ok = unsafe { GetSystemTimes(&mut idle_ft, &mut kernel_ft, &mut user_ft) };
            if ok == 0 {
                return (0.0, 0);
            }

            let idle = filetime_to_u64(idle_ft);
            let kernel = filetime_to_u64(kernel_ft);
            let user = filetime_to_u64(user_ft);

            let prev = self.prev_sys.replace((idle, kernel, user));
            let Some((prev_idle, prev_kernel, prev_user)) = prev else {
                return (0.0, 0);
            };

            let idle_delta = idle.saturating_sub(prev_idle);
            let kernel_delta = kernel.saturating_sub(prev_kernel);
            let user_delta = user.saturating_sub(prev_user);
            // On Windows, kernel time includes idle time.
            let total_delta = kernel_delta.saturating_add(user_delta);
            if total_delta == 0 {
                return (0.0, 0);
            }
            let busy_delta = total_delta.saturating_sub(idle_delta);
            let pct = round_tenths((busy_delta as f64 / total_delta as f64) * 100.0);
            (pct, total_delta)
        }

        fn sample_process(&mut self, pid: u32, sys_total_delta: u64) -> (f64, u64) {
            let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if handle == 0 {
                self.prev_procs.remove(&pid);
                return (0.0, 0);
            }
            let _guard = OwnedHandle(handle);

            let mut pmc: ProcessMemoryCounters = unsafe { zeroed() };
            pmc.cb = size_of::<ProcessMemoryCounters>() as u32;
            let mem_ok = unsafe { K32GetProcessMemoryInfo(handle, &mut pmc, pmc.cb) };
            let qemu_ram_mb = if mem_ok != 0 {
                (pmc.working_set_size as u64) / (1024 * 1024)
            } else {
                0
            };

            let mut created: FILETIME = unsafe { zeroed() };
            let mut exited: FILETIME = unsafe { zeroed() };
            let mut proc_kernel: FILETIME = unsafe { zeroed() };
            let mut proc_user: FILETIME = unsafe { zeroed() };
            let time_ok = unsafe {
                GetProcessTimes(
                    handle,
                    &mut created,
                    &mut exited,
                    &mut proc_kernel,
                    &mut proc_user,
                )
            };
            if time_ok == 0 {
                self.prev_procs.remove(&pid);
                return (0.0, qemu_ram_mb);
            }

            let proc_total =
                filetime_to_u64(proc_kernel).saturating_add(filetime_to_u64(proc_user));
            let prev = self.prev_procs.insert(pid, proc_total);
            let cpu_pct = match prev {
                Some(prev_total) if sys_total_delta > 0 => {
                    let proc_delta = proc_total.saturating_sub(prev_total);
                    (proc_delta as f64 / sys_total_delta as f64) * 100.0
                }
                _ => 0.0,
            };

            (cpu_pct, qemu_ram_mb)
        }
    }

    fn query_host_memory_mb() -> (u64, u64) {
        let mut status: MEMORYSTATUSEX = unsafe { zeroed() };
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        if ok == 0 {
            return (0, 0);
        }
        let total = status.ullTotalPhys / (1024 * 1024);
        let used = status.ullTotalPhys.saturating_sub(status.ullAvailPhys) / (1024 * 1024);
        (total, used)
    }
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use super::*;

    #[test]
    fn sample_host_metrics_valid_bounds() {
        let mut sampler = HostMetricsSampler::new();
        let first = sampler.sample(None);
        assert!(first.logical_cores >= 1);
        assert_eq!(first.qemu_cpu_percent, 0.0);
        assert_eq!(first.qemu_ram_mb, 0);

        thread::sleep(Duration::from_millis(25));
        let second = sampler.sample(None);
        assert!(second.logical_cores >= 1);
        assert!((0.0..=100.0).contains(&second.cpu_total_percent));
        assert_eq!(second.qemu_cpu_percent, 0.0);
        assert_eq!(second.qemu_ram_mb, 0);
        #[cfg(windows)]
        {
            assert!(second.ram_total_mb > 0);
            assert!(second.ram_used_mb <= second.ram_total_mb);
        }
    }

    #[test]
    fn sample_current_process_reports_memory() {
        let mut sampler = HostMetricsSampler::new();
        let pid = std::process::id();
        let _ = sampler.sample(Some(pid));
        thread::sleep(Duration::from_millis(25));
        let snap = sampler.sample(Some(pid));
        assert!((0.0..=100.0).contains(&snap.qemu_cpu_percent));
        #[cfg(windows)]
        assert!(snap.qemu_ram_mb > 0);
    }
}
