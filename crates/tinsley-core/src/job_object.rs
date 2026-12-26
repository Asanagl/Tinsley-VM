//! Safe RAII Windows Job Object wrapper enforcing `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
//!
//! Guarantees that `qemu-system-x86_64.exe` (and any child processes it spawns) is
//! immediately reaped by the Windows kernel if `tinsley-cli` or the Tauri desktop host
//! exits, panics, or is forcibly terminated (`plan.md` §5.1 & §7.3).

use crate::arch::CoreResult;

#[cfg(windows)]
mod imp {
    use std::ffi::{OsStr, c_void};
    use std::mem::{size_of, zeroed};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use std::ptr;

    use windows_sys::Win32::Foundation::{BOOL, CloseHandle, GetLastError, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    use crate::arch::{CoreError, CoreResult};

    /// RAII Windows Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
    #[derive(Debug)]
    pub struct JobObject {
        handle: HANDLE,
    }

    impl JobObject {
        /// Create an anonymous Job Object configured to kill all assigned processes on handle close.
        pub fn new() -> CoreResult<Self> {
            Self::create_internal(None)
        }

        /// Create a named Job Object configured to kill all assigned processes on handle close.
        pub fn new_named(name: &str) -> CoreResult<Self> {
            Self::create_internal(Some(name))
        }

        fn create_internal(name: Option<&str>) -> CoreResult<Self> {
            let wide_name: Option<Vec<u16>> = name.map(|s| {
                OsStr::new(s)
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect()
            });
            let name_ptr = wide_name.as_ref().map_or(ptr::null(), |v| v.as_ptr());

            let handle = unsafe { CreateJobObjectW(ptr::null(), name_ptr) };
            if handle == 0 {
                let err = unsafe { GetLastError() };
                return Err(CoreError::JobObjectError(format!(
                    "CreateJobObjectW failed (Win32 error {err})"
                )));
            }

            let mut limit_info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
            limit_info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

            let ok = unsafe {
                SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    ptr::addr_of!(limit_info).cast::<c_void>(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                unsafe {
                    CloseHandle(handle);
                }
                return Err(CoreError::JobObjectError(format!(
                    "SetInformationJobObject(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE) failed (Win32 error {err})"
                )));
            }

            Ok(Self { handle })
        }

        /// Assign a raw Win32 process `HANDLE` (`*mut c_void`) to this Job Object.
        ///
        /// # Safety
        /// Caller must ensure `raw_process_handle` is either null (which returns an error)
        /// or a valid open Win32 process handle owned/borrowed for the duration of the call.
        pub(crate) unsafe fn assign_raw_handle(
            &self,
            raw_process_handle: *mut c_void,
        ) -> CoreResult<()> {
            if raw_process_handle.is_null() {
                return Err(CoreError::JobObjectError(
                    "cannot assign null process handle to Job Object".to_string(),
                ));
            }
            let proc_handle = raw_process_handle as HANDLE;
            let ok = unsafe { AssignProcessToJobObject(self.handle, proc_handle) };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                return Err(CoreError::JobObjectError(format!(
                    "AssignProcessToJobObject failed (Win32 error {err})"
                )));
            }
            Ok(())
        }

        /// Assign a `std::process::Child` to this Job Object.
        pub fn assign_std_child(&self, child: &std::process::Child) -> CoreResult<()> {
            // SAFETY: `child.as_raw_handle()` is a live process handle owned by `child`.
            unsafe { self.assign_raw_handle(child.as_raw_handle()) }
        }

        /// Assign a `tokio::process::Child` to this Job Object.
        pub fn assign_tokio_child(&self, child: &tokio::process::Child) -> CoreResult<()> {
            let raw = child.raw_handle().ok_or_else(|| {
                CoreError::JobObjectError(
                    "tokio::process::Child has already exited or lacks an OS handle".to_string(),
                )
            })?;
            // SAFETY: `raw` is a live process handle borrowed from `child`.
            unsafe { self.assign_raw_handle(raw) }
        }

        /// Assign an existing process by PID to this Job Object.
        pub fn assign_pid(&self, pid: u32) -> CoreResult<()> {
            let proc_handle = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid) };
            if proc_handle == 0 {
                let err = unsafe { GetLastError() };
                return Err(CoreError::JobObjectError(format!(
                    "OpenProcess(pid={pid}) failed (Win32 error {err})"
                )));
            }

            let ok = unsafe { AssignProcessToJobObject(self.handle, proc_handle) };
            let assign_err = if ok == 0 {
                Some(unsafe { GetLastError() })
            } else {
                None
            };
            unsafe {
                CloseHandle(proc_handle);
            }

            if let Some(err) = assign_err {
                return Err(CoreError::JobObjectError(format!(
                    "AssignProcessToJobObject(pid={pid}) failed (Win32 error {err})"
                )));
            }
            Ok(())
        }

        /// Query whether a `std::process::Child` belongs to this Job Object.
        pub fn contains_std_child(&self, child: &std::process::Child) -> CoreResult<bool> {
            // SAFETY: `child.as_raw_handle()` is a live process handle owned by `child`.
            unsafe { self.contains_raw_handle(child.as_raw_handle()) }
        }

        /// Query whether the given raw process handle belongs to this Job Object.
        ///
        /// # Safety
        /// Caller must ensure `raw_process_handle` is null or a valid open Win32 process handle.
        pub(crate) unsafe fn contains_raw_handle(
            &self,
            raw_process_handle: *mut c_void,
        ) -> CoreResult<bool> {
            if raw_process_handle.is_null() {
                return Ok(false);
            }
            let mut in_job: BOOL = 0;
            let ok =
                unsafe { IsProcessInJob(raw_process_handle as HANDLE, self.handle, &mut in_job) };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                return Err(CoreError::JobObjectError(format!(
                    "IsProcessInJob failed (Win32 error {err})"
                )));
            }
            Ok(in_job != 0)
        }

        /// Explicitly terminate all processes currently in the Job Object.
        pub fn terminate(&self, exit_code: u32) -> CoreResult<()> {
            let ok = unsafe { TerminateJobObject(self.handle, exit_code) };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                return Err(CoreError::JobObjectError(format!(
                    "TerminateJobObject failed (Win32 error {err})"
                )));
            }
            Ok(())
        }
    }

    impl Drop for JobObject {
        fn drop(&mut self) {
            if self.handle != 0 {
                unsafe {
                    CloseHandle(self.handle);
                }
                self.handle = 0;
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::ffi::c_void;

    use crate::arch::{CoreError, CoreResult};

    /// Non-Windows compile stub preserving identical API surface for cross-platform checks.
    #[derive(Debug, Default)]
    pub struct JobObject {
        assigned_pids: std::sync::Mutex<Vec<u32>>,
    }

    impl JobObject {
        pub fn new() -> CoreResult<Self> {
            Ok(Self::default())
        }

        pub fn new_named(_name: &str) -> CoreResult<Self> {
            Ok(Self::default())
        }

        pub(crate) unsafe fn assign_raw_handle(
            &self,
            raw_process_handle: *mut c_void,
        ) -> CoreResult<()> {
            if raw_process_handle.is_null() {
                return Err(CoreError::JobObjectError(
                    "cannot assign null process handle".to_string(),
                ));
            }
            Ok(())
        }

        pub fn assign_std_child(&self, child: &std::process::Child) -> CoreResult<()> {
            self.assign_pid(child.id())
        }

        pub fn assign_tokio_child(&self, child: &tokio::process::Child) -> CoreResult<()> {
            let pid = child.id().ok_or_else(|| {
                CoreError::JobObjectError("tokio::process::Child has already exited".to_string())
            })?;
            self.assign_pid(pid)
        }

        pub fn assign_pid(&self, pid: u32) -> CoreResult<()> {
            if let Ok(mut guard) = self.assigned_pids.lock() {
                guard.push(pid);
            }
            Ok(())
        }

        pub fn contains_std_child(&self, child: &std::process::Child) -> CoreResult<bool> {
            Ok(child.id() > 0)
        }

        #[allow(dead_code)]
        pub(crate) unsafe fn contains_raw_handle(
            &self,
            raw_process_handle: *mut c_void,
        ) -> CoreResult<bool> {
            Ok(!raw_process_handle.is_null())
        }

        pub fn terminate(&self, _exit_code: u32) -> CoreResult<()> {
            Ok(())
        }
    }
}

pub use imp::JobObject;

/// Convenience helper: create a kill-on-close `JobObject` and immediately bind a `tokio::process::Child`.
pub fn guard_tokio_child(child: &tokio::process::Child) -> CoreResult<JobObject> {
    let job = JobObject::new()?;
    job.assign_tokio_child(child)?;
    Ok(job)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_and_drop_job_object_cleanly() {
        let job = JobObject::new().expect("JobObject::new should succeed");
        assert!(unsafe { job.assign_raw_handle(std::ptr::null_mut()) }.is_err());
        drop(job);
    }

    #[cfg(windows)]
    #[test]
    fn dropping_job_object_kills_assigned_child_process() {
        use std::os::windows::io::AsRawHandle;
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        let job = JobObject::new().expect("create JobObject");
        let sig_name = format!("TinsleyJobCloseTest_{}", std::process::id());

        // `waitfor.exe /T 30` requires no network access and blocks strictly for 30s unless killed.
        let mut child = Command::new("waitfor.exe")
            .args(["/T", "30", &sig_name])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn waitfor.exe child");

        job.assign_std_child(&child)
            .expect("assign child to JobObject");
        assert!(unsafe { job.contains_raw_handle(child.as_raw_handle()) }.expect("IsProcessInJob"));

        let started = Instant::now();
        // Dropping `job` closes the kernel Job handle, triggering JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE.
        // Note: Windows kernel PspTerminateAllProcessesInJob uses exit status 0 on handle close.
        drop(job);

        let _status = child.wait().expect("wait on killed child");
        let elapsed = started.elapsed();

        assert!(
            elapsed < Duration::from_secs(5),
            "child should be killed immediately on JobObject drop instead of waiting 30s, took {elapsed:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn terminate_job_object_propagates_exit_code() {
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        let job = JobObject::new().expect("create JobObject");
        let sig_name = format!("TinsleyJobTermTest_{}", std::process::id());

        let mut child = Command::new("waitfor.exe")
            .args(["/T", "30", &sig_name])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn waitfor.exe child");

        job.assign_std_child(&child)
            .expect("assign child to JobObject");

        let started = Instant::now();
        job.terminate(42).expect("TerminateJobObject(42)");
        let status = child.wait().expect("wait on terminated child");

        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(status.code(), Some(42));
    }
}
