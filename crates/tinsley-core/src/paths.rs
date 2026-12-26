use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Manages all host filesystem locations for Tinsley-VM.
///
/// Default root is `%USERPROFILE%\.tinsley-vm` (or `$HOME/.tinsley-vm` on non-Windows).
/// Large image/VM directories (`images/` and `vm/`) can optionally live under a separate
/// `storage_dir` (e.g., on `D:\Tinsley-VM-Data`) to avoid filling the system drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    data_dir: PathBuf,
    storage_dir: Option<PathBuf>,
}

impl AppPaths {
    /// Resolve default paths, honoring non-empty `TINSLEY_DATA_DIR` if set.
    pub fn discover(custom_storage_dir: Option<PathBuf>) -> io::Result<Self> {
        let data_dir = match env::var("TINSLEY_DATA_DIR") {
            Ok(override_dir) if !override_dir.trim().is_empty() => {
                PathBuf::from(override_dir.trim())
            }
            _ => default_user_data_dir()?,
        };
        Ok(Self {
            data_dir,
            storage_dir: custom_storage_dir.filter(|p| !p.to_string_lossy().trim().is_empty()),
        })
    }

    /// Construct with an explicit data directory (useful for tests).
    pub fn with_data_dir(data_dir: impl Into<PathBuf>, storage_dir: Option<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            storage_dir: storage_dir.filter(|p| !p.to_string_lossy().trim().is_empty()),
        }
    }

    /// Base user data directory (`%USERPROFILE%\.tinsley-vm`).
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Effective root for heavy storage (`images/` and `vm/`).
    pub fn storage_root(&self) -> &Path {
        self.storage_dir.as_deref().unwrap_or(&self.data_dir)
    }

    /// Returns the configured custom storage directory, if any.
    pub fn custom_storage_dir(&self) -> Option<&Path> {
        self.storage_dir.as_deref()
    }

    pub fn config_file(&self) -> PathBuf {
        self.data_dir.join("config.json")
    }

    pub fn secrets_file(&self) -> PathBuf {
        self.data_dir.join("secrets.json")
    }

    pub fn lock_file(&self) -> PathBuf {
        self.data_dir.join("tinsley-vm.lock")
    }

    pub fn images_dir(&self) -> PathBuf {
        self.storage_root().join("images")
    }

    pub fn vm_dir(&self) -> PathBuf {
        self.storage_root().join("vm")
    }

    /// Resolve per-instance VM directory, preserving legacy `vm/` root for `"default"` when
    /// legacy `vm/system.qcow2` or `vm/runtime.json` already exists.
    pub fn instance_vm_dir(&self, instance_id: &str) -> PathBuf {
        let id = sanitize_instance_id(instance_id);
        let root_vm = self.vm_dir();
        if id == "default" {
            let nested = root_vm.join("default");
            if !nested.exists()
                && (root_vm.join("system.qcow2").is_file()
                    || root_vm.join("home.qcow2").is_file()
                    || root_vm.join("runtime.json").is_file())
            {
                return root_vm;
            }
        }
        root_vm.join(id)
    }

    pub fn instance_provisioned_base_disk(&self, instance_id: &str) -> PathBuf {
        self.instance_vm_dir(instance_id)
            .join("provisioned-base.qcow2")
    }

    pub fn instance_system_disk(&self, instance_id: &str) -> PathBuf {
        self.instance_vm_dir(instance_id).join("system.qcow2")
    }

    pub fn instance_home_disk(&self, instance_id: &str) -> PathBuf {
        self.instance_vm_dir(instance_id).join("home.qcow2")
    }

    pub fn instance_fw_cfg_file(&self, instance_id: &str) -> PathBuf {
        self.instance_vm_dir(instance_id).join("fw_cfg.json")
    }

    pub fn instance_runtime_state_file(&self, instance_id: &str) -> PathBuf {
        self.instance_vm_dir(instance_id).join("runtime.json")
    }

    pub fn instance_serial_log_file(&self, instance_id: &str) -> PathBuf {
        self.instance_vm_dir(instance_id).join("serial.log")
    }

    pub fn instance_qemu_pid_file(&self, instance_id: &str) -> PathBuf {
        self.instance_vm_dir(instance_id).join("qemu.pid")
    }

    pub fn instance_boot_dir(&self, instance_id: &str) -> PathBuf {
        self.instance_vm_dir(instance_id).join("boot")
    }

    pub fn instance_boot_kernel(&self, instance_id: &str) -> PathBuf {
        self.instance_boot_dir(instance_id).join("vmlinuz")
    }

    pub fn instance_boot_initrd(&self, instance_id: &str) -> PathBuf {
        self.instance_boot_dir(instance_id).join("initrd.img")
    }

    pub fn instance_boot_metadata(&self, instance_id: &str) -> PathBuf {
        self.instance_boot_dir(instance_id).join("boot.json")
    }

    pub fn instance_boot_metadata_bad(&self, instance_id: &str) -> PathBuf {
        self.instance_boot_dir(instance_id).join("boot.json.bad")
    }

    /// Enumerate all VM directories (legacy `vm/` if it contains disks + any `vm/<id>/` subdirs).
    pub fn all_instance_vm_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        let root_vm = self.vm_dir();
        if root_vm.join("system.qcow2").is_file() {
            dirs.push(root_vm.clone());
        }
        if let Ok(entries) = fs::read_dir(&root_vm) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() && path.join("system.qcow2").is_file() {
                    dirs.push(path);
                }
            }
        }
        dirs
    }

    /// Enumerate every VM instance directory (including dirs missing `system.qcow2`, e.g. for
    /// secret scrubbing and diagnostic log bundling).
    pub fn all_instance_vm_dirs_any(&self) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        let root_vm = self.vm_dir();
        if root_vm.join("system.qcow2").is_file()
            || root_vm.join("runtime.json").is_file()
            || root_vm.join("serial.log").is_file()
            || root_vm.join("fw_cfg.json").is_file()
        {
            dirs.push(root_vm.clone());
        }
        if let Ok(entries) = fs::read_dir(&root_vm) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                }
            }
        }
        dirs
    }

    pub fn system_disk(&self) -> PathBuf {
        self.vm_dir().join("system.qcow2")
    }

    pub fn home_disk(&self) -> PathBuf {
        self.vm_dir().join("home.qcow2")
    }

    pub fn fw_cfg_file(&self) -> PathBuf {
        self.vm_dir().join("fw_cfg.json")
    }

    pub fn runtime_state_file(&self) -> PathBuf {
        self.vm_dir().join("runtime.json")
    }

    pub fn serial_log_file(&self) -> PathBuf {
        self.vm_dir().join("serial.log")
    }

    pub fn qemu_pid_file(&self) -> PathBuf {
        self.vm_dir().join("qemu.pid")
    }

    pub fn ssh_dir(&self) -> PathBuf {
        self.data_dir.join("ssh")
    }

    pub fn ssh_private_key(&self) -> PathBuf {
        self.ssh_dir().join("id_ed25519")
    }

    pub fn ssh_public_key(&self) -> PathBuf {
        self.ssh_dir().join("id_ed25519.pub")
    }

    pub fn ssh_config_file(&self) -> PathBuf {
        self.ssh_dir().join("config")
    }

    pub fn downloads_dir(&self) -> PathBuf {
        self.storage_root().join("downloads")
    }

    pub fn captures_dir(&self) -> PathBuf {
        self.data_dir.join("captures")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    pub fn events_log_file(&self) -> PathBuf {
        self.logs_dir().join("events.jsonl")
    }

    pub fn last_provision_log_file(&self) -> PathBuf {
        self.logs_dir().join("last-provision-failure.log")
    }

    /// Create all required data and storage subdirectories.
    pub fn ensure_dirs(&self) -> io::Result<()> {
        for dir in [
            self.data_dir.clone(),
            self.images_dir(),
            self.vm_dir(),
            self.ssh_dir(),
            self.downloads_dir(),
            self.captures_dir(),
            self.logs_dir(),
        ] {
            fs::create_dir_all(dir)?;
        }
        Ok(())
    }

    /// Locate the bundled QEMU runtime directory (`qemu-system-x86_64.exe` and `qemu-img.exe`).
    ///
    /// Search order:
    /// 1. Non-empty `TINSLEY_RUNTIME_DIR` environment variable
    /// 2. `<exe_dir>/runtime/qemu` or `<exe_dir>/resources/runtime/qemu`
    /// 3. Parent directories of `<exe_dir>` containing `runtime/qemu` (for `target/debug` / `target/release` workspace runs)
    /// 4. `<cwd>/runtime/qemu` (debug builds only, preventing CWD binary hijacking in release)
    pub fn find_qemu_runtime_dir(&self) -> Option<PathBuf> {
        let mut candidates = Vec::new();
        if let Ok(env_dir) = env::var("TINSLEY_RUNTIME_DIR") {
            let trimmed = env_dir.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                candidates.push(p.join("qemu"));
                candidates.push(p);
            }
        }
        if let Ok(exe) = env::current_exe()
            && let Some(exe_dir) = exe.parent()
        {
            candidates.push(exe_dir.join("runtime").join("qemu"));
            candidates.push(exe_dir.join("resources").join("runtime").join("qemu"));
            #[cfg(debug_assertions)]
            for ancestor in exe_dir.ancestors().skip(1).take(5) {
                candidates.push(ancestor.join("runtime").join("qemu"));
            }
        }
        #[cfg(debug_assertions)]
        if let Ok(cwd) = env::current_dir() {
            candidates.push(cwd.join("runtime").join("qemu"));
        }

        let qemu_bin = qemu_binary_name();
        if let Some(found) = candidates
            .into_iter()
            .find(|dir| dir.join(qemu_bin).is_file())
        {
            return Some(found);
        }

        #[cfg(not(windows))]
        if let Some(path_var) = env::var_os("PATH") {
            for dir in env::split_paths(&path_var) {
                if dir.join(qemu_bin).is_file() {
                    return Some(dir);
                }
            }
        }

        None
    }

    pub fn qemu_system_binary(&self) -> Option<PathBuf> {
        self.find_qemu_runtime_dir()
            .map(|d| d.join(qemu_binary_name()))
    }

    pub fn qemu_img_binary(&self) -> Option<PathBuf> {
        self.find_qemu_runtime_dir()
            .map(|d| d.join(qemu_img_binary_name()))
    }

    /// Stage migration by copying `images/`, `vm/`, and `downloads/` to `new_storage_root`
    /// without deleting source directories until callers complete post-copy steps.
    pub fn stage_migrate_storage_dir(&self, new_storage_root: &Path) -> io::Result<AppPaths> {
        let old_root = self.storage_root().to_path_buf();
        fs::create_dir_all(&old_root)?;

        let old_canon = fs::canonicalize(&old_root).unwrap_or(old_root.clone());
        let target_existed = new_storage_root.exists();
        if !target_existed {
            // Check lexical ancestry before creating any directory on disk.
            if new_storage_root.starts_with(&old_root) || old_root.starts_with(new_storage_root) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "target storage directory ({}) must not be nested inside or contain the current storage root ({})",
                        new_storage_root.display(),
                        old_root.display()
                    ),
                ));
            }
        }
        fs::create_dir_all(new_storage_root)?;
        let new_canon =
            fs::canonicalize(new_storage_root).unwrap_or_else(|_| new_storage_root.to_path_buf());
        if old_canon == new_canon {
            return Ok(self.clone());
        }
        if new_canon.starts_with(&old_canon) || old_canon.starts_with(&new_canon) {
            if !target_existed {
                let _ = fs::remove_dir(new_storage_root);
            }
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "target storage directory ({}) must not be nested inside or contain the current storage root ({})",
                    new_canon.display(),
                    old_canon.display()
                ),
            ));
        }

        for sub in ["images", "vm", "downloads"] {
            let src = old_root.join(sub);
            let dst = new_storage_root.join(sub);
            if src.exists() {
                copy_dir_recursive(&src, &dst)?;
            } else {
                fs::create_dir_all(&dst)?;
            }
        }

        let custom = if fs::canonicalize(&self.data_dir).ok() == Some(new_canon) {
            None
        } else {
            Some(new_storage_root.to_path_buf())
        };

        Ok(AppPaths {
            data_dir: self.data_dir.clone(),
            storage_dir: custom,
        })
    }

    /// Remove old `images/`, `vm/`, and `downloads/` directories after `stage_migrate_storage_dir`
    /// and overlay rebasing / config persistence have succeeded.
    pub fn cleanup_migrated_storage_source(&self, migrated: &AppPaths) -> io::Result<()> {
        let old_canon = fs::canonicalize(self.storage_root())
            .unwrap_or_else(|_| self.storage_root().to_path_buf());
        let new_canon = fs::canonicalize(migrated.storage_root())
            .unwrap_or_else(|_| migrated.storage_root().to_path_buf());
        if old_canon == new_canon {
            return Ok(());
        }
        for sub in ["images", "vm", "downloads"] {
            let src = self.storage_root().join(sub);
            if src.exists() {
                fs::remove_dir_all(&src)?;
            }
        }
        Ok(())
    }

    /// Migrate heavy storage directories (`images/`, `vm/`, `downloads/`) to a new root directory.
    ///
    /// Uses copy-then-verify-then-remove so cross-volume moves (e.g., `C:` -> `D:`) work safely
    /// on Windows. Rejects migrating into a subdirectory or ancestor of the current storage root.
    pub fn migrate_storage_dir(&self, new_storage_root: &Path) -> io::Result<AppPaths> {
        let migrated = self.stage_migrate_storage_dir(new_storage_root)?;
        self.cleanup_migrated_storage_source(&migrated)?;
        Ok(migrated)
    }
}

pub fn qemu_binary_name() -> &'static str {
    if cfg!(windows) {
        "qemu-system-x86_64.exe"
    } else {
        "qemu-system-x86_64"
    }
}

pub fn qemu_img_binary_name() -> &'static str {
    if cfg!(windows) {
        "qemu-img.exe"
    } else {
        "qemu-img"
    }
}

fn default_user_data_dir() -> io::Result<PathBuf> {
    let home = env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .map(PathBuf::from)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Neither USERPROFILE nor HOME environment variable is set",
            )
        })?;
    Ok(home.join(".tinsley-vm"))
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if file_type.is_file() {
            let expected_len = entry.metadata()?.len();
            let copied = fs::copy(&src_path, &dst_path)?;
            if copied != expected_len {
                return Err(io::Error::other(format!(
                    "short copy for {}: expected {} bytes, copied {}",
                    src_path.display(),
                    expected_len,
                    copied
                )));
            }
        }
    }
    Ok(())
}

/// Normalize an instance identifier to safe lowercase `[a-z0-9_-]` and avoid Windows reserved device names.
pub fn sanitize_instance_id(raw: &str) -> String {
    let mut clean: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    while clean.contains("--") {
        clean = clean.replace("--", "-");
    }
    let clean = clean.trim_matches(|c| c == '-' || c == '_').to_string();
    if clean.is_empty() {
        return "default".to_string();
    }
    if is_windows_reserved_stem(&clean) {
        return format!("vm-{clean}");
    }
    clean
}

fn is_windows_reserved_stem(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Strictly validate a localhost-only URL (`http`/`https`, empty userinfo, `127.0.0.1` or `localhost`, port required).
pub fn validate_localhost_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("URL must not be empty or contain whitespace/control characters".to_string());
    }
    let parsed = url::Url::parse(trimmed).map_err(|e| format!("invalid URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Only http/https localhost URLs can be opened".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Localhost URLs must not contain userinfo credentials".to_string());
    }
    let host = parsed.host_str().unwrap_or_default();
    if host != "127.0.0.1" && !host.eq_ignore_ascii_case("localhost") {
        return Err("Only local 127.0.0.1 or localhost URLs can be opened".to_string());
    }
    if parsed.port().is_none() {
        return Err("Localhost URL must specify an explicit port".to_string());
    }
    Ok(parsed.to_string())
}

/// Strictly validate a downloaded guest filename against Windows drive prefixes, ADS streams,
/// reserved device names, and directory traversal.
pub fn sanitize_download_filename(raw_guest_path: &str) -> Result<String, String> {
    let last_seg = raw_guest_path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    let sanitized: String = last_seg
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = sanitized.trim_end_matches(['.', ' ']).trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err(format!("invalid download filename from `{raw_guest_path}`"));
    }
    let out = if is_windows_reserved_stem(trimmed) {
        format!("_{trimmed}")
    } else {
        trimmed.to_string()
    };
    let mut comps = Path::new(&out).components();
    match (comps.next(), comps.next()) {
        (Some(std::path::Component::Normal(_)), None) => Ok(out),
        _ => Err(format!("unsafe download filename `{out}`")),
    }
}

/// Resolve a Windows built-in binary path under `%SystemRoot%\System32\`.
pub fn windows_system_binary(rel_under_system32: &str) -> PathBuf {
    let sys_root = env::var_os("SystemRoot")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    sys_root.join("System32").join(rel_under_system32)
}

/// Open an already-validated localhost URL via Windows `ShellExecuteExW` without shell interpolation.
pub fn shell_open_url(validated_url: &str) -> io::Result<()> {
    #[cfg(windows)]
    {
        shell_execute_wide("open", validated_url)
    }
    #[cfg(not(windows))]
    {
        let _ = validated_url;
        Err(io::Error::other(
            "shell_open_url is only supported on Windows",
        ))
    }
}

#[cfg(windows)]
fn shell_execute_wide(verb: &str, target: &str) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{SHELLEXECUTEINFOW, ShellExecuteExW};

    let op: Vec<u16> = std::ffi::OsStr::new(verb)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let target_w: Vec<u16> = std::ffi::OsStr::new(target)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.lpVerb = op.as_ptr();
    info.lpFile = target_w.as_ptr();
    info.nShow = 1;
    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Safely open an existing local directory (rejecting UNC/device paths) via Windows `ShellExecuteExW`.
pub fn shell_open_folder(raw_path: &str) -> io::Result<()> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || trimmed.starts_with(r"\\") || trimmed.starts_with("//") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "UNC or empty paths are not permitted",
        ));
    }
    let p = Path::new(trimmed);
    let candidate = if p.is_file() {
        p.parent().unwrap_or(p)
    } else {
        p
    };
    if !candidate.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("directory does not exist: {}", candidate.display()),
        ));
    }
    let canon = fs::canonicalize(candidate)?;
    #[cfg(windows)]
    let display_path = {
        let s = canon.to_string_lossy();
        let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s).to_string();
        if stripped.starts_with(r"\\") || stripped.starts_with("UNC\\") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "network share folders are not permitted",
            ));
        }
        stripped
    };
    #[cfg(not(windows))]
    let display_path = canon.to_string_lossy().to_string();

    #[cfg(windows)]
    {
        shell_execute_wide("explore", &display_path)
    }
    #[cfg(not(windows))]
    {
        let _ = display_path;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_dirs_and_migrate_storage() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        let new_storage = dir.path().join("d-drive");

        let paths = AppPaths::with_data_dir(&data_dir, None);
        paths.ensure_dirs().unwrap();
        fs::write(paths.images_dir().join("base.qcow2"), b"fake-qcow2-bytes").unwrap();
        fs::write(paths.vm_dir().join("home.qcow2"), b"home-bytes").unwrap();

        let migrated = paths.migrate_storage_dir(&new_storage).unwrap();
        assert_eq!(migrated.storage_root(), new_storage.as_path());
        assert_eq!(
            fs::read(migrated.images_dir().join("base.qcow2")).unwrap(),
            b"fake-qcow2-bytes"
        );
        assert_eq!(
            fs::read(migrated.vm_dir().join("home.qcow2")).unwrap(),
            b"home-bytes"
        );
        assert!(!data_dir.join("images").exists());
        assert!(!data_dir.join("vm").exists());
    }

    #[test]
    fn migrate_storage_rejects_nested_subdirectory() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        let nested = data_dir.join("sub");
        let paths = AppPaths::with_data_dir(&data_dir, None);
        paths.ensure_dirs().unwrap();

        let err = paths.migrate_storage_dir(&nested).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn url_filename_and_instance_id_validation() {
        assert!(validate_localhost_url("http://127.0.0.1:8080/").is_ok());
        assert!(validate_localhost_url("https://localhost:8443/app").is_ok());
        assert!(validate_localhost_url("http://127.0.0.1:@evil.example/").is_err());
        assert!(validate_localhost_url("http://localhost:80@evil.example/").is_err());
        assert!(validate_localhost_url("http://127.0.0.1/").is_err());

        assert_eq!(
            sanitize_download_filename("/home/tinsley/D:evil.txt").unwrap(),
            "D_evil.txt"
        );
        assert_eq!(
            sanitize_download_filename("/home/tinsley/CON").unwrap(),
            "_CON"
        );
        assert_eq!(
            sanitize_download_filename("/home/tinsley/a.txt:stream").unwrap(),
            "a.txt_stream"
        );
        assert!(sanitize_download_filename("/home/tinsley/..").is_err());

        assert_eq!(sanitize_instance_id("Kali Lab"), "kali-lab");
        assert_eq!(sanitize_instance_id("CON"), "vm-con");
    }
}
