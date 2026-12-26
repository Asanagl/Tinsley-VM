use std::collections::HashMap;
use std::fs;
use std::path::Path;

use rand::RngCore;
use serde::{Deserialize, Serialize};
use ssh_key::{LineEnding, PrivateKey, rand_core::OsRng};

use crate::arch::{CoreError, CoreResult};
use crate::config::atomic_write_json;
use crate::paths::AppPaths;

/// Host-private credentials stored in `%USERPROFILE%\.tinsley-vm\secrets.json`.
///
/// MUST NEVER be included in diagnostic bundles (`docs/architecture-contracts.md` §1.4).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretsStore {
    pub vnc_password: String,
    pub rdp_password: String,
    #[serde(default)]
    pub instance_root_passwords: HashMap<String, String>,
}

impl Default for SecretsStore {
    fn default() -> Self {
        Self {
            vnc_password: generate_random_hex(12),
            rdp_password: generate_random_hex(12),
            instance_root_passwords: HashMap::new(),
        }
    }
}

/// Generate a cryptographically random lowercase hex string of `num_bytes * 2` hex characters.
pub fn generate_random_hex(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

/// Generate a fresh per-boot 256-bit (64 hex chars) Bearer token for `tinsley-agent`.
pub fn generate_agent_token() -> String {
    generate_random_hex(32)
}

/// Load `secrets.json` or generate and persist fresh credentials on first run.
pub fn load_or_create_secrets(paths: &AppPaths) -> CoreResult<SecretsStore> {
    paths.ensure_dirs()?;
    let file = paths.secrets_file();
    if file.exists() {
        let raw = fs::read_to_string(&file)?;
        let store: SecretsStore = serde_json::from_str(&raw)?;
        return Ok(store);
    }
    let store = SecretsStore::default();
    atomic_write_json(&file, &store)?;
    restrict_file_to_current_user(&file);
    Ok(store)
}

/// Persist `SecretsStore` atomically with strict current-user NTFS/POSIX permissions.
pub fn save_secrets(paths: &AppPaths, store: &SecretsStore) -> CoreResult<()> {
    paths.ensure_dirs()?;
    let file = paths.secrets_file();
    atomic_write_json(&file, store)?;
    restrict_file_to_current_user(&file);
    Ok(())
}

/// Set or overwrite the persisted root password for a specific VM instance.
pub fn set_instance_root_password(
    paths: &AppPaths,
    instance_id: &str,
    password: &str,
) -> CoreResult<()> {
    let mut store = load_or_create_secrets(paths)?;
    store
        .instance_root_passwords
        .insert(instance_id.to_string(), password.to_string());
    save_secrets(paths, &store)
}

/// Read the persisted root password for an instance, generating and saving one if missing.
pub fn get_or_create_instance_root_password(
    paths: &AppPaths,
    instance_id: &str,
) -> CoreResult<String> {
    let mut store = load_or_create_secrets(paths)?;
    if let Some(existing) = store
        .instance_root_passwords
        .get(instance_id)
        .filter(|s| !s.is_empty())
    {
        return Ok(existing.clone());
    }
    let generated = generate_random_hex(8);
    store
        .instance_root_passwords
        .insert(instance_id.to_string(), generated.clone());
    save_secrets(paths, &store)?;
    Ok(generated)
}

/// Remove an instance's persisted root password (on failed provision or deletion).
pub fn remove_instance_root_password(paths: &AppPaths, instance_id: &str) -> CoreResult<()> {
    let mut store = load_or_create_secrets(paths)?;
    if store.instance_root_passwords.remove(instance_id).is_some() {
        save_secrets(paths, &store)?;
    }
    Ok(())
}

/// Ensure an OpenSSH Ed25519 keypair exists under `%USERPROFILE%\.tinsley-vm\ssh\`.
///
/// Returns the OpenSSH public key string (`ssh-ed25519 AAAA... tinsley-host`).
pub fn ensure_ssh_keypair(paths: &AppPaths) -> CoreResult<String> {
    paths.ensure_dirs()?;
    let priv_path = paths.ssh_private_key();
    let pub_path = paths.ssh_public_key();

    if priv_path.exists() && pub_path.exists() {
        let pub_key = fs::read_to_string(&pub_path)?.trim().to_string();
        if !pub_key.is_empty() {
            restrict_file_to_current_user(&priv_path);
            return Ok(pub_key);
        }
    }

    let private_key = PrivateKey::random(&mut OsRng, ssh_key::Algorithm::Ed25519)
        .map_err(|e| CoreError::Other(format!("failed to generate ed25519 SSH key: {e}")))?;

    let priv_openssh = private_key
        .to_openssh(LineEnding::LF)
        .map_err(|e| CoreError::Other(format!("failed to encode ed25519 private key: {e}")))?;
    let mut pub_key = private_key.public_key().clone();
    pub_key.set_comment("tinsley-host");
    let pub_openssh = pub_key
        .to_openssh()
        .map_err(|e| CoreError::Other(format!("failed to encode ed25519 public key: {e}")))?;

    fs::write(&priv_path, priv_openssh.as_bytes())?;
    fs::write(&pub_path, format!("{pub_openssh}\n"))?;
    restrict_file_to_current_user(&priv_path);

    Ok(pub_openssh)
}

/// Generate `%USERPROFILE%\.tinsley-vm\ssh\config` pointing to `127.0.0.1:<ssh_port>`.
pub fn write_ssh_config(paths: &AppPaths, ssh_port: u16, guest_username: &str) -> CoreResult<()> {
    paths.ensure_dirs()?;
    let identity_path = paths.ssh_private_key().to_string_lossy().replace('\\', "/");
    let known_hosts = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let user = if guest_username.trim().is_empty() {
        "tinsley"
    } else {
        guest_username.trim()
    };

    let content = format!(
        "# Auto-generated by Tinsley-VM\n\
         Host tinsley tinsley-vm\n\
         \x20   HostName 127.0.0.1\n\
         \x20   Port {ssh_port}\n\
         \x20   User {user}\n\
         \x20   IdentityFile \"{identity_path}\"\n\
         \x20   IdentitiesOnly yes\n\
         \x20   StrictHostKeyChecking no\n\
         \x20   UserKnownHostsFile {known_hosts}\n\
         \x20   ServerAliveInterval 30\n\
         \x20   ServerAliveCountMax 3\n"
    );

    fs::write(paths.ssh_config_file(), content)?;
    Ok(())
}

#[cfg(unix)]
pub fn restrict_file_to_current_user(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

/// Restrict a sensitive file on Windows to owner-only Full Control (`*SID:(F)` / `<user>:F`)
/// with inheritance disabled so both reads by other local users and owner rewrites are safe.
#[cfg(not(unix))]
pub fn restrict_file_to_current_user(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;

        let icacls = crate::paths::windows_system_binary("icacls.exe");
        let whoami = crate::paths::windows_system_binary("whoami.exe");

        // Resolve the real current user SID via `whoami /user /fo csv /nh` (handles MSA/Entra/domain accounts),
        // falling back to `%USERNAME%` only if whoami fails.
        let mut sid_or_user: Option<String> = None;
        let mut who_cmd = Command::new(&whoami);
        who_cmd.creation_flags(0x0800_0000);
        if let Ok(out) = who_cmd.args(["/user", "/fo", "csv", "/nh"]).output()
            && out.status.success()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            if let Some(last_col) = text.trim().rsplit(',').next() {
                let sid = last_col.trim().trim_matches('"').trim();
                if sid.starts_with("S-1-") {
                    sid_or_user = Some(format!("*{sid}"));
                }
            }
        }
        if sid_or_user.is_none()
            && let Ok(user) = std::env::var("USERNAME")
        {
            let trimmed = user.trim();
            if !trimmed.is_empty() {
                sid_or_user = Some(trimmed.to_string());
            }
        }
        let Some(principal) = sid_or_user else {
            return;
        };

        let grant_arg = format!("{principal}:F");
        let mut cmd = Command::new(&icacls);
        cmd.creation_flags(0x0800_0000);
        let _ = cmd
            .arg(path)
            .args(["/inheritance:r", "/grant:r", &grant_arg])
            .output();
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
}

/// Validate that a single line looks like an OpenSSH public key (no newlines/control/Unicode breaks).
pub fn is_valid_ssh_public_key(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{0085}' | '\u{2028}' | '\u{2029}'))
    {
        return false;
    }
    const PREFIXES: &[&str] = &[
        "ssh-ed25519 ",
        "ssh-rsa ",
        "ecdsa-sha2-nistp256 ",
        "ecdsa-sha2-nistp384 ",
        "ecdsa-sha2-nistp521 ",
        "sk-ssh-ed25519@openssh.com ",
        "sk-ecdsa-sha2-nistp256@openssh.com ",
    ];
    PREFIXES.iter().any(|p| trimmed.starts_with(p)) && trimmed.split_whitespace().count() >= 2
}

/// Discover public keys inside a specific `.ssh` directory (`id_ed25519.pub`, `id_rsa.pub`, `id_ecdsa.pub`).
pub fn discover_host_ssh_public_keys_in(ssh_dir: &Path) -> Vec<String> {
    let mut keys = Vec::new();
    for file_name in ["id_ed25519.pub", "id_rsa.pub", "id_ecdsa.pub"] {
        let p = ssh_dir.join(file_name);
        if let Ok(raw) = fs::read_to_string(p) {
            for line in raw.lines() {
                let trimmed = line.trim();
                if is_valid_ssh_public_key(trimmed) && !keys.iter().any(|k| k == trimmed) {
                    keys.push(trimmed.to_string());
                }
            }
        }
    }
    keys
}

/// Discover public keys from the Windows host user's `%USERPROFILE%\.ssh\` (or `$HOME/.ssh/`).
pub fn discover_host_ssh_public_keys() -> Vec<String> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(std::path::PathBuf::from);
    let Some(home_dir) = home else {
        return Vec::new();
    };
    discover_host_ssh_public_keys_in(&home_dir.join(".ssh"))
}

/// Collect and deduplicate SSH public keys to inject into the guest (`app key` + optional host keys + custom keys).
pub fn collect_ssh_public_keys(
    paths: &AppPaths,
    import_host: bool,
    custom_keys: &[String],
) -> CoreResult<Vec<String>> {
    let mut merged = vec![ensure_ssh_keypair(paths)?];
    if import_host {
        for k in discover_host_ssh_public_keys() {
            if !merged.iter().any(|existing| existing == &k) {
                merged.push(k);
            }
        }
    }
    for k in custom_keys {
        let trimmed = k.trim();
        if is_valid_ssh_public_key(trimmed) && !merged.iter().any(|existing| existing == trimmed) {
            merged.push(trimmed.to_string());
        }
    }
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_tokens_keys_and_ssh_config() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);

        let token = generate_agent_token();
        assert_eq!(token.len(), 64);

        let secrets = load_or_create_secrets(&paths).unwrap();
        let secrets2 = load_or_create_secrets(&paths).unwrap();
        assert_eq!(secrets.vnc_password, secrets2.vnc_password);

        let pub1 = ensure_ssh_keypair(&paths).unwrap();
        assert!(pub1.starts_with("ssh-ed25519 "));
        assert!(pub1.ends_with("tinsley-host"));
        let pub2 = ensure_ssh_keypair(&paths).unwrap();
        assert_eq!(pub1, pub2);

        write_ssh_config(&paths, 54122, "tinsley-vm-kali-1").unwrap();
        let cfg_text = fs::read_to_string(paths.ssh_config_file()).unwrap();
        assert!(cfg_text.contains("Host tinsley tinsley-vm"));
        assert!(cfg_text.contains("Port 54122"));
        assert!(cfg_text.contains("User tinsley-vm-kali-1"));
        assert!(cfg_text.contains("Tinsley-VM"));

        set_instance_root_password(&paths, "kali-1", "custom-root-pw").unwrap();
        assert_eq!(
            get_or_create_instance_root_password(&paths, "kali-1").unwrap(),
            "custom-root-pw"
        );
        let generated = get_or_create_instance_root_password(&paths, "debian-1").unwrap();
        assert_eq!(generated.len(), 16);
        remove_instance_root_password(&paths, "kali-1").unwrap();
        assert_ne!(
            get_or_create_instance_root_password(&paths, "kali-1").unwrap(),
            "custom-root-pw"
        );
    }

    #[test]
    fn discovers_and_merges_host_and_custom_ssh_public_keys() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path().join("data"), None);
        let host_ssh = dir.path().join("host_ssh");
        fs::create_dir_all(&host_ssh).unwrap();
        fs::write(
            host_ssh.join("id_ed25519.pub"),
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIhostkey host@pc\nnot-a-valid-key\n",
        )
        .unwrap();
        fs::write(
            host_ssh.join("id_rsa.pub"),
            "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABgQCtest rsa@pc\n",
        )
        .unwrap();

        let discovered = discover_host_ssh_public_keys_in(&host_ssh);
        assert_eq!(discovered.len(), 2);
        assert!(discovered[0].starts_with("ssh-ed25519 "));
        assert!(discovered[1].starts_with("ssh-rsa "));

        let custom = vec![
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIcustom custom@laptop".to_string(),
            "invalid key".to_string(),
        ];
        let merged = collect_ssh_public_keys(&paths, false, &custom).unwrap();
        assert_eq!(merged.len(), 2);
        assert!(merged[0].ends_with("tinsley-host"));
        assert_eq!(
            merged[1],
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIcustom custom@laptop"
        );
    }
}
