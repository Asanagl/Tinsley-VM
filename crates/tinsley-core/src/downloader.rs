use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use reqwest::header::{CONTENT_RANGE, RANGE};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};
use tokio::fs::OpenOptions;
use tokio::io::AsyncWriteExt;

use crate::arch::{
    CoreError, CoreResult, DistroId, DownloadPhase, DownloadProgress, ImageTier, MirrorProbe,
};
use crate::paths::AppPaths;

/// Top-level schema of `images-manifest.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageManifest {
    #[serde(default = "default_schema_v1", alias = "schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub channel: String,
    #[serde(default, alias = "updated_at")]
    pub updated_at: String,
    pub images: Vec<ImageManifestEntry>,
}

fn default_schema_v1() -> u32 {
    1
}

fn default_kind() -> String {
    "prebuilt".to_string()
}

fn default_algorithm() -> String {
    "SHA256".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageManifestEntry {
    pub id: String,
    #[serde(default)]
    pub distro: Option<DistroId>,
    #[serde(default = "default_kind")]
    pub kind: String,
    pub variant: ImageTier,
    pub version: String,
    pub filename: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, alias = "backing_file")]
    pub backing_file: Option<String>,
    #[serde(default, alias = "archive_format")]
    pub archive_format: Option<String>,
    #[serde(default, alias = "size_bytes")]
    pub size_bytes: u64,
    #[serde(default = "default_algorithm")]
    pub algorithm: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default, alias = "checksum_url")]
    pub checksum_url: Option<String>,
    #[serde(default, alias = "checksum_mirrors")]
    pub checksum_mirrors: Vec<String>,
    #[serde(default, alias = "checksum_filename")]
    pub checksum_filename: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub mirrors: Vec<MirrorSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorSource {
    pub name: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub priority: u32,
    pub url: String,
}

/// Readiness snapshot of local base & desktop images (`docs/architecture-contracts.md` §2.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageStatusSnapshot {
    pub base_ready: bool,
    pub desktop_ready: bool,
    pub active_tier: ImageTier,
    pub storage_dir: String,
    pub base_size_bytes: Option<u64>,
    pub desktop_size_bytes: Option<u64>,
}

impl ImageManifest {
    pub fn load_from_file(path: &Path) -> CoreResult<Self> {
        let raw = fs::read_to_string(path)?;
        let manifest: Self = serde_json::from_str(&raw)?;
        Ok(manifest)
    }

    pub fn find_tier(&self, tier: ImageTier) -> Option<&ImageManifestEntry> {
        self.images.iter().find(|img| {
            img.variant == tier
                && img.kind == "prebuilt"
                && img.status.as_deref() != Some("deprecated")
        })
    }

    pub fn find_cloud_distro(&self, distro: DistroId) -> Option<&ImageManifestEntry> {
        self.images.iter().find(|img| {
            img.kind == "cloud"
                && img.distro == Some(distro)
                && img.status.as_deref() != Some("deprecated")
        })
    }

    pub fn find_distro_image(
        &self,
        distro: DistroId,
        prefer_prebuilt_tier: Option<ImageTier>,
    ) -> Option<&ImageManifestEntry> {
        if let Some(tier) = prefer_prebuilt_tier
            && let Some(prebuilt) = self.images.iter().find(|img| {
                img.kind == "prebuilt"
                    && img.distro == Some(distro)
                    && img.variant == tier
                    && img.status.as_deref() != Some("deprecated")
            })
        {
            return Some(prebuilt);
        }
        self.find_cloud_distro(distro)
    }
}

/// Locate `images-manifest.json` using packaged NSIS/MSIX read-only & user-data search order:
/// 1. `TINSLEY_IMAGES_MANIFEST` environment variable
/// 2. `<data_dir>/images-manifest.json`
/// 3. `<exe_dir>/images-manifest.json`
/// 4. `<exe_dir>/resources/images-manifest.json`
/// 5. `<cwd>/images-manifest.json`
/// 6. `<exe_dir>` ancestor directories (dev workspace runs)
pub fn find_images_manifest() -> Option<PathBuf> {
    let data_dir = AppPaths::discover(None)
        .ok()
        .map(|p| p.data_dir().to_path_buf());
    find_images_manifest_inner(data_dir.as_deref())
}

/// Locate `images-manifest.json` using an explicit `AppPaths` data directory.
pub fn find_images_manifest_for_paths(paths: &AppPaths) -> Option<PathBuf> {
    find_images_manifest_inner(Some(paths.data_dir()))
}

fn find_images_manifest_inner(data_dir: Option<&Path>) -> Option<PathBuf> {
    let env_path = std::env::var("TINSLEY_IMAGES_MANIFEST")
        .ok()
        .map(PathBuf::from);
    let exe_path = std::env::current_exe().ok();
    let exe_dir = exe_path.as_deref().and_then(|p| p.parent());
    let cwd = std::env::current_dir().ok();
    resolve_images_manifest(env_path.as_deref(), data_dir, exe_dir, cwd.as_deref())
}

/// Pure, testable manifest path resolver for NSIS, MSIX (`WindowsApps`), and dev layouts.
pub fn resolve_images_manifest(
    env_override: Option<&Path>,
    data_dir: Option<&Path>,
    exe_dir: Option<&Path>,
    cwd: Option<&Path>,
) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(p) = env_override {
        candidates.push(p.to_path_buf());
    }
    if let Some(d) = data_dir {
        candidates.push(d.join("images-manifest.json"));
    }
    if let Some(e) = exe_dir {
        candidates.push(e.join("images-manifest.json"));
        candidates.push(e.join("resources").join("images-manifest.json"));
    }
    #[cfg(debug_assertions)]
    if let Some(c) = cwd {
        candidates.push(c.join("images-manifest.json"));
    }
    #[cfg(not(debug_assertions))]
    let _ = cwd;
    if let Some(e) = exe_dir {
        for ancestor in e.ancestors().skip(1).take(6) {
            candidates.push(ancestor.join("images-manifest.json"));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Inspect local `images/` directory and return an `ImageStatusSnapshot`.
pub fn get_image_status(paths: &AppPaths, active_tier: ImageTier) -> ImageStatusSnapshot {
    let base_path = find_local_tier_image(paths, ImageTier::Base);
    let desktop_path = find_local_tier_image(paths, ImageTier::Desktop);

    let base_size_bytes = base_path
        .as_ref()
        .and_then(|p| fs::metadata(p).ok())
        .map(|m| m.len());
    let desktop_size_bytes = desktop_path
        .as_ref()
        .and_then(|p| fs::metadata(p).ok())
        .map(|m| m.len());

    ImageStatusSnapshot {
        base_ready: base_size_bytes.is_some(),
        desktop_ready: desktop_size_bytes.is_some(),
        active_tier,
        storage_dir: paths.storage_root().to_string_lossy().into_owned(),
        base_size_bytes,
        desktop_size_bytes,
    }
}

/// Find the installed `.qcow2` file for `tier` inside `<storage_root>/images/`.
///
/// Prefers the exact `entry.filename` listed in `images-manifest.json` (avoiding lexicographic
/// semver misordering like `0.10.0` vs `0.2.0`), falling back to prefix scan when no manifest exists.
pub fn find_local_tier_image(paths: &AppPaths, tier: ImageTier) -> Option<PathBuf> {
    let images_dir = paths.images_dir();
    if !images_dir.is_dir() {
        return None;
    }

    if let Some(manifest_path) = find_images_manifest_for_paths(paths)
        && let Ok(manifest) = ImageManifest::load_from_file(&manifest_path)
        && let Some(entry) = manifest.find_tier(tier)
    {
        let exact = images_dir.join(&entry.filename);
        if exact.is_file() {
            return Some(exact);
        }
    }

    let prefix = format!("{}-", tier.artifact_id());
    let mut matches: Vec<PathBuf> = fs::read_dir(&images_dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension().and_then(|e| e.to_str()) == Some("qcow2")
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(&prefix))
        })
        .collect();
    matches.sort();
    matches.pop()
}

/// Find a locally cached `.qcow2` image for a given distro (cloud image first, or prebuilt fallback).
pub fn find_local_distro_image(
    paths: &AppPaths,
    distro: DistroId,
    prebuilt_tier: Option<ImageTier>,
) -> Option<PathBuf> {
    let images_dir = paths.images_dir();
    if !images_dir.is_dir() {
        return None;
    }

    if let Some(manifest_path) = find_images_manifest_for_paths(paths)
        && let Ok(manifest) = ImageManifest::load_from_file(&manifest_path)
    {
        if let Some(tier) = prebuilt_tier
            && let Some(entry) = manifest.find_distro_image(distro, Some(tier))
        {
            let p = images_dir.join(&entry.filename);
            if p.is_file() {
                return Some(p);
            }
        }
        if let Some(cloud_entry) = manifest.find_cloud_distro(distro) {
            let p = images_dir.join(&cloud_entry.filename);
            if p.is_file() {
                return Some(p);
            }
        }
    }

    let fallback_name = match distro {
        DistroId::Debian13 => "debian13-cloud-amd64.qcow2",
        DistroId::Ubuntu2404 => "ubuntu2404-cloud-amd64.qcow2",
        DistroId::CentosStream9 => "centos-stream9-cloud-amd64.qcow2",
        DistroId::Fedora42 => "fedora42-cloud-amd64.qcow2",
        DistroId::Kali => "kali-cloud-amd64.qcow2",
    };
    let candidate = images_dir.join(fallback_name);
    if candidate.is_file() {
        return Some(candidate);
    }
    if distro == DistroId::Debian13 {
        return find_local_tier_image(paths, prebuilt_tier.unwrap_or(ImageTier::Base));
    }
    None
}

/// Match a filename against a simple glob pattern containing at most `*` wildcards.
fn matches_glob(pattern: &str, candidate: &str) -> bool {
    if !pattern.contains('*') {
        return pattern == candidate;
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    let mut rest = candidate;
    for (idx, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if idx == 0 {
            let Some(after) = rest.strip_prefix(part) else {
                return false;
            };
            rest = after;
        } else if idx == parts.len() - 1 {
            return rest.ends_with(part);
        } else if let Some(pos) = rest.find(part) {
            rest = &rest[pos + part.len()..];
        } else {
            return false;
        }
    }
    true
}

fn validate_single_filename(raw: &str) -> CoreResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.chars().any(|c| c.is_control())
    {
        return Err(CoreError::DownloadError(format!(
            "unsafe manifest or checksum filename `{raw}`"
        )));
    }
    let mut comps = Path::new(trimmed).components();
    match (comps.next(), comps.next()) {
        (Some(std::path::Component::Normal(_)), None) => Ok(trimmed.to_string()),
        _ => Err(CoreError::DownloadError(format!("unsafe filename `{raw}`"))),
    }
}

/// Explicit HTTP `User-Agent` sent on manifest checksum fetches and image downloads.
/// Some upstream origins (e.g. `cloud.centos.org`) reject empty User-Agent requests with 403/502.
pub const DOWNLOAD_USER_AGENT: &str = concat!("Tinsley-VM/", env!("CARGO_PKG_VERSION"));

/// Build an HTTP client that NEVER silently inherits ambient/system proxy settings.
/// When `proxy_port` is `None`, all requests connect directly; when `Some(port)`, all
/// requests route explicitly through `http://127.0.0.1:<port>`.
pub fn build_download_http_client(
    proxy_port: Option<u16>,
    connect_timeout: Option<Duration>,
    read_timeout: Option<Duration>,
    total_timeout: Option<Duration>,
) -> CoreResult<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .user_agent(DOWNLOAD_USER_AGENT);
    if let Some(t) = connect_timeout {
        builder = builder.connect_timeout(t);
    }
    if let Some(t) = read_timeout {
        builder = builder.read_timeout(t);
    }
    if let Some(t) = total_timeout {
        builder = builder.timeout(t);
    }
    if let Some(port) = proxy_port {
        if port == 0 {
            return Err(CoreError::DownloadError(
                "download proxy port must be 1..=65535".into(),
            ));
        }
        let proxy_url = format!("http://127.0.0.1:{port}");
        let proxy = reqwest::Proxy::all(&proxy_url)
            .map_err(|e| CoreError::DownloadError(format!("invalid proxy `{proxy_url}`: {e}")))?;
        builder = builder.proxy(proxy);
    }
    builder
        .build()
        .map_err(|e| CoreError::DownloadError(e.to_string()))
}

/// Probe mirrors for a manifest entry, resolving `{{FILENAME}}` if needed (e.g. Kali).
pub async fn probe_entry_mirrors(
    entry: &ImageManifestEntry,
    timeout: Duration,
) -> Vec<MirrorProbe> {
    probe_entry_mirrors_with_proxy(entry, timeout, None).await
}

/// Probe mirrors for a manifest entry using explicit direct (`None`) or localhost proxy (`Some(port)`).
pub async fn probe_entry_mirrors_with_proxy(
    entry: &ImageManifestEntry,
    timeout: Duration,
    proxy_port: Option<u16>,
) -> Vec<MirrorProbe> {
    let resolved_name = if entry.mirrors.iter().any(|m| m.url.contains("{{FILENAME}}")) {
        resolve_entry_checksum_with_proxy(entry, proxy_port)
            .await
            .ok()
            .and_then(|(n, _)| n)
    } else {
        entry.checksum_filename.clone()
    };
    let resolved: Vec<MirrorSource> = entry
        .mirrors
        .iter()
        .map(|m| {
            let url = if let Some(ref fname) = resolved_name {
                m.url.replace("{{FILENAME}}", fname)
            } else {
                m.url.clone()
            };
            MirrorSource {
                name: m.name.clone(),
                region: m.region.clone(),
                priority: m.priority,
                url,
            }
        })
        .collect();
    probe_mirrors_with_proxy(&resolved, timeout, proxy_port).await
}

/// Parse GNU (`<hash>  <name>`) or BSD/Fedora (`SHA256 (<name>) = <hash>`) checksum files.
/// Returns `(resolved_filename, lowercase_hex_digest)` when a matching entry is found.
pub fn parse_checksum_file(
    body: &str,
    filename_pattern: &str,
    algorithm: &str,
) -> Option<(String, String)> {
    let expected_len = if algorithm.eq_ignore_ascii_case("SHA512") {
        128
    } else {
        64
    };
    let mut best: Option<(String, String)> = None;

    for raw_line in body.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("-----") {
            continue;
        }
        // BSD style: SHA256 (filename) = hexhash
        if let Some(open) = line.find('(')
            && let Some(close) = line[open + 1..].find(") = ")
        {
            let name = line[open + 1..open + 1 + close].trim();
            let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
            let hash = line[open + 1 + close + 4..].trim();
            if hash.len() == expected_len
                && hash.chars().all(|c| c.is_ascii_hexdigit())
                && (matches_glob(filename_pattern, name) || matches_glob(filename_pattern, base))
                && validate_single_filename(base).is_ok()
            {
                best = Some((base.to_string(), hash.to_ascii_lowercase()));
            }
            continue;
        }
        // GNU style: hexhash  [*]filename
        let mut parts = line.split_whitespace();
        if let (Some(hash), Some(raw_name)) = (parts.next(), parts.next())
            && hash.len() == expected_len
            && hash.chars().all(|c| c.is_ascii_hexdigit())
        {
            let name = raw_name.trim_start_matches('*');
            let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
            if (matches_glob(filename_pattern, name) || matches_glob(filename_pattern, base))
                && validate_single_filename(base).is_ok()
            {
                best = Some((base.to_string(), hash.to_ascii_lowercase()));
            }
        }
    }
    best
}

/// Resolve dynamic upstream checksum & optional resolved archive filename for cloud images.
pub async fn resolve_entry_checksum(
    entry: &ImageManifestEntry,
) -> CoreResult<(Option<String>, String)> {
    resolve_entry_checksum_with_proxy(entry, None).await
}

/// Resolve dynamic upstream checksum using explicit direct (`None`) or localhost proxy (`Some(port)`).
pub async fn resolve_entry_checksum_with_proxy(
    entry: &ImageManifestEntry,
    proxy_port: Option<u16>,
) -> CoreResult<(Option<String>, String)> {
    let alg = if entry.algorithm.is_empty() {
        "SHA256"
    } else {
        entry.algorithm.as_str()
    };
    if is_real_hash_for(&entry.sha256, alg) {
        return Ok((entry.checksum_filename.clone(), entry.sha256.clone()));
    }
    let mut candidate_urls: Vec<&str> = Vec::new();
    if let Some(ref primary) = entry.checksum_url {
        let trimmed = primary.trim();
        if !trimmed.is_empty() && !candidate_urls.contains(&trimmed) {
            candidate_urls.push(trimmed);
        }
    }
    for mirror in &entry.checksum_mirrors {
        let trimmed = mirror.trim();
        if !trimmed.is_empty() && !candidate_urls.contains(&trimmed) {
            candidate_urls.push(trimmed);
        }
    }
    if candidate_urls.is_empty() {
        return Err(CoreError::DownloadError(format!(
            "manifest entry `{}` has neither a static digest nor a checksumUrl",
            entry.id
        )));
    }
    let pattern = entry
        .checksum_filename
        .as_deref()
        .unwrap_or(entry.filename.as_str());
    let client = build_download_http_client(
        proxy_port,
        Some(Duration::from_secs(10)),
        None,
        Some(Duration::from_secs(20)),
    )?;
    let mut last_err = String::new();
    for sums_url in candidate_urls {
        for attempt in 1..=2 {
            let fetch_res = async {
                let body = client
                    .get(sums_url)
                    .send()
                    .await
                    .map_err(|e| format!("failed to fetch checksum from {sums_url}: {e}"))?
                    .error_for_status()
                    .map_err(|e| format!("checksum endpoint error for {sums_url}: {e}"))?
                    .text()
                    .await
                    .map_err(|e| format!("failed to read checksum body from {sums_url}: {e}"))?;
                parse_checksum_file(&body, pattern, alg).ok_or_else(|| {
                    format!("checksum entry matching `{pattern}` ({alg}) not found at {sums_url}")
                })
            }
            .await;
            match fetch_res {
                Ok((resolved_name, hash)) => return Ok((Some(resolved_name), hash)),
                Err(err) => {
                    last_err = err;
                    if attempt == 1 {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                }
            }
        }
    }
    Err(CoreError::DownloadError(last_err))
}

/// Concurrently probe mirrors using HTTP `Range: bytes=0-65535` to measure TTFB latency (direct).
pub async fn probe_mirrors(mirrors: &[MirrorSource], probe_timeout: Duration) -> Vec<MirrorProbe> {
    probe_mirrors_with_proxy(mirrors, probe_timeout, None).await
}

/// Concurrently probe mirrors using explicit direct (`None`) or localhost proxy (`Some(port)`).
pub async fn probe_mirrors_with_proxy(
    mirrors: &[MirrorSource],
    probe_timeout: Duration,
    proxy_port: Option<u16>,
) -> Vec<MirrorProbe> {
    let client = build_download_http_client(proxy_port, None, None, Some(probe_timeout))
        .unwrap_or_else(|_| {
            reqwest::Client::builder()
                .no_proxy()
                .user_agent(DOWNLOAD_USER_AGENT)
                .build()
                .unwrap_or_default()
        });

    let mut handles = Vec::with_capacity(mirrors.len());
    for mirror in mirrors {
        let client = client.clone();
        let name = mirror.name.clone();
        let url = mirror.url.clone();
        handles.push(tokio::spawn(async move {
            let started = Instant::now();
            let resp = client.get(&url).header(RANGE, "bytes=0-65535").send().await;
            let latency_ms = match resp {
                Ok(r) if r.status().is_success() || r.status().as_u16() == 206 => {
                    Some(started.elapsed().as_millis().max(1) as u64)
                }
                _ => None,
            };
            MirrorProbe {
                name,
                url,
                latency_ms,
                selected: false,
            }
        }));
    }

    let mut results = Vec::with_capacity(handles.len());
    for h in handles {
        if let Ok(probe) = h.await {
            results.push(probe);
        }
    }

    // Sort reachable mirrors by lowest latency, keeping unreachable ones at the end.
    results.sort_by_key(|p| p.latency_ms.unwrap_or(u64::MAX));
    if let Some(first) = results.first_mut()
        && first.latency_ms.is_some()
    {
        first.selected = true;
    }
    results
}

/// Download an image artifact using concurrent mirror probing, `.part` HTTP Range resume,
/// mirror failover, streaming SHA-256/SHA-512 verification, optional archive conversion, and atomic rename.
pub async fn download_image<F>(
    paths: &AppPaths,
    entry: &ImageManifestEntry,
    on_progress: F,
) -> CoreResult<PathBuf>
where
    F: FnMut(DownloadProgress) + Send,
{
    download_image_with_proxy(paths, entry, None, on_progress).await
}

/// Download an image artifact using explicit direct (`None`) or localhost proxy (`Some(port)`).
pub async fn download_image_with_proxy<F>(
    paths: &AppPaths,
    entry: &ImageManifestEntry,
    proxy_port: Option<u16>,
    mut on_progress: F,
) -> CoreResult<PathBuf>
where
    F: FnMut(DownloadProgress) + Send,
{
    paths.ensure_dirs()?;
    let alg = if entry.algorithm.is_empty() {
        "SHA256"
    } else {
        entry.algorithm.as_str()
    };

    let safe_filename = validate_single_filename(&entry.filename)?;
    let _safe_id = validate_single_filename(&entry.id)?;
    let final_path = paths.images_dir().join(&safe_filename);
    let sidecar_sha_path = paths
        .images_dir()
        .join(format!("{safe_filename}.verified.sha256"));

    // Resolve expected digest (either static in manifest or fetched dynamically from official HTTPS checksumUrl).
    let (resolved_remote_name, expected_digest) = if is_real_hash_for(&entry.sha256, alg) {
        (entry.checksum_filename.clone(), entry.sha256.clone())
    } else if entry.checksum_url.is_some() || !entry.checksum_mirrors.is_empty() {
        match resolve_entry_checksum_with_proxy(entry, proxy_port).await {
            Ok((name, hash)) => (name, hash),
            Err(err) => {
                // If an already verified local cloud image + sidecar matches offline, allow reuse.
                if final_path.is_file()
                    && let Ok(cached_sha) = fs::read_to_string(&sidecar_sha_path)
                {
                    let trimmed = cached_sha.trim().to_string();
                    if is_real_sha256(&trimmed) {
                        let check_path = final_path.clone();
                        let exp_clone = trimmed.clone();
                        let ok = tokio::task::spawn_blocking(move || {
                            verify_file_hash(&check_path, &exp_clone, "SHA256").is_ok()
                        })
                        .await
                        .unwrap_or(false);
                        if ok {
                            let size = fs::metadata(&final_path)?.len();
                            on_progress(DownloadProgress {
                                tier: entry.variant,
                                distro: entry.distro,
                                mirror_name: "local-cache".into(),
                                downloaded_bytes: size,
                                total_bytes: size,
                                speed_bps: 0,
                                phase: DownloadPhase::Done,
                                step_index: None,
                                step_total: None,
                                stage_message: None,
                                sha256: Some(trimmed),
                                error: None,
                            });
                            return Ok(final_path);
                        }
                    }
                }
                return Err(err);
            }
        }
    } else {
        return Err(CoreError::DownloadError(format!(
            "manifest entry `{}` is missing a valid {} digest (got `{}`)",
            entry.id, alg, entry.sha256
        )));
    };

    if let Some(ref remote_name) = resolved_remote_name {
        validate_single_filename(remote_name)?;
    }

    // Short-circuit if final image is already cached & verified.
    if final_path.is_file() {
        let check_path = final_path.clone();
        let expected_for_check = if entry.archive_format.is_some() {
            fs::read_to_string(&sidecar_sha_path)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| is_real_sha256(s))
        } else {
            Some(expected_digest.clone())
        };
        if let Some(exp) = expected_for_check {
            let check_alg = if entry.archive_format.is_some() {
                "SHA256".to_string()
            } else {
                alg.to_string()
            };
            let exp_clone = exp.clone();
            let verified = tokio::task::spawn_blocking(move || {
                verify_file_hash(&check_path, &exp_clone, &check_alg)
            })
            .await
            .map_err(|e| CoreError::DownloadError(format!("hash task failed: {e}")))?;
            if verified.is_ok() {
                let size = fs::metadata(&final_path)?.len();
                on_progress(DownloadProgress {
                    tier: entry.variant,
                    distro: entry.distro,
                    mirror_name: "local-cache".into(),
                    downloaded_bytes: size,
                    total_bytes: size,
                    speed_bps: 0,
                    phase: DownloadPhase::Done,
                    step_index: None,
                    step_total: None,
                    stage_message: None,
                    sha256: Some(exp),
                    error: None,
                });
                return Ok(final_path);
            }
        }
    }

    if entry.mirrors.is_empty() {
        return Err(CoreError::DownloadError(format!(
            "no mirrors configured for {}",
            entry.id
        )));
    }

    let resolved_mirrors: Vec<MirrorSource> = entry
        .mirrors
        .iter()
        .map(|m| {
            let url = if let Some(ref fname) = resolved_remote_name {
                m.url.replace("{{FILENAME}}", fname)
            } else {
                m.url.clone()
            };
            MirrorSource {
                name: m.name.clone(),
                region: m.region.clone(),
                priority: m.priority,
                url,
            }
        })
        .collect();

    let part_name =
        validate_single_filename(resolved_remote_name.as_deref().unwrap_or(&safe_filename))?;
    let part_path = paths.downloads_dir().join(format!("{part_name}.part"));

    on_progress(DownloadProgress {
        tier: entry.variant,
        distro: entry.distro,
        mirror_name: String::new(),
        downloaded_bytes: 0,
        total_bytes: entry.size_bytes,
        speed_bps: 0,
        phase: DownloadPhase::Probing,
        step_index: None,
        step_total: None,
        stage_message: None,
        sha256: None,
        error: None,
    });

    let probes =
        probe_mirrors_with_proxy(&resolved_mirrors, Duration::from_secs(5), proxy_port).await;
    let ordered_mirrors: Vec<MirrorSource> = probes
        .into_iter()
        .map(|p| MirrorSource {
            name: p.name,
            region: String::new(),
            priority: 0,
            url: p.url,
        })
        .collect();

    let client = build_download_http_client(
        proxy_port,
        Some(Duration::from_secs(10)),
        Some(Duration::from_secs(30)),
        None,
    )?;

    let mut last_error: Option<CoreError> = None;

    for mirror in ordered_mirrors {
        // Retry once from byte 0 if a previously resumed .part fails range/hash validation.
        for clean_retry in [false, true] {
            if clean_retry {
                let _ = fs::remove_file(&part_path);
            }
            let had_prefix = fs::metadata(&part_path)
                .map(|m| m.len() > 0)
                .unwrap_or(false);
            match download_from_single_mirror(&client, &mirror, &part_path, entry, &mut on_progress)
                .await
            {
                Ok(()) => {
                    on_progress(DownloadProgress {
                        tier: entry.variant,
                        distro: entry.distro,
                        mirror_name: mirror.name.clone(),
                        downloaded_bytes: fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0),
                        total_bytes: entry.size_bytes,
                        speed_bps: 0,
                        phase: DownloadPhase::Verifying,
                        step_index: None,
                        step_total: None,
                        stage_message: None,
                        sha256: None,
                        error: None,
                    });

                    let hash_path = part_path.clone();
                    let alg_owned = alg.to_string();
                    let actual_hash = tokio::task::spawn_blocking(move || {
                        compute_file_hash(&hash_path, &alg_owned)
                    })
                    .await
                    .map_err(|e| CoreError::DownloadError(format!("hash task failed: {e}")))??;

                    if !actual_hash.eq_ignore_ascii_case(&expected_digest) {
                        let _ = fs::remove_file(&part_path);
                        let err = CoreError::HashMismatch {
                            artifact: entry.filename.clone(),
                            expected: expected_digest.clone(),
                            actual: actual_hash,
                        };
                        last_error = Some(err);
                        if had_prefix && !clean_retry {
                            continue;
                        }
                        break;
                    }

                    if entry.archive_format.as_deref() == Some("tar.xz") {
                        on_progress(DownloadProgress {
                            tier: entry.variant,
                            distro: entry.distro,
                            mirror_name: mirror.name.clone(),
                            downloaded_bytes: fs::metadata(&part_path)
                                .map(|m| m.len())
                                .unwrap_or(0),
                            total_bytes: entry.size_bytes,
                            speed_bps: 0,
                            phase: DownloadPhase::Extracting,
                            step_index: None,
                            step_total: None,
                            stage_message: Some(
                                "Extracting and converting raw disk to qcow2...".into(),
                            ),
                            sha256: None,
                            error: None,
                        });
                        let qemu_img = paths.qemu_img_binary().ok_or_else(|| {
                            CoreError::DiskImageError(
                                "qemu-img binary not found for tar.xz conversion".into(),
                            )
                        })?;
                        let extract_dir =
                            paths.downloads_dir().join(format!("{}.extract", _safe_id));
                        let part_owned = part_path.clone();
                        let final_owned = final_path.clone();
                        tokio::task::spawn_blocking(move || {
                            extract_tar_xz_raw_to_qcow2(
                                &part_owned,
                                &extract_dir,
                                &qemu_img,
                                &final_owned,
                            )
                        })
                        .await
                        .map_err(|e| {
                            CoreError::DownloadError(format!("extract task failed: {e}"))
                        })??;
                        let _ = fs::remove_file(&part_path);
                    } else {
                        // Atomic move into images/ without pre-deleting existing cached file on failure.
                        if fs::rename(&part_path, &final_path).is_err() {
                            let src = part_path.clone();
                            let tmp_dst = final_path.with_extension("qcow2.stage");
                            let final_dst = final_path.clone();
                            tokio::task::spawn_blocking(move || -> std::io::Result<()> {
                                fs::copy(&src, &tmp_dst)?;
                                if let Err(e) = replace_file_preserving(&tmp_dst, &final_dst) {
                                    let _ = fs::remove_file(&tmp_dst);
                                    return Err(e);
                                }
                                let _ = fs::remove_file(&src);
                                Ok(())
                            })
                            .await
                            .map_err(|e| {
                                CoreError::DownloadError(format!("copy task failed: {e}"))
                            })??;
                        }
                    }

                    let final_sha256_path = final_path.clone();
                    let final_sha256 = tokio::task::spawn_blocking(move || {
                        compute_file_sha256(&final_sha256_path)
                    })
                    .await
                    .map_err(|e| CoreError::DownloadError(format!("hash task failed: {e}")))??;
                    let _ = fs::write(&sidecar_sha_path, format!("{final_sha256}\n"));

                    let final_size = fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0);
                    on_progress(DownloadProgress {
                        tier: entry.variant,
                        distro: entry.distro,
                        mirror_name: mirror.name,
                        downloaded_bytes: final_size,
                        total_bytes: final_size,
                        speed_bps: 0,
                        phase: DownloadPhase::Done,
                        step_index: None,
                        step_total: None,
                        stage_message: None,
                        sha256: Some(final_sha256),
                        error: None,
                    });
                    return Ok(final_path);
                }
                Err(err) => {
                    last_error = Some(err);
                    // Drop partial prefix before failing over to a different mirror so Range bytes don't mix.
                    if had_prefix && !clean_retry {
                        continue;
                    }
                    let _ = fs::remove_file(&part_path);
                    break;
                }
            }
        }
    }

    let final_err = last_error.unwrap_or_else(|| {
        CoreError::DownloadError(format!("all mirrors failed for {}", entry.id))
    });
    on_progress(DownloadProgress {
        tier: entry.variant,
        distro: entry.distro,
        mirror_name: String::new(),
        downloaded_bytes: 0,
        total_bytes: entry.size_bytes,
        speed_bps: 0,
        phase: DownloadPhase::Error,
        step_index: None,
        step_total: None,
        stage_message: None,
        sha256: None,
        error: Some(final_err.to_string()),
    });
    Err(final_err)
}

struct DirCleanupGuard<'a>(&'a Path);
impl Drop for DirCleanupGuard<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.0);
    }
}

#[cfg(windows)]
fn replace_file_preserving(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MoveFileExW};
    let s: Vec<u16> = src
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let d: Vec<u16> = dst
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let ok = unsafe { MoveFileExW(s.as_ptr(), d.as_ptr(), MOVEFILE_REPLACE_EXISTING) };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn replace_file_preserving(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::rename(src, dst)
}

fn extract_tar_xz_raw_to_qcow2(
    archive_path: &Path,
    extract_dir: &Path,
    qemu_img: &Path,
    final_qcow2: &Path,
) -> CoreResult<()> {
    if extract_dir.exists() {
        let _ = fs::remove_dir_all(extract_dir);
    }
    fs::create_dir_all(extract_dir)?;
    let _cleanup = DirCleanupGuard(extract_dir);

    let tar_bin = if cfg!(windows) {
        crate::paths::windows_system_binary("tar.exe")
    } else {
        PathBuf::from("tar")
    };

    // Inspect archive entries first to reject traversal/symlinks/links before extracting anything.
    let mut list_cmd = Command::new(&tar_bin);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        list_cmd.creation_flags(0x0800_0000);
    }
    let list_out = list_cmd.args(["-tvf"]).arg(archive_path).output()?;
    if !list_out.status.success() {
        return Err(CoreError::DownloadError(format!(
            "tar listing failed: {}",
            String::from_utf8_lossy(&list_out.stderr).trim()
        )));
    }
    let mut raw_member: Option<String> = None;
    for line in String::from_utf8_lossy(&list_out.stdout).lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let type_char = trimmed.chars().next().unwrap_or('-');
        if matches!(type_char, 'l' | 'h' | 'c' | 'b' | 'p') {
            return Err(CoreError::DownloadError(format!(
                "tar archive contains disallowed link/device entry: {trimmed}"
            )));
        }
        let name = trimmed.split_whitespace().last().unwrap_or("");
        let clean = name.trim_start_matches("./");
        if clean.is_empty()
            || clean.starts_with('/')
            || clean.starts_with('\\')
            || clean.contains("..")
            || clean.contains(':')
        {
            return Err(CoreError::DownloadError(format!(
                "tar archive contains unsafe entry path `{name}`"
            )));
        }
        if type_char == '-' && clean.ends_with(".raw") {
            raw_member = Some(name.to_string());
        }
    }
    let target_member = raw_member.ok_or_else(|| {
        CoreError::DownloadError("archive did not contain a valid .raw regular file".into())
    })?;

    let mut tar_cmd = Command::new(&tar_bin);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        tar_cmd.creation_flags(0x0800_0000);
    }
    let tar_out = tar_cmd
        .args(["-xf"])
        .arg(archive_path)
        .arg("-C")
        .arg(extract_dir)
        .arg("--")
        .arg(&target_member)
        .output()?;
    if !tar_out.status.success() {
        return Err(CoreError::DownloadError(format!(
            "tar extraction failed: {}",
            String::from_utf8_lossy(&tar_out.stderr).trim()
        )));
    }

    let candidate_rel = target_member.trim_start_matches("./");
    let raw_path = extract_dir.join(candidate_rel);
    if !raw_path.is_file() {
        return Err(CoreError::DownloadError(format!(
            "extracted raw disk missing at {}",
            raw_path.display()
        )));
    }

    let tmp_qcow2 = final_qcow2.with_extension("qcow2.tmp");
    if tmp_qcow2.exists() {
        let _ = fs::remove_file(&tmp_qcow2);
    }
    let mut img_cmd = Command::new(qemu_img);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        img_cmd.creation_flags(0x0800_0000);
    }
    let img_out = img_cmd
        .args(["convert", "-c", "-f", "raw", "-O", "qcow2"])
        .arg(&raw_path)
        .arg(&tmp_qcow2)
        .output()?;
    if !img_out.status.success() {
        let _ = fs::remove_file(&tmp_qcow2);
        return Err(CoreError::DiskImageError(format!(
            "qemu-img convert raw->qcow2 failed: {}",
            String::from_utf8_lossy(&img_out.stderr).trim()
        )));
    }
    replace_file_preserving(&tmp_qcow2, final_qcow2)?;
    Ok(())
}

async fn download_from_single_mirror<F>(
    client: &reqwest::Client,
    mirror: &MirrorSource,
    part_path: &Path,
    entry: &ImageManifestEntry,
    on_progress: &mut F,
) -> CoreResult<()>
where
    F: FnMut(DownloadProgress) + Send,
{
    let existing_len = fs::metadata(part_path).map(|m| m.len()).unwrap_or(0);
    let mut req = client.get(&mirror.url);
    if existing_len > 0 {
        req = req.header(RANGE, format!("bytes={existing_len}-"));
    }

    let resp = req.send().await.map_err(|e| {
        CoreError::DownloadError(format!("mirror `{}` request failed: {e}", mirror.name))
    })?;

    let status = resp.status();
    if status.as_u16() == 416 && existing_len > 0 {
        // Server indicates `.part` is already at or beyond EOF; let caller verify SHA-256.
        return Ok(());
    }
    if !status.is_success() && status.as_u16() != 206 {
        return Err(CoreError::DownloadError(format!(
            "mirror `{}` returned HTTP {}",
            mirror.name, status
        )));
    }

    let (mut file, mut downloaded, total_bytes) = if status.as_u16() == 206 && existing_len > 0 {
        // Verify Content-Range starts at `existing_len` to prevent appending misaligned chunks.
        let expected_prefix = format!("bytes {existing_len}-");
        let range_ok = resp
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.trim().starts_with(&expected_prefix));
        if !range_ok {
            let _ = fs::remove_file(part_path);
            return Err(CoreError::DownloadError(format!(
                "mirror `{}` returned HTTP 206 with mismatched Content-Range (expected prefix `{expected_prefix}`)",
                mirror.name
            )));
        }

        let content_len = resp.content_length().unwrap_or(0);
        let total = if content_len > 0 {
            existing_len + content_len
        } else {
            entry.size_bytes
        };
        let f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(part_path)
            .await?;
        (f, existing_len, total)
    } else {
        let total = resp.content_length().unwrap_or(entry.size_bytes);
        let f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(part_path)
            .await?;
        (f, 0u64, total)
    };

    let started = Instant::now();
    let initial_bytes = downloaded;
    let mut stream = resp.bytes_stream();

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| {
            CoreError::DownloadError(format!("mirror `{}` stream error: {e}", mirror.name))
        })?;
        file.write_all(&bytes).await?;
        downloaded += bytes.len() as u64;

        let elapsed = started.elapsed().as_secs_f64().max(0.001);
        let speed_bps = ((downloaded - initial_bytes) as f64 / elapsed) as u64;
        on_progress(DownloadProgress {
            tier: entry.variant,
            distro: entry.distro,
            mirror_name: mirror.name.clone(),
            downloaded_bytes: downloaded,
            total_bytes,
            speed_bps,
            phase: DownloadPhase::Downloading,
            step_index: None,
            step_total: None,
            stage_message: None,
            sha256: None,
            error: None,
        });
    }

    file.flush().await?;
    Ok(())
}

/// Offline import of a local `.qcow2` file into `<storage_root>/images/` with streaming SHA-256 verification.
pub fn import_local_image(
    paths: &AppPaths,
    source_path: &Path,
    target_filename: &str,
    expected_sha256: Option<&str>,
) -> CoreResult<(PathBuf, String)> {
    paths.ensure_dirs()?;
    if !source_path.is_file() {
        return Err(CoreError::DiskImageError(format!(
            "local image not found: {}",
            source_path.display()
        )));
    }

    let part_path = paths
        .downloads_dir()
        .join(format!("{target_filename}.import.part"));
    let final_path = paths.images_dir().join(target_filename);

    let mut reader = fs::File::open(source_path)?;
    let mut writer = fs::File::create(&part_path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];

    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        std::io::Write::write_all(&mut writer, &buf[..n])?;
    }
    std::io::Write::flush(&mut writer)?;
    drop(writer);

    let actual_sha = hex::encode(hasher.finalize());
    if let Some(expected) = expected_sha256
        && is_real_sha256(expected)
        && !actual_sha.eq_ignore_ascii_case(expected)
    {
        let _ = fs::remove_file(&part_path);
        return Err(CoreError::HashMismatch {
            artifact: target_filename.to_string(),
            expected: expected.to_string(),
            actual: actual_sha,
        });
    }

    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    if fs::rename(&part_path, &final_path).is_err() {
        fs::copy(&part_path, &final_path)?;
        let _ = fs::remove_file(&part_path);
    }

    Ok((final_path, actual_sha))
}

/// Compute lowercase hex SHA-256 or SHA-512 of a file using streaming reads.
pub fn compute_file_hash(path: &Path, algorithm: &str) -> CoreResult<String> {
    if algorithm.eq_ignore_ascii_case("SHA512") {
        let mut file = fs::File::open(path)?;
        let mut hasher = Sha512::new();
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(hex::encode(hasher.finalize()))
    } else {
        compute_file_sha256(path)
    }
}

/// Verify that `path` matches `expected_hex` using `algorithm` (`SHA256` or `SHA512`).
pub fn verify_file_hash(path: &Path, expected_hex: &str, algorithm: &str) -> CoreResult<String> {
    let actual = compute_file_hash(path, algorithm)?;
    if !actual.eq_ignore_ascii_case(expected_hex) {
        return Err(CoreError::HashMismatch {
            artifact: path.display().to_string(),
            expected: expected_hex.to_string(),
            actual,
        });
    }
    Ok(actual)
}

/// Compute lowercase hex SHA-256 of a file using streaming reads.
pub fn compute_file_sha256(path: &Path) -> CoreResult<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Verify that `path` matches `expected_hex` (case-insensitive).
pub fn verify_file_sha256(path: &Path, expected_hex: &str) -> CoreResult<String> {
    let actual = compute_file_sha256(path)?;
    if !actual.eq_ignore_ascii_case(expected_hex) {
        return Err(CoreError::HashMismatch {
            artifact: path.display().to_string(),
            expected: expected_hex.to_string(),
            actual,
        });
    }
    Ok(actual)
}

pub fn is_real_sha256(s: &str) -> bool {
    s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn is_real_hash_for(s: &str, algorithm: &str) -> bool {
    let expected_len = if algorithm.eq_ignore_ascii_case("SHA512") {
        128
    } else {
        64
    };
    s.len() == expected_len && s.chars().all(|c| c.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Spawn a minimal HTTP/1.1 mock server supporting Range requests and optional failure mode.
    async fn spawn_mock_http_server(
        payload: Vec<u8>,
        fail_with_500: bool,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let url = format!("http://{addr}/image.qcow2");

        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let data = payload.clone();
                tokio::spawn(async move {
                    let mut req_buf = vec![0u8; 4096];
                    let n = stream.read(&mut req_buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let req_str = String::from_utf8_lossy(&req_buf[..n]);

                    if fail_with_500 {
                        let _ = stream
                            .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                        return;
                    }

                    // Parse optional Range: bytes=start-end
                    let mut range: Option<(usize, Option<usize>)> = None;
                    for line in req_str.lines() {
                        if let Some(val) = line
                            .strip_prefix("Range: bytes=")
                            .or_else(|| line.strip_prefix("range: bytes="))
                        {
                            let parts: Vec<&str> = val.trim().split('-').collect();
                            if let Ok(start) = parts[0].parse::<usize>() {
                                let end = parts.get(1).and_then(|s| s.parse::<usize>().ok());
                                range = Some((start, end));
                            }
                        }
                    }

                    if let Some((start, end_opt)) = range {
                        if start >= data.len() {
                            let _ = stream
                                .write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                            return;
                        }
                        let end = end_opt
                            .map(|e| e.min(data.len() - 1))
                            .unwrap_or(data.len() - 1);
                        let slice = &data[start..=end];
                        let header = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                            slice.len(),
                            start,
                            end,
                            data.len()
                        );
                        let _ = stream.write_all(header.as_bytes()).await;
                        let _ = stream.write_all(slice).await;
                    } else {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data.len()
                        );
                        let _ = stream.write_all(header.as_bytes()).await;
                        let _ = stream.write_all(&data).await;
                    }
                });
            }
        });

        (url, handle)
    }

    #[tokio::test]
    async fn mirror_failover_and_range_resume_with_sha256_verify() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        paths.ensure_dirs().unwrap();

        let payload: Vec<u8> = (0u32..32768).map(|i| (i % 251) as u8).collect();
        let expected_sha = hex::encode(Sha256::digest(&payload));

        let (bad_url, bad_srv) = spawn_mock_http_server(payload.clone(), true).await;
        let (good_url, good_srv) = spawn_mock_http_server(payload.clone(), false).await;

        let entry = ImageManifestEntry {
            id: "debian13-base".into(),
            distro: Some(DistroId::Debian13),
            kind: "prebuilt".into(),
            variant: ImageTier::Base,
            version: "0.1.0".into(),
            filename: "debian13-base-0.1.0.qcow2".into(),
            description: "test".into(),
            backing_file: None,
            archive_format: None,
            size_bytes: payload.len() as u64,
            algorithm: "SHA256".into(),
            sha256: expected_sha.clone(),
            checksum_url: None,
            checksum_mirrors: vec![],
            checksum_filename: None,
            status: None,
            mirrors: vec![
                MirrorSource {
                    name: "broken-mirror".into(),
                    region: "test".into(),
                    priority: 1,
                    url: bad_url,
                },
                MirrorSource {
                    name: "healthy-mirror".into(),
                    region: "test".into(),
                    priority: 2,
                    url: good_url,
                },
            ],
        };

        // Pre-seed half of the `.part` file to verify HTTP Range 206 resume!
        let part_path = paths
            .downloads_dir()
            .join(format!("{}.part", entry.filename));
        fs::write(&part_path, &payload[..16384]).unwrap();

        let mut saw_done = false;
        let final_path = download_image(&paths, &entry, |p| {
            if p.phase == DownloadPhase::Done {
                saw_done = true;
            }
        })
        .await
        .expect("download should fail over to healthy mirror and resume .part");

        assert!(saw_done);
        assert!(final_path.is_file());
        assert!(!part_path.exists());
        assert_eq!(fs::read(&final_path).unwrap(), payload);

        bad_srv.abort();
        good_srv.abort();
    }

    #[tokio::test]
    async fn bad_sha256_hash_is_rejected_and_part_cleaned() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        paths.ensure_dirs().unwrap();

        let payload = b"corrupted qcow2 payload bytes".to_vec();
        let (url, srv) = spawn_mock_http_server(payload.clone(), false).await;

        let entry = ImageManifestEntry {
            id: "debian13-base".into(),
            distro: Some(DistroId::Debian13),
            kind: "prebuilt".into(),
            variant: ImageTier::Base,
            version: "0.1.0".into(),
            filename: "debian13-base-bad.qcow2".into(),
            description: "test".into(),
            backing_file: None,
            archive_format: None,
            size_bytes: payload.len() as u64,
            algorithm: "SHA256".into(),
            sha256: "0".repeat(64),
            checksum_url: None,
            checksum_mirrors: vec![],
            checksum_filename: None,
            status: None,
            mirrors: vec![MirrorSource {
                name: "mock".into(),
                region: "test".into(),
                priority: 1,
                url,
            }],
        };

        let err = download_image(&paths, &entry, |_| {}).await.unwrap_err();
        assert!(matches!(err, CoreError::HashMismatch { .. }));
        assert!(!paths.images_dir().join(&entry.filename).exists());
        assert!(
            !paths
                .downloads_dir()
                .join(format!("{}.part", entry.filename))
                .exists()
        );

        srv.abort();
    }

    #[test]
    fn deprecated_prebuilt_entries_are_skipped() {
        let manifest = ImageManifest {
            schema_version: 2,
            channel: "stable".into(),
            updated_at: "2026-12-26T00:00:00Z".into(),
            images: vec![
                ImageManifestEntry {
                    id: "debian13-base".into(),
                    distro: Some(DistroId::Debian13),
                    kind: "prebuilt".into(),
                    variant: ImageTier::Base,
                    version: "0.1.0".into(),
                    filename: "debian13-base-0.1.0.qcow2".into(),
                    description: "legacy".into(),
                    backing_file: None,
                    archive_format: None,
                    size_bytes: 0,
                    algorithm: "SHA256".into(),
                    sha256: String::new(),
                    checksum_url: None,
                    checksum_mirrors: vec![],
                    checksum_filename: None,
                    status: Some("deprecated".into()),
                    mirrors: vec![],
                },
                ImageManifestEntry {
                    id: "debian13-cloud".into(),
                    distro: Some(DistroId::Debian13),
                    kind: "cloud".into(),
                    variant: ImageTier::Base,
                    version: "trixie-latest".into(),
                    filename: "debian13-cloud-amd64.qcow2".into(),
                    description: "cloud".into(),
                    backing_file: None,
                    archive_format: None,
                    size_bytes: 0,
                    algorithm: "SHA256".into(),
                    sha256: String::new(),
                    checksum_url: None,
                    checksum_mirrors: vec![],
                    checksum_filename: None,
                    status: Some("ready".into()),
                    mirrors: vec![],
                },
            ],
        };
        assert_eq!(
            manifest.find_tier(ImageTier::Base).map(|e| e.id.as_str()),
            None
        );
        assert_eq!(
            manifest
                .find_distro_image(DistroId::Debian13, Some(ImageTier::Base))
                .map(|e| e.id.as_str()),
            Some("debian13-cloud")
        );
    }

    #[tokio::test]
    async fn corrupt_mirror_fails_over_to_healthy_mirror() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        paths.ensure_dirs().unwrap();

        let good_payload = b"valid-qcow2-image-bytes-for-failover-test".to_vec();
        let expected_sha = hex::encode(Sha256::digest(&good_payload));
        let corrupt_payload = b"<html>proxy interstitial error</html>".to_vec();

        let (corrupt_url, corrupt_srv) = spawn_mock_http_server(corrupt_payload, false).await;
        let (good_url, good_srv) = spawn_mock_http_server(good_payload.clone(), false).await;

        let entry = ImageManifestEntry {
            id: "debian13-base".into(),
            distro: Some(DistroId::Debian13),
            kind: "prebuilt".into(),
            variant: ImageTier::Base,
            version: "0.1.0".into(),
            filename: "debian13-base-failover.qcow2".into(),
            description: "test".into(),
            backing_file: None,
            archive_format: None,
            size_bytes: good_payload.len() as u64,
            algorithm: "SHA256".into(),
            sha256: expected_sha,
            checksum_url: None,
            checksum_mirrors: vec![],
            checksum_filename: None,
            status: None,
            mirrors: vec![
                MirrorSource {
                    name: "corrupt-proxy".into(),
                    region: "cn".into(),
                    priority: 1,
                    url: corrupt_url,
                },
                MirrorSource {
                    name: "origin".into(),
                    region: "global".into(),
                    priority: 2,
                    url: good_url,
                },
            ],
        };

        let dst = download_image(&paths, &entry, |_| {})
            .await
            .expect("should fail over past corrupt mirror to origin");
        assert_eq!(fs::read(dst).unwrap(), good_payload);

        corrupt_srv.abort();
        good_srv.abort();
    }

    #[test]
    fn offline_local_image_import_verifies_sha256() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path(), None);
        let src = dir.path().join("offline.qcow2");
        let bytes = b"offline-qcow2-content-12345";
        fs::write(&src, bytes).unwrap();
        let good_sha = hex::encode(Sha256::digest(bytes));

        // Bad hash rejected
        let bad = import_local_image(
            &paths,
            &src,
            "debian13-base-0.1.0.qcow2",
            Some(&"f".repeat(64)),
        );
        assert!(matches!(bad, Err(CoreError::HashMismatch { .. })));

        // Good hash imported
        let (dst, actual) =
            import_local_image(&paths, &src, "debian13-base-0.1.0.qcow2", Some(&good_sha)).unwrap();
        assert_eq!(actual, good_sha);
        assert_eq!(fs::read(dst).unwrap(), bytes);
    }

    #[test]
    fn resolve_images_manifest_prefers_data_dir_then_exe_resources() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        let exe_dir = dir.path().join("WindowsApps").join("Tinsley-VM");
        let resources_dir = exe_dir.join("resources");
        let cwd_dir = dir.path().join("cwd");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&resources_dir).unwrap();
        fs::create_dir_all(&cwd_dir).unwrap();

        let resources_manifest = resources_dir.join("images-manifest.json");
        let cwd_manifest = cwd_dir.join("images-manifest.json");
        fs::write(&resources_manifest, "{}").unwrap();
        fs::write(&cwd_manifest, "{}").unwrap();

        // 1. When data_dir has no manifest, resolves <exe_dir>/resources/images-manifest.json before <cwd>
        let found = resolve_images_manifest(None, Some(&data_dir), Some(&exe_dir), Some(&cwd_dir));
        assert_eq!(found.as_deref(), Some(resources_manifest.as_path()));

        // 2. When <data_dir>/images-manifest.json exists, it takes precedence over <exe_dir>/resources/
        let data_manifest = data_dir.join("images-manifest.json");
        fs::write(&data_manifest, "{}").unwrap();
        let found2 = resolve_images_manifest(None, Some(&data_dir), Some(&exe_dir), Some(&cwd_dir));
        assert_eq!(found2.as_deref(), Some(data_manifest.as_path()));
    }

    #[test]
    fn checksum_parser_handles_gnu_bsd_and_kali_wildcards() {
        let sha_256_a = "a".repeat(64);
        let sha_256_b = "b".repeat(64);
        let fedora_checksum = format!(
            "# Fedora 42\nSHA256 (Fedora-Cloud-Base-Generic-42-1.1.x86_64.qcow2) = {sha_256_a}\n"
        );
        let (name, hash) = parse_checksum_file(
            &fedora_checksum,
            "Fedora-Cloud-Base-Generic-42-1.1.x86_64.qcow2",
            "SHA256",
        )
        .unwrap();
        assert_eq!(name, "Fedora-Cloud-Base-Generic-42-1.1.x86_64.qcow2");
        assert_eq!(hash, sha_256_a);

        let kali_sums = format!(
            "{sha_256_b}  kali-linux-2026.3-cloud-genericcloud-amd64.tar.xz\n\
             {sha_256_a}  kali-linux-2026.3-cloud-genericcloud-arm64.tar.xz\n"
        );
        let (kname, khash) = parse_checksum_file(
            &kali_sums,
            "kali-linux-*-cloud-genericcloud-amd64.tar.xz",
            "SHA256",
        )
        .unwrap();
        assert_eq!(kname, "kali-linux-2026.3-cloud-genericcloud-amd64.tar.xz");
        assert_eq!(khash, sha_256_b);
    }

    #[test]
    fn download_http_client_supports_direct_and_explicit_proxy_port() {
        assert!(build_download_http_client(None, Some(Duration::from_secs(5)), None, None).is_ok());
        assert!(
            build_download_http_client(Some(7897), Some(Duration::from_secs(5)), None, None)
                .is_ok()
        );
        assert!(build_download_http_client(Some(0), None, None, None).is_err());
    }

    #[tokio::test]
    async fn download_http_client_sends_tinsley_user_agent() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await;
            req
        });
        let client =
            build_download_http_client(None, Some(Duration::from_secs(5)), None, None).unwrap();
        let resp = client
            .get(format!("http://{addr}/probe"))
            .send()
            .await
            .unwrap();
        assert!(resp.status().is_success());
        let raw_req = server.await.unwrap().to_ascii_lowercase();
        let expected = format!("user-agent: {}", DOWNLOAD_USER_AGENT.to_ascii_lowercase());
        assert!(
            raw_req.contains(&expected),
            "expected `{expected}` in request headers:\n{raw_req}"
        );
    }

    #[tokio::test]
    async fn resolve_entry_checksum_fails_over_to_checksum_mirror() {
        let sha_a = "a".repeat(64);
        let good_body =
            format!("SHA256 (Fedora-Cloud-Base-Generic-42-1.1.x86_64.qcow2) = {sha_a}\n");
        let listener_404 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_404 = listener_404.local_addr().unwrap();
        let srv_404 = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener_404.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found",
                    )
                    .await;
            }
        });
        let listener_ok = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_ok = listener_ok.local_addr().unwrap();
        let body_clone = good_body.clone();
        let srv_ok = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener_ok.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body_clone.len(),
                    body_clone
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let entry = ImageManifestEntry {
            id: "fedora42-cloud".into(),
            distro: Some(DistroId::Fedora42),
            kind: "cloud".into(),
            variant: ImageTier::Base,
            version: "42-1.1".into(),
            filename: "fedora42-cloud-amd64.qcow2".into(),
            description: "test".into(),
            backing_file: None,
            archive_format: None,
            size_bytes: 0,
            algorithm: "SHA256".into(),
            sha256: String::new(),
            checksum_url: Some(format!("http://{addr_404}/CHECKSUM")),
            checksum_mirrors: vec![format!("http://{addr_ok}/CHECKSUM")],
            checksum_filename: Some("Fedora-Cloud-Base-Generic-42-1.1.x86_64.qcow2".into()),
            status: Some("ready".into()),
            mirrors: vec![],
        };

        let (name, hash) = resolve_entry_checksum(&entry).await.unwrap();
        assert_eq!(
            name.as_deref(),
            Some("Fedora-Cloud-Base-Generic-42-1.1.x86_64.qcow2")
        );
        assert_eq!(hash, sha_a);

        srv_404.abort();
        srv_ok.abort();
    }
}
