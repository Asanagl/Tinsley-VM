use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::OnceLock;

use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::arch::{CoreError, CoreResult, DoctorReport, FwCfgPayload, RuntimeState};
use crate::paths::AppPaths;
use crate::secrets::SecretsStore;

/// Structured JSONL event written to `%USERPROFILE%\.ntscvm-cage\logs\events.jsonl`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEvent {
    pub timestamp: String,
    pub level: String,
    pub category: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub details: Value,
}

/// Append a structured JSONL event to `logs/events.jsonl`.
pub fn append_event(
    paths: &AppPaths,
    level: &str,
    category: &str,
    message: &str,
    details: Value,
) -> CoreResult<()> {
    paths.ensure_dirs()?;
    let event = LogEvent {
        timestamp: Utc::now().to_rfc3339(),
        level: level.to_string(),
        category: category.to_string(),
        message: sanitize_text(message),
        details,
    };
    let line = sanitize_text(&serde_json::to_string(&event)?);
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.events_log_file())?;
    writeln!(file, "{line}")?;
    Ok(())
}

fn redaction_rules() -> &'static [(Regex, &'static str)] {
    static RULES: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    RULES.get_or_init(|| {
        vec![
            (
                Regex::new(r"(?i)(Bearer\s+)[A-Za-z0-9._\-+/=]{8,}").unwrap(),
                "${1}[REDACTED]",
            ),
            (
                Regex::new(
                    r#"(?i)(\\?"(?:agent_token|vnc_password|rdp_password|root_password|token|password)\\?"\s*:\s*\\?")[^"\\]*(\\?")"#,
                )
                .unwrap(),
                "${1}[REDACTED]${2}",
            ),
            (
                Regex::new(r"(?i)([?&]token=)[^&\s\x22'\\]+").unwrap(),
                "${1}[REDACTED]",
            ),
            (
                Regex::new(
                    r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----",
                )
                .unwrap(),
                "[REDACTED PRIVATE KEY]",
            ),
        ]
    })
}

/// Scrub Bearer tokens, agent_token/vnc_password/rdp_password JSON fields (including escaped
/// JSON strings inside JSONL), query `?token=...`, and SSH private keys from arbitrary text.
pub fn sanitize_text(input: &str) -> String {
    let mut out = input.to_string();
    for (re, repl) in redaction_rules() {
        out = re.replace_all(&out, *repl).into_owned();
    }
    out
}

fn sanitize_with_literals(input: &str, literals: &[String]) -> String {
    let mut out = sanitize_text(input);
    for secret in literals {
        if secret.len() >= 6 {
            out = out.replace(secret, "[REDACTED]");
        }
    }
    out
}

fn collect_active_secret_literals(paths: &AppPaths) -> Vec<String> {
    let mut secrets = Vec::new();
    if let Ok(raw) = fs::read_to_string(paths.secrets_file())
        && let Ok(store) = serde_json::from_str::<SecretsStore>(&raw)
    {
        if !store.vnc_password.is_empty() {
            secrets.push(store.vnc_password);
        }
        if !store.rdp_password.is_empty() {
            secrets.push(store.rdp_password);
        }
        for pw in store.instance_root_passwords.into_values() {
            if !pw.is_empty() {
                secrets.push(pw);
            }
        }
    }
    for vm_dir in paths.all_instance_vm_dirs_any() {
        let rt_file = vm_dir.join("runtime.json");
        if let Ok(raw) = fs::read_to_string(&rt_file)
            && let Ok(rt) = serde_json::from_str::<RuntimeState>(&raw)
            && let Some(tok) = rt.agent_token
            && !tok.is_empty()
        {
            secrets.push(tok);
        }
        let fw_file = vm_dir.join("fw_cfg.json");
        if let Ok(raw) = fs::read_to_string(&fw_file)
            && let Ok(fw) = serde_json::from_str::<FwCfgPayload>(&raw)
        {
            if !fw.agent_token.is_empty() {
                secrets.push(fw.agent_token);
            }
            if let Some(p) = fw.vnc_password
                && !p.is_empty()
            {
                secrets.push(p);
            }
            if let Some(p) = fw.rdp_password
                && !p.is_empty()
            {
                secrets.push(p);
            }
            if let Some(p) = fw.root_password
                && !p.is_empty()
            {
                secrets.push(p);
            }
        }
    }
    if let Ok(raw) = fs::read_to_string(paths.runtime_state_file())
        && let Ok(rt) = serde_json::from_str::<RuntimeState>(&raw)
        && let Some(tok) = rt.agent_token
        && !tok.is_empty()
    {
        secrets.push(tok);
    }
    if let Ok(raw) = fs::read_to_string(paths.fw_cfg_file())
        && let Ok(fw) = serde_json::from_str::<FwCfgPayload>(&raw)
        && !fw.agent_token.is_empty()
    {
        secrets.push(fw.agent_token);
    }
    secrets
}

/// Export a sanitized diagnostic zip archive (`docs/architecture-contracts.md` §1.4).
///
/// Strictly EXCLUDES:
/// - `secrets.json`
/// - `ssh/id_ed25519`
/// - `vm/fw_cfg.json`
///
/// Includes (regex + literal secret scrubbed):
/// - `doctor.json` (if provided)
/// - `config.json`
/// - `runtime.json` (with `agent_token` and any secret in `error_message` redacted)
/// - `logs/events.jsonl`
/// - `vm/serial.log` (last 512 KiB)
pub fn export_diagnostic_bundle(
    paths: &AppPaths,
    dest_zip: &Path,
    doctor: Option<&DoctorReport>,
) -> CoreResult<String> {
    if let Some(parent) = dest_zip.parent() {
        fs::create_dir_all(parent)?;
    }

    let secret_literals = collect_active_secret_literals(paths);

    let file = fs::File::create(dest_zip)?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    if let Some(report) = doctor {
        zip.start_file("doctor.json", options)
            .map_err(|e| CoreError::Other(format!("zip error: {e}")))?;
        let json = sanitize_with_literals(&serde_json::to_string_pretty(report)?, &secret_literals);
        zip.write_all(json.as_bytes())?;
    }

    if paths.config_file().is_file() {
        let raw = fs::read_to_string(paths.config_file())?;
        zip.start_file("config.json", options)
            .map_err(|e| CoreError::Other(format!("zip error: {e}")))?;
        zip.write_all(sanitize_with_literals(&raw, &secret_literals).as_bytes())?;
    }

    let mut bundled_runtime_paths = std::collections::HashSet::new();
    if paths.runtime_state_file().is_file() {
        let raw = fs::read_to_string(paths.runtime_state_file())?;
        let base_json = match serde_json::from_str::<RuntimeState>(&raw) {
            Ok(rt) => serde_json::to_string_pretty(&rt.sanitized())?,
            Err(_) => raw,
        };
        let sanitized_json = sanitize_with_literals(&base_json, &secret_literals);
        zip.start_file("runtime.json", options)
            .map_err(|e| CoreError::Other(format!("zip error: {e}")))?;
        zip.write_all(sanitized_json.as_bytes())?;
        bundled_runtime_paths.insert(paths.runtime_state_file());
    }

    if paths.events_log_file().is_file() {
        let raw = fs::read_to_string(paths.events_log_file())?;
        zip.start_file("logs/events.jsonl", options)
            .map_err(|e| CoreError::Other(format!("zip error: {e}")))?;
        zip.write_all(sanitize_with_literals(&raw, &secret_literals).as_bytes())?;
    }

    const MAX_SERIAL_BYTES: usize = 512 * 1024;
    if paths.last_provision_log_file().is_file() {
        let text = read_tail_lossy(&paths.last_provision_log_file(), MAX_SERIAL_BYTES)?;
        zip.start_file("logs/last-provision-failure.log", options)
            .map_err(|e| CoreError::Other(format!("zip error: {e}")))?;
        zip.write_all(sanitize_with_literals(&text, &secret_literals).as_bytes())?;
    }

    if paths.serial_log_file().is_file() {
        let text = read_tail_lossy(&paths.serial_log_file(), MAX_SERIAL_BYTES)?;
        zip.start_file("vm/serial.log", options)
            .map_err(|e| CoreError::Other(format!("zip error: {e}")))?;
        zip.write_all(sanitize_with_literals(&text, &secret_literals).as_bytes())?;
        bundled_runtime_paths.insert(paths.serial_log_file());
    }

    for vm_dir in paths.all_instance_vm_dirs_any() {
        let label = vm_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("instance");
        let rt_file = vm_dir.join("runtime.json");
        if rt_file.is_file() && !bundled_runtime_paths.contains(&rt_file) {
            let raw = fs::read_to_string(&rt_file)?;
            let base_json = match serde_json::from_str::<RuntimeState>(&raw) {
                Ok(rt) => serde_json::to_string_pretty(&rt.sanitized())?,
                Err(_) => raw,
            };
            let sanitized_json = sanitize_with_literals(&base_json, &secret_literals);
            zip.start_file(format!("vm/{label}/runtime.json"), options)
                .map_err(|e| CoreError::Other(format!("zip error: {e}")))?;
            zip.write_all(sanitized_json.as_bytes())?;
        }
        let slog = vm_dir.join("serial.log");
        if slog.is_file() && !bundled_runtime_paths.contains(&slog) {
            let text = read_tail_lossy(&slog, MAX_SERIAL_BYTES)?;
            zip.start_file(format!("vm/{label}/serial.log"), options)
                .map_err(|e| CoreError::Other(format!("zip error: {e}")))?;
            zip.write_all(sanitize_with_literals(&text, &secret_literals).as_bytes())?;
        }
    }

    zip.finish()
        .map_err(|e| CoreError::Other(format!("zip finish error: {e}")))?;

    Ok(dest_zip.to_string_lossy().into_owned())
}

/// Read up to the trailing `max_bytes` of a log file and scrub known secrets/tokens.
pub fn read_tail_sanitized(path: &Path, max_bytes: usize) -> CoreResult<String> {
    let raw = read_tail_lossy(path, max_bytes)?;
    Ok(sanitize_text(&raw))
}

fn read_tail_lossy(path: &Path, max_bytes: usize) -> CoreResult<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(path)?;
    let len = file.metadata()?.len();
    if len > max_bytes as u64 {
        file.seek(SeekFrom::End(-(max_bytes as i64)))?;
    }
    let mut buf = Vec::with_capacity(len.min(max_bytes as u64) as usize);
    file.read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn diagnostic_bundle_strips_secrets_escaped_json_and_error_message() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        paths.ensure_dirs().unwrap();

        // Populate sensitive files that MUST NOT appear in the bundle.
        fs::write(
            paths.secrets_file(),
            r#"{"vnc_password":"SUPER_SECRET_VNC","rdp_password":"SUPER_SECRET_RDP","instance_root_passwords":{"k1":"SUPER_SECRET_ROOT"}}"#,
        )
        .unwrap();
        fs::write(
            paths.ssh_private_key(),
            "-----BEGIN OPENSSH PRIVATE KEY-----\nSECRET\n-----END OPENSSH PRIVATE KEY-----",
        )
        .unwrap();
        fs::write(
            paths.fw_cfg_file(),
            r#"{"schema_version":1,"agent_token":"FWCFG_SECRET_TOKEN"}"#,
        )
        .unwrap();

        // Populate files that MUST appear sanitized (including error_message & escaped JSON).
        let rt = RuntimeState {
            agent_token: Some("abc123deadbeef9999".into()),
            error_message: Some(
                "failed calling ws://127.0.0.1:7700/v1/pty?token=ERR_QUERY_SECRET with SUPER_SECRET_VNC and SUPER_SECRET_ROOT".into(),
            ),
            ..Default::default()
        };
        fs::write(
            paths.runtime_state_file(),
            serde_json::to_string(&rt).unwrap(),
        )
        .unwrap();
        append_event(
            &paths,
            "info",
            "agent",
            r#"raw payload: {"agent_token":"ESCAPED_JSON_SECRET"} Bearer abc+/=12345678 ?token=xyz987654321"#,
            serde_json::json!({"agent_token": "abc123deadbeef9999", "note": "FWCFG_SECRET_TOKEN"}),
        )
        .unwrap();

        let dest = dir.path().join("diag.zip");
        export_diagnostic_bundle(&paths, &dest, None).unwrap();

        let file = fs::File::open(&dest).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut names = Vec::new();
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).unwrap();
            names.push(entry.name().to_string());
            let mut content = String::new();
            entry.read_to_string(&mut content).unwrap();
            assert!(!content.contains("abc123deadbeef9999"));
            assert!(!content.contains("xyz987654321"));
            assert!(!content.contains("SUPER_SECRET_VNC"));
            assert!(!content.contains("SUPER_SECRET_RDP"));
            assert!(!content.contains("SUPER_SECRET_ROOT"));
            assert!(!content.contains("FWCFG_SECRET_TOKEN"));
            assert!(!content.contains("ERR_QUERY_SECRET"));
            assert!(!content.contains("ESCAPED_JSON_SECRET"));
            assert!(!content.contains("abc+/=12345678"));
        }
        assert!(!names.iter().any(|n| n.contains("secrets.json")));
        assert!(!names.iter().any(|n| n.contains("id_ed25519")));
        assert!(!names.iter().any(|n| n.contains("fw_cfg.json")));
        assert!(names.contains(&"runtime.json".to_string()));
        assert!(names.contains(&"logs/events.jsonl".to_string()));
    }
}
