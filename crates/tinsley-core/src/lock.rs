use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[cfg(windows)]
use crate::arch::CoreError;
use crate::arch::CoreResult;
use crate::paths::AppPaths;

/// Prefix for per-data-dir Windows Named Mutex identifiers preventing concurrent VM/disk corruption.
pub const DEFAULT_MUTEX_PREFIX: &str = r"Local\Tinsley-VM-";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockFileMeta {
    pub pid: u32,
    pub acquired_at: String,
    pub mutex_name: String,
}

/// Process-wide single-instance lock backed by a per-`data_dir` Windows Named Mutex
/// (`bInitialOwner = 0`, existence-only handle) + `tinsley-vm.lock` metadata file.
///
/// Using `bInitialOwner = 0` avoids Win32 mutex thread-affinity (`ReleaseMutex` from another
/// Tokio/Tauri thread would fail with `ERROR_NOT_OWNER`); dropping the handle safely releases
/// the kernel object from any thread.
pub struct InstanceLock {
    lock_file: PathBuf,
    #[cfg(windows)]
    mutex_handle: windows_sys::Win32::Foundation::HANDLE,
    #[cfg(not(windows))]
    _marker: (),
}

// SAFETY: The Win32 handle is an existence-only kernel object (`bInitialOwner = 0`) owned
// exclusively by this guard and closed via `CloseHandle` in `Drop` (thread-agnostic).
unsafe impl Send for InstanceLock {}
unsafe impl Sync for InstanceLock {}

/// Derive a deterministic per-`data_dir` Windows Named Mutex name so isolated Portable /
/// `TINSLEY_DATA_DIR` instances do not collide with the default installation.
pub fn mutex_name_for_data_dir(data_dir: &Path) -> String {
    let canon = fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    let normalized = canon.to_string_lossy().to_ascii_lowercase();
    let digest = hex::encode(Sha256::digest(normalized.as_bytes()));
    format!("{DEFAULT_MUTEX_PREFIX}{}", &digest[..16])
}

impl InstanceLock {
    /// Acquire the single-instance lock scoped to `paths.data_dir()`.
    pub fn acquire(paths: &AppPaths) -> CoreResult<Self> {
        paths.ensure_dirs()?;
        let name = mutex_name_for_data_dir(paths.data_dir());
        Self::acquire_named(paths, &name)
    }

    /// Acquire a named single-instance lock (useful for isolated tests).
    pub fn acquire_named(paths: &AppPaths, mutex_name: &str) -> CoreResult<Self> {
        paths.ensure_dirs()?;
        let lock_file = paths.lock_file();

        #[cfg(windows)]
        let mutex_handle = acquire_windows_mutex(mutex_name)?;

        let meta = LockFileMeta {
            pid: std::process::id(),
            acquired_at: Utc::now().to_rfc3339(),
            mutex_name: mutex_name.to_string(),
        };
        if let Ok(json) = serde_json::to_string_pretty(&meta) {
            let _ = fs::write(&lock_file, json);
        }

        Ok(Self {
            lock_file,
            #[cfg(windows)]
            mutex_handle,
            #[cfg(not(windows))]
            _marker: (),
        })
    }

    pub fn lock_file(&self) -> &PathBuf {
        &self.lock_file
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.lock_file);
        #[cfg(windows)]
        if self.mutex_handle != 0 {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.mutex_handle);
            }
            self.mutex_handle = 0;
        }
    }
}

#[cfg(windows)]
fn acquire_windows_mutex(name: &str) -> CoreResult<windows_sys::Win32::Foundation::HANDLE> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    let wide: Vec<u16> = OsStr::new(name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // bInitialOwner = 0: existence-only kernel mutex object (thread-agnostic CloseHandle).
    let handle = unsafe { CreateMutexW(ptr::null(), 0, wide.as_ptr()) };
    if handle == 0 {
        let err = unsafe { GetLastError() };
        return Err(CoreError::InstanceLocked(format!(
            "CreateMutexW({name}) failed with Win32 error {err}"
        )));
    }

    let last_err = unsafe { GetLastError() };
    if last_err == ERROR_ALREADY_EXISTS {
        unsafe {
            CloseHandle(handle);
        }
        return Err(CoreError::InstanceLocked(format!(
            "mutex `{name}` is already held by another Tinsley-VM instance"
        )));
    }

    Ok(handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_lock_is_scoped_per_data_dir_and_prevents_double_acquire() {
        let dir1 = tempfile::tempdir().unwrap();
        let dir2 = tempfile::tempdir().unwrap();
        let paths1 = AppPaths::with_data_dir(dir1.path(), None);
        let paths2 = AppPaths::with_data_dir(dir2.path(), None);

        let guard1 = InstanceLock::acquire(&paths1).unwrap();
        assert!(paths1.lock_file().is_file());

        // A separate data_dir (e.g. Portable mode) must acquire independently.
        let guard2 = InstanceLock::acquire(&paths2).unwrap();
        assert!(paths2.lock_file().is_file());

        #[cfg(windows)]
        {
            let dup = InstanceLock::acquire(&paths1);
            assert!(matches!(dup, Err(CoreError::InstanceLocked(_))));
        }

        // Dropping on another thread must succeed cleanly (no thread-affine ReleaseMutex).
        std::thread::spawn(move || drop(guard1)).join().unwrap();
        assert!(!paths1.lock_file().exists());

        // Re-acquiring after cross-thread drop succeeds.
        let guard3 = InstanceLock::acquire(&paths1).unwrap();
        drop(guard3);
        drop(guard2);
    }
}
